use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const MAX_BUFFERED_EVENTS: usize = 48;
const MAX_ACTIVE_CLIENTS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct LivePreviewEvent {
    pub job_id: String,
    pub slot_id: String,
    pub backend: String,
    pub step: u32,
    pub max_steps: u32,
    pub mime: String,
    pub data_b64: String,
    #[cfg_attr(test, ts(type = "number"))]
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
struct SseFrame {
    seq: u64,
    wire: String,
}

#[derive(Default)]
struct StreamHub {
    closed: bool,
    seq: u64,
    events: VecDeque<SseFrame>,
    latest_progress_by_slot: BTreeMap<String, String>,
    latest_preview_by_slot: BTreeMap<String, String>,
}

pub struct LiveEventServer {
    port: u16,
    token: String,
    hub: Arc<(Mutex<StreamHub>, Condvar)>,
    accept_handle: Option<JoinHandle<()>>,
}

impl LiveEventServer {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let hub = Arc::new((Mutex::new(StreamHub::default()), Condvar::new()));
        let active_clients = Arc::new(AtomicUsize::new(0));

        let hub_bg = Arc::clone(&hub);
        let token_bg = token.clone();
        let clients_bg = Arc::clone(&active_clients);
        let accept_handle = thread::spawn(move || loop {
            if hub_bg.0.lock().unwrap_or_else(|e| e.into_inner()).closed {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    if hub_bg.0.lock().unwrap_or_else(|e| e.into_inner()).closed {
                        break;
                    }
                    if clients_bg.load(Ordering::SeqCst) >= MAX_ACTIVE_CLIENTS {
                        let mut s = stream;
                        let _ = s.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
                        );
                        continue;
                    }
                    let hub_client = Arc::clone(&hub_bg);
                    let expected_token = token_bg.clone();
                    let counter = Arc::clone(&clients_bg);
                    counter.fetch_add(1, Ordering::SeqCst);
                    thread::spawn(move || {
                        struct ClientGuard(Arc<AtomicUsize>);
                        impl Drop for ClientGuard {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        let _guard = ClientGuard(counter);
                        handle_sse_client(stream, &expected_token, &hub_client);
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(35));
                }
                Err(_) => break,
            }
        });

        Ok(Self {
            port,
            token,
            hub,
            accept_handle: Some(accept_handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn publish_event(&self, event_name: &str, payload: &Value) {
        let Ok(json_str) = serde_json::to_string(payload) else {
            return;
        };
        let wire = format!("event: {event_name}\ndata: {json_str}\n\n");
        let (lock, cvar) = &*self.hub;
        let mut hub = lock.lock().unwrap_or_else(|e| e.into_inner());
        if hub.closed {
            return;
        }
        hub.seq = hub.seq.saturating_add(1);
        let seq = hub.seq;
        let slot_key = payload
            .get("slot_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match event_name {
            "progress" => {
                hub.latest_progress_by_slot
                    .insert(slot_key.unwrap_or("_default").to_string(), wire.clone());
            }
            "preview" => {
                hub.latest_preview_by_slot
                    .insert(slot_key.unwrap_or("_default").to_string(), wire.clone());
            }
            "clear_progress" => {
                if let Some(sid) = slot_key {
                    hub.latest_progress_by_slot.remove(sid);
                    hub.latest_preview_by_slot.remove(sid);
                } else {
                    hub.latest_progress_by_slot.clear();
                    hub.latest_preview_by_slot.clear();
                }
            }
            _ => {}
        }
        hub.events.push_back(SseFrame { seq, wire });
        while hub.events.len() > MAX_BUFFERED_EVENTS {
            hub.events.pop_front();
        }
        cvar.notify_all();
    }
}

impl Drop for LiveEventServer {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.hub;
            let mut hub = lock.lock().unwrap_or_else(|e| e.into_inner());
            hub.closed = true;
            cvar.notify_all();
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(150));
        if let Some(handle) = self.accept_handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_sse_client(
    mut stream: TcpStream,
    expected_token: &str,
    hub_pair: &Arc<(Mutex<StreamHub>, Condvar)>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_nodelay(true);

    let Ok(read_clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_clone);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }

    let path = request_line.split_whitespace().nth(1).unwrap_or("");
    let authorized = extract_query_param(path, "token").as_deref() == Some(expected_token);

    for _ in 0..32 {
        let mut hdr = String::new();
        match reader.read_line(&mut hdr) {
            Ok(0) => break,
            Ok(_) if hdr == "\r\n" || hdr == "\n" => break,
            Ok(_) => {}
            Err(_) => return,
        }
    }

    if !authorized {
        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        let _ = stream.flush();
        return;
    }

    let headers = "HTTP/1.1 200 OK\r\n\
Content-Type: text/event-stream\r\n\
Cache-Control: no-cache\r\n\
Connection: keep-alive\r\n\r\n";
    if stream.write_all(headers.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    let (lock, cvar) = &**hub_pair;
    let (mut last_seq, init_frames) = {
        let hub = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut frames: Vec<String> = Vec::with_capacity(
            hub.latest_progress_by_slot.len() + hub.latest_preview_by_slot.len(),
        );
        frames.extend(hub.latest_progress_by_slot.values().cloned());
        frames.extend(hub.latest_preview_by_slot.values().cloned());
        (hub.seq, frames)
    };
    for wire in &init_frames {
        if stream.write_all(wire.as_bytes()).is_err() {
            return;
        }
    }
    if !init_frames.is_empty() && stream.flush().is_err() {
        return;
    }

    loop {
        let pending: Vec<String>;
        let closed;
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.closed && guard.seq <= last_seq {
                let (next_guard, _) = cvar
                    .wait_timeout(guard, Duration::from_secs(10))
                    .unwrap_or_else(|e| e.into_inner());
                guard = next_guard;
            }
            closed = guard.closed;
            pending = guard
                .events
                .iter()
                .filter(|f| f.seq > last_seq)
                .map(|f| f.wire.clone())
                .collect();
            last_seq = guard.seq;
        }

        if pending.is_empty() {
            if closed {
                break;
            }
            if stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err() {
                break;
            }
            continue;
        }

        for wire in pending {
            if stream.write_all(wire.as_bytes()).is_err() {
                return;
            }
        }
        if stream.flush().is_err() {
            break;
        }
        if closed {
            break;
        }
    }
}

fn extract_query_param(path: &str, key: &str) -> Option<String> {
    let (_, query) = path.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub fn subscribe_sse_stream<F>(
    port: u16,
    token: &str,
    stop_flag: &AtomicBool,
    mut on_event: F,
) -> io::Result<()>
where
    F: FnMut(&str, Value),
{
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_millis(400)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;

    let req = format!(
        "GET /events?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    if !status_line.contains(" 200 ") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("SSE handshake failed: {}", status_line.trim()),
        ));
    }

    loop {
        let mut hdr = String::new();
        let n = reader.read_line(&mut hdr)?;
        if n == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
    }

    let mut current_event = String::from("message");
    let mut data_lines: Vec<String> = Vec::new();
    let mut line = String::new();

    while !stop_flag.load(Ordering::SeqCst) {
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if !line.ends_with('\n') {
                    continue;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    if !data_lines.is_empty() {
                        let raw = data_lines.join("\n");
                        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                            on_event(&current_event, val);
                        }
                        data_lines.clear();
                    }
                    current_event.clear();
                    current_event.push_str("message");
                } else if let Some(ev) = trimmed.strip_prefix("event:") {
                    current_event = ev.trim().to_string();
                } else if let Some(d) = trimmed.strip_prefix("data:") {
                    data_lines.push(d.trim_start().to_string());
                }
                line.clear();
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sse_server_streams_progress_and_preview_with_token_auth() {
        let server = LiveEventServer::start().unwrap();
        let port = server.port();
        let token = server.token().to_string();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let received = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let rec_bg = Arc::clone(&received);

        let client = thread::spawn(move || {
            let _ = subscribe_sse_stream(port, &token, &stop_bg, |ev, val| {
                let mut guard = rec_bg.lock().unwrap();
                guard.push((ev.to_string(), val));
                if guard.len() >= 2 {
                    stop_bg.store(true, Ordering::SeqCst);
                }
            });
        });

        thread::sleep(Duration::from_millis(40));
        server.publish_event("progress", &json!({ "step": 3, "max_steps": 20 }));
        server.publish_event(
            "preview",
            &json!({ "mime": "image/jpeg", "data_b64": "AAAA" }),
        );

        let _ = client.join();
        let events = received.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "progress");
        assert_eq!(events[0].1["step"], json!(3));
        assert_eq!(events[1].0, "preview");
        assert_eq!(events[1].1["mime"], json!("image/jpeg"));

        let bad_stop = AtomicBool::new(false);
        assert!(subscribe_sse_stream(port, "wrong-token", &bad_stop, |_, _| {}).is_err());
    }

    #[test]
    fn slot_scoped_clear_progress_preserves_sibling_slot_frames_for_new_subscribers() {
        let server = LiveEventServer::start().unwrap();
        server.publish_event(
            "progress",
            &json!({ "job_id": "j1", "slot_id": "slot_a", "step": 4, "max_steps": 10 }),
        );
        server.publish_event(
            "preview",
            &json!({ "job_id": "j1", "slot_id": "slot_a", "mime": "image/jpeg", "data_b64": "AAAA" }),
        );
        server.publish_event(
            "progress",
            &json!({ "job_id": "j2", "slot_id": "slot_b", "step": 7, "max_steps": 20 }),
        );
        server.publish_event(
            "clear_progress",
            &json!({ "job_id": "j1", "slot_id": "slot_a" }),
        );

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let received = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let rec_bg = Arc::clone(&received);
        let port = server.port();
        let token = server.token().to_string();

        let client = thread::spawn(move || {
            let _ = subscribe_sse_stream(port, &token, &stop_bg, |ev, val| {
                let mut guard = rec_bg.lock().unwrap();
                guard.push((ev.to_string(), val));
                stop_bg.store(true, Ordering::SeqCst);
            });
        });

        let _ = client.join();
        let events = received.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "progress");
        assert_eq!(events[0].1["slot_id"], json!("slot_b"));
        assert_eq!(events[0].1["step"], json!(7));
    }
}
