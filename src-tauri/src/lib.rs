use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, RecvTimeoutError},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use uibeni_core::{
    rpc::{dispatch_rpc, RpcRequest},
    service::studio_db_fingerprint,
};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(150);
const DEBOUNCE_MAX_WAIT: Duration = Duration::from_millis(1000);

struct ActiveWatcher {
    root_canon: PathBuf,
    _watcher: RecommendedWatcher,
}

struct StudioState {
    watcher: Mutex<Option<ActiveWatcher>>,
    initial_workspace: Mutex<Option<String>>,
}

impl StudioState {
    fn new(initial_workspace: Option<String>) -> Self {
        Self {
            watcher: Mutex::new(None),
            initial_workspace: Mutex::new(initial_workspace),
        }
    }
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn normalize_path_for_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = if let Some(unc) = raw.strip_prefix("//?/UNC/") {
        format!("//{unc}")
    } else if let Some(rest) = raw.strip_prefix("//?/") {
        rest.to_string()
    } else {
        raw
    };
    stripped.trim_end_matches('/').to_string()
}

pub(crate) fn normalize_watched_rel(root_canon: &Path, path: &Path) -> Option<String> {
    let root_norm = normalize_path_for_prefix(root_canon);
    let path_norm = normalize_path_for_prefix(path);

    let matches_prefix = if cfg!(windows) {
        path_norm.len() > root_norm.len()
            && path_norm.as_bytes()[root_norm.len()] == b'/'
            && path_norm[..root_norm.len()].eq_ignore_ascii_case(&root_norm)
    } else {
        path_norm.len() > root_norm.len()
            && path_norm.as_bytes()[root_norm.len()] == b'/'
            && path_norm.starts_with(&root_norm)
    };

    if !matches_prefix {
        return None;
    }

    let rel = &path_norm[root_norm.len() + 1..];
    if rel.is_empty()
        || rel == ".git"
        || rel.starts_with(".git/")
        || rel.contains("/.tmp-")
        || rel.starts_with(".tmp-")
        || rel.ends_with(".tmp")
        || rel.contains(".tmp-")
        || rel.ends_with("-shm")
        || rel.ends_with("-journal")
    {
        return None;
    }

    let relevant = rel == "uibeni.yaml"
        || rel.starts_with("profiles/")
        || rel.starts_with("workflows/")
        || rel.starts_with("refs/")
        || rel == ".uibeni/queue.db"
        || rel == ".uibeni/queue.db-wal"
        || rel.starts_with(".uibeni/candidates/")
        || rel.starts_with(".uibeni/sheets/");

    if relevant {
        Some(rel.to_string())
    } else {
        None
    }
}

fn run_debouncer_loop<F>(
    rx: mpsc::Receiver<Vec<String>>,
    debounce_window: Duration,
    debounce_max_wait: Duration,
    mut emit: F,
) where
    F: FnMut(Vec<String>),
{
    let mut pending: BTreeSet<String> = BTreeSet::new();
    let mut deadline: Option<Instant> = None;
    let mut first_queued: Option<Instant> = None;

    loop {
        if pending.is_empty() {
            match rx.recv() {
                Ok(paths) => {
                    let now = Instant::now();
                    pending.extend(paths);
                    if !pending.is_empty() {
                        first_queued = Some(now);
                        deadline = Some(now + debounce_window);
                    }
                }
                Err(_) => break,
            }
            continue;
        }

        let now = Instant::now();
        let max_deadline = first_queued
            .map(|t| t + debounce_max_wait)
            .unwrap_or(now);
        let wait = deadline
            .unwrap_or(now)
            .min(max_deadline)
            .saturating_duration_since(now);

        match rx.recv_timeout(wait) {
            Ok(paths) => {
                pending.extend(paths);
                deadline = Some(Instant::now() + debounce_window);
            }
            Err(RecvTimeoutError::Timeout) => {
                let changed: Vec<String> = pending.iter().cloned().collect();
                pending.clear();
                deadline = None;
                first_queued = None;
                if !changed.is_empty() {
                    emit(changed);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if !pending.is_empty() {
                    emit(pending.into_iter().collect());
                }
                break;
            }
        }
    }
}

fn is_db_wal_only(changed: &[String]) -> bool {
    !changed.is_empty()
        && changed
            .iter()
            .all(|p| p == ".uibeni/queue.db" || p == ".uibeni/queue.db-wal")
}

pub(crate) fn should_emit_change(
    changed: &[String],
    last_db_fp: &mut Option<String>,
    current_db_fp: Option<String>,
) -> bool {
    if !is_db_wal_only(changed) {
        if current_db_fp.is_some() {
            *last_db_fp = current_db_fp;
        }
        return !changed.is_empty();
    }
    if current_db_fp.is_some() && current_db_fp == *last_db_fp {
        return false;
    }
    *last_db_fp = current_db_fp;
    true
}

fn ensure_watching(app: &AppHandle, state: &StudioState, workspace_dir: &str) {
    let ws_path = Path::new(workspace_dir);
    if !ws_path.is_dir() {
        return;
    }
    let root_canon = canonical_or_raw(ws_path);
    let mut guard = match state.watcher.lock() {
        Ok(g) => g,
        Err(_) => return,
    };

    if guard
        .as_ref()
        .is_some_and(|active| active.root_canon == root_canon)
    {
        return;
    }

    let _ = app.asset_protocol_scope().allow_directory(ws_path, true);
    let _ = app.asset_protocol_scope().allow_directory(&root_canon, true);

    let (tx, rx) = mpsc::channel::<Vec<String>>();
    let dir_owned = workspace_dir.to_string();
    let fp_root = root_canon.clone();
    let app_handle = app.clone();

    thread::spawn(move || {
        let mut last_db_fp = studio_db_fingerprint(&fp_root).ok().flatten();
        run_debouncer_loop(rx, DEBOUNCE_WINDOW, DEBOUNCE_MAX_WAIT, move |changed| {
            let current_db_fp = studio_db_fingerprint(&fp_root).ok().flatten();
            if !should_emit_change(&changed, &mut last_db_fp, current_db_fp) {
                return;
            }
            let _ = app_handle.emit(
                "atelier:changed",
                json!({
                    "workspaceDir": dir_owned,
                    "changedPaths": changed
                }),
            );
        });
    });

    let watch_root = root_canon.clone();
    let watcher_res = notify::recommended_watcher(move |res: notify::Result<Event>| {
        let Ok(event) = res else { return };
        if !matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
        ) {
            return;
        }
        let normalized: Vec<String> = event
            .paths
            .iter()
            .filter_map(|p| normalize_watched_rel(&watch_root, p))
            .collect();
        if !normalized.is_empty() {
            let _ = tx.send(normalized);
        }
    });

    if let Ok(mut watcher) = watcher_res {
        if watcher
            .watch(&root_canon, RecursiveMode::Recursive)
            .is_ok()
        {
            *guard = Some(ActiveWatcher {
                root_canon,
                _watcher: watcher,
            });
        }
    }
}

#[tauri::command]
async fn rpc_dispatch(
    app: AppHandle,
    state: State<'_, StudioState>,
    request: RpcRequest,
) -> Result<Value, String> {
    let watch_dir = request.workspace_dir().map(String::from);
    let value = tauri::async_runtime::spawn_blocking(move || dispatch_rpc(request))
        .await
        .map_err(|err| format!("worker thread error: {err}"))?
        .map_err(|err| err.to_string())?;

    if let Some(dir) = watch_dir {
        ensure_watching(&app, &state, &dir);
    }

    Ok(value)
}

#[tauri::command]
async fn pick_folder_cmd(window: WebviewWindow) -> Option<String> {
    rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .pick_folder()
        .await
        .map(|handle| handle.path().to_string_lossy().to_string())
}

#[tauri::command]
fn get_initial_workspace_cmd(state: State<'_, StudioState>) -> Option<String> {
    state
        .initial_workspace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

pub fn run() {
    let initial_workspace = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with('-') && Path::new(arg).is_dir());

    tauri::Builder::default()
        .manage(StudioState::new(initial_workspace))
        .invoke_handler(tauri::generate_handler![
            rpc_dispatch,
            pick_folder_cmd,
            get_initial_workspace_cmd,
        ])
        .run(tauri::generate_context!())
        .expect("failed to launch Uibeni Studio");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watched_rel_tracks_atelier_and_queue_wal_while_ignoring_tmp_and_shm() {
        let root = Path::new(r"\\?\C:\Work\HinanoAtelier");
        assert_eq!(
            normalize_watched_rel(root, Path::new(r"C:\Work\HinanoAtelier\uibeni.yaml")).as_deref(),
            Some("uibeni.yaml")
        );
        assert_eq!(
            normalize_watched_rel(
                root,
                Path::new(r"\\?\c:\work\hinanoatelier\.uibeni\queue.db-wal")
            )
            .as_deref(),
            if cfg!(windows) {
                Some(".uibeni/queue.db-wal")
            } else {
                None
            }
        );
        assert_eq!(
            normalize_watched_rel(
                root,
                Path::new(r"C:\Work\HinanoAtelier\.uibeni\candidates\S1\cand_1.png")
            )
            .as_deref(),
            Some(".uibeni/candidates/S1/cand_1.png")
        );
        assert_eq!(
            normalize_watched_rel(root, Path::new(r"C:\Work\HinanoAtelier\.uibeni\queue.db-shm")),
            None
        );
        assert_eq!(
            normalize_watched_rel(
                root,
                Path::new(r"C:\Work\HinanoAtelier\.uibeni\candidates\S1\.cand_1.tmp-abc")
            ),
            None
        );
        assert_eq!(
            normalize_watched_rel(root, Path::new(r"C:\Work\HinanoAtelier2\uibeni.yaml")),
            None
        );
    }

    #[test]
    fn debouncer_coalesces_bursts_into_single_notification() {
        let (tx, rx) = mpsc::channel::<Vec<String>>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<String>>();

        let handle = thread::spawn(move || {
            run_debouncer_loop(
                rx,
                Duration::from_millis(25),
                Duration::from_millis(400),
                move |paths| {
                    let _ = out_tx.send(paths);
                },
            );
        });

        tx.send(vec![".uibeni/queue.db-wal".into()]).unwrap();
        tx.send(vec![".uibeni/candidates/S1/c1.png".into()])
            .unwrap();
        drop(tx);

        let batch = out_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            batch,
            vec![
                ".uibeni/candidates/S1/c1.png".to_string(),
                ".uibeni/queue.db-wal".to_string()
            ]
        );
        let _ = handle.join();
    }

    #[test]
    fn should_emit_change_suppresses_heartbeat_only_wal_churn() {
        let mut last_fp = Some("fp-v1".to_string());
        assert!(!should_emit_change(
            &[".uibeni/queue.db-wal".to_string()],
            &mut last_fp,
            Some("fp-v1".to_string())
        ));
        assert!(should_emit_change(
            &[".uibeni/queue.db-wal".to_string()],
            &mut last_fp,
            Some("fp-v2".to_string())
        ));
        assert_eq!(last_fp.as_deref(), Some("fp-v2"));
        assert!(should_emit_change(
            &["uibeni.yaml".to_string()],
            &mut last_fp,
            Some("fp-v2".to_string())
        ));
    }
}
