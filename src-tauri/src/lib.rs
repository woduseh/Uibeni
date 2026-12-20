use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use uibeni_core::{
    cache::AtelierCache,
    imgops::ensure_thumbnails_batch,
    paths::path_to_clean_string,
    rpc::{dispatch_rpc, dispatch_rpc_cached, RpcRequest},
    service::{handle_studio_snapshot_cached, studio_db_fingerprint, studio_db_rev},
    store::UIBENI_RUNTIME_DIR,
};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(150);
const DEBOUNCE_MAX_WAIT: Duration = Duration::from_millis(1000);
const MAX_SELF_TRANSITIONS: usize = 64;

struct ActiveWatcher {
    root_canon: PathBuf,
    _watcher: RecommendedWatcher,
}

type SelfTransitionsMap = HashMap<PathBuf, BTreeMap<i64, i64>>;

struct StudioState {
    watcher: Mutex<Option<ActiveWatcher>>,
    requested_snapshot: Mutex<u64>,
    cache: Arc<Mutex<AtelierCache>>,
    self_transitions: Arc<Mutex<SelfTransitionsMap>>,
    thumbs_in_flight: Arc<Mutex<BTreeSet<String>>>,
    initial_workspace: Mutex<Option<String>>,
}

fn record_self_transition_in(
    transitions: &Arc<Mutex<SelfTransitionsMap>>,
    root_canon: &Path,
    prev_rev: i64,
    new_rev: i64,
) {
    if new_rev != prev_rev + 1 {
        return;
    }
    let mut guard = transitions.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.entry(root_canon.to_path_buf()).or_default();
    map.insert(prev_rev, new_rev);
    while map.len() > MAX_SELF_TRANSITIONS {
        let Some(&oldest) = map.keys().next() else {
            break;
        };
        map.remove(&oldest);
    }
}

impl StudioState {
    fn new(initial_workspace: Option<String>) -> Self {
        Self {
            watcher: Mutex::new(None),
            requested_snapshot: Mutex::new(0),
            cache: Arc::new(Mutex::new(AtelierCache::default())),
            self_transitions: Arc::new(Mutex::new(HashMap::new())),
            thumbs_in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            initial_workspace: Mutex::new(initial_workspace),
        }
    }
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn clean_display_root(root_canon: &Path) -> String {
    uibeni_core::paths::path_to_clean_string(root_canon)
}

fn normalize_path_for_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    uibeni_core::paths::strip_win_verbatim(raw)
        .trim_end_matches('/')
        .to_string()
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
        let max_deadline = first_queued.map(|t| t + debounce_max_wait).unwrap_or(now);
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

fn is_pure_self_chain(prev_rev: i64, target_rev: i64, transitions: &BTreeMap<i64, i64>) -> bool {
    if target_rev <= prev_rev {
        return false;
    }
    let mut cursor = prev_rev;
    for _ in 0..MAX_SELF_TRANSITIONS {
        match transitions.get(&cursor).copied() {
            Some(next) if next == target_rev => return true,
            Some(next) if next > cursor && next < target_rev => cursor = next,
            _ => return false,
        }
    }
    false
}

pub(crate) fn should_emit_change(
    changed: &[String],
    last_db_fp: &mut Option<String>,
    current_db_fp: Option<String>,
    last_seen_rev: &mut Option<i64>,
    current_rev: Option<i64>,
    self_transitions: &BTreeMap<i64, i64>,
) -> bool {
    if !is_db_wal_only(changed) {
        if current_db_fp.is_some() {
            *last_db_fp = current_db_fp;
        }
        if current_rev.is_some() {
            *last_seen_rev = current_rev;
        }
        return !changed.is_empty();
    }
    if current_db_fp.is_some() && current_db_fp == *last_db_fp {
        return false;
    }
    *last_db_fp = current_db_fp;
    let prev_rev = *last_seen_rev;
    if current_rev.is_some() {
        *last_seen_rev = current_rev;
    }
    if let (Some(prev), Some(curr)) = (prev_rev, current_rev) {
        if is_pure_self_chain(prev, curr, self_transitions) {
            return false;
        }
    }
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
    let prev_root = guard.take().map(|a| a.root_canon);

    if let Some(old_root) = prev_root {
        state
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_workspace(&old_root);
        state
            .self_transitions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&old_root);
    }

    let _ = app.asset_protocol_scope().allow_directory(ws_path, true);
    let _ = app
        .asset_protocol_scope()
        .allow_directory(&root_canon, true);

    let (tx, rx) = mpsc::channel::<Vec<String>>();
    let dir_owned = clean_display_root(&root_canon);
    let fp_root = root_canon.clone();
    let app_handle = app.clone();
    let self_transitions = Arc::clone(&state.self_transitions);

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
        if watcher.watch(&root_canon, RecursiveMode::Recursive).is_ok() {
            thread::spawn(move || {
                let mut last_db_fp = studio_db_fingerprint(&fp_root).ok().flatten();
                let mut last_seen_rev = studio_db_rev(&fp_root).ok().flatten();
                run_debouncer_loop(rx, DEBOUNCE_WINDOW, DEBOUNCE_MAX_WAIT, move |changed| {
                    let current_db_fp = studio_db_fingerprint(&fp_root).ok().flatten();
                    let current_rev = studio_db_rev(&fp_root).ok().flatten();
                    let transitions_snapshot = self_transitions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&fp_root)
                        .cloned()
                        .unwrap_or_default();

                    if !should_emit_change(
                        &changed,
                        &mut last_db_fp,
                        current_db_fp,
                        &mut last_seen_rev,
                        current_rev,
                        &transitions_snapshot,
                    ) {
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
            *guard = Some(ActiveWatcher {
                root_canon,
                _watcher: watcher,
            });
        }
    }
}

fn spawn_missing_thumbnails(
    app: AppHandle,
    in_flight: Arc<Mutex<BTreeSet<String>>>,
    workspace_dir: String,
    missing: Vec<(String, PathBuf)>,
) {
    if missing.is_empty() {
        return;
    }
    let todo: Vec<(String, PathBuf)> = {
        let mut guard = in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let mut filtered = Vec::new();
        for (sha, src) in missing {
            if guard.insert(sha.clone()) {
                filtered.push((sha, src));
            }
        }
        filtered
    };
    if todo.is_empty() {
        return;
    }

    let rt_dir = PathBuf::from(&workspace_dir).join(UIBENI_RUNTIME_DIR);
    thread::spawn(move || {
        struct CleanupGuard {
            in_flight: Arc<Mutex<BTreeSet<String>>>,
            shas: Vec<String>,
        }
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                for sha in &self.shas {
                    guard.remove(sha);
                }
            }
        }

        let shas: Vec<String> = todo.iter().map(|(s, _)| s.clone()).collect();
        let _cleanup = CleanupGuard { in_flight, shas };

        let built = ensure_thumbnails_batch(&rt_dir, &todo);
        if built.is_empty() {
            return;
        }
        let thumbs_json: Vec<Value> = built
            .into_iter()
            .map(|(sha, path)| {
                json!({
                    "sha256": sha,
                    "thumbPath": path_to_clean_string(&path),
                })
            })
            .collect();
        let _ = app.emit(
            "atelier:thumbs-ready",
            json!({
                "workspaceDir": workspace_dir,
                "thumbs": thumbs_json,
            }),
        );
    });
}

#[tauri::command]
async fn rpc_dispatch(
    app: AppHandle,
    state: State<'_, StudioState>,
    request: RpcRequest,
) -> Result<Value, String> {
    let watch_dir = request.workspace_dir().map(String::from);
    let snapshot_seq = matches!(request, RpcRequest::LoadStudioSnapshot { .. }).then(|| {
        let mut seq = state
            .requested_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *seq += 1;
        *seq
    });
    let optimistic_self = request.is_optimistic_self_edit();

    let (value, missing_thumbs) = match request {
        RpcRequest::LoadStudioSnapshot { workspace_dir } => {
            let cache = Arc::clone(&state.cache);
            let dir_for_worker = workspace_dir.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                let (snapshot, missing) =
                    handle_studio_snapshot_cached(Path::new(&dir_for_worker), &mut guard)?;
                let val = serde_json::to_value(snapshot)?;
                Ok::<(Value, Vec<(String, PathBuf)>), uibeni_core::error::UibeniError>((
                    val, missing,
                ))
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())?
        }
        RpcRequest::Plan(_) => {
            let cache = Arc::clone(&state.cache);
            let val = tauri::async_runtime::spawn_blocking(move || {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                dispatch_rpc_cached(request, &mut guard)
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())?;
            (val, Vec::new())
        }
        other => {
            let transitions_bg = Arc::clone(&state.self_transitions);
            let watch_dir_bg = watch_dir.clone();
            let val = tauri::async_runtime::spawn_blocking(move || {
                let val = dispatch_rpc(other)?;
                if optimistic_self {
                    if let Some(ref dir) = watch_dir_bg {
                        let promoted = val
                            .get("promoted_waiting_jobs")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        if promoted == 0 {
                            if let (Some(prev), Some(curr)) = (
                                val.get("prev_studio_rev").and_then(Value::as_i64),
                                val.get("studio_rev").and_then(Value::as_i64),
                            ) {
                                let root_canon = canonical_or_raw(Path::new(dir));
                                record_self_transition_in(&transitions_bg, &root_canon, prev, curr);
                            }
                        }
                    }
                }
                Ok::<Value, uibeni_core::error::UibeniError>(val)
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())?;
            (val, Vec::new())
        }
    };

    if let Some(ref dir) = watch_dir {
        let root_canon = canonical_or_raw(Path::new(dir));
        let clean_dir = clean_display_root(&root_canon);
        if let Some(seq) = snapshot_seq {
            let latest = state
                .requested_snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if seq != *latest {
                return Ok(value);
            }
            ensure_watching(&app, &state, dir);
        }
        if !missing_thumbs.is_empty() {
            spawn_missing_thumbnails(
                app.clone(),
                Arc::clone(&state.thumbs_in_flight),
                clean_dir,
                missing_thumbs,
            );
        }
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
            normalize_watched_rel(
                root,
                Path::new(r"C:\Work\HinanoAtelier\.uibeni\queue.db-shm")
            ),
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

        let batch = out_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(tx);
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
    fn should_emit_change_suppresses_pure_self_chain_but_never_swallows_external_rev() {
        let mut last_fp = Some("fp-v1".to_string());
        let mut last_rev = Some(5);
        let mut transitions = BTreeMap::new();
        transitions.insert(5, 6);
        transitions.insert(6, 7);

        // Heartbeat-only WAL churn is suppressed.
        assert!(!should_emit_change(
            &[".uibeni/queue.db-wal".to_string()],
            &mut last_fp,
            Some("fp-v1".to_string()),
            &mut last_rev,
            Some(5),
            &transitions,
        ));

        // Pure studio self-chain 5 -> 6 -> 7 is suppressed.
        assert!(!should_emit_change(
            &[".uibeni/queue.db-wal".to_string()],
            &mut last_fp,
            Some("fp-v3".to_string()),
            &mut last_rev,
            Some(7),
            &transitions,
        ));
        assert_eq!(last_rev, Some(7));

        // External commit 7 -> 8 followed by studio commit 8 -> 9 during debounce:
        // chain from 7 is broken, so external change MUST NOT be swallowed!
        transitions.insert(8, 9);
        assert!(should_emit_change(
            &[".uibeni/queue.db-wal".to_string()],
            &mut last_fp,
            Some("fp-v5".to_string()),
            &mut last_rev,
            Some(9),
            &transitions,
        ));
        assert_eq!(last_rev, Some(9));

        // Non-WAL manifest edit always emits.
        assert!(should_emit_change(
            &["uibeni.yaml".to_string()],
            &mut last_fp,
            Some("fp-v5".to_string()),
            &mut last_rev,
            Some(9),
            &transitions,
        ));
    }
}
