use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use uibeni_core::{
    cache::AtelierCache,
    imgops::ensure_thumbnails_batch,
    live_stream::subscribe_sse_stream,
    paths::path_to_clean_string,
    rpc::{dispatch_rpc, RpcRequest},
    service::{
        handle_explain_plan_cached, handle_plan_cached, handle_studio_snapshot_cached,
        studio_db_fingerprint, studio_db_rev, ExplainPlanRequest, PlanRequest,
    },
    store::{AtelierStore, UIBENI_RUNTIME_DIR},
    worker::read_live_progress,
};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(150);
const DEBOUNCE_MAX_WAIT: Duration = Duration::from_millis(1000);
const PROGRESS_REL_PATH: &str = ".uibeni/progress.json";
const MAX_SELF_TRANSITIONS: usize = 64;

struct ActiveWatcher {
    root_canon: PathBuf,
    _watcher: RecommendedWatcher,
}

struct ActiveStreamBridge {
    root_canon: PathBuf,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<u64>, Condvar)>,
}

impl ActiveStreamBridge {
    fn wake(&self) {
        let (lock, cvar) = &*self.wake;
        let mut seq = lock.lock().unwrap_or_else(|e| e.into_inner());
        *seq = seq.wrapping_add(1);
        cvar.notify_all();
    }
}

impl Drop for ActiveStreamBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake();
    }
}

type SelfTransitionsMap = HashMap<PathBuf, BTreeMap<i64, i64>>;

struct StudioState {
    watcher: Mutex<Option<ActiveWatcher>>,
    requested_snapshot: Mutex<u64>,
    stream_bridge: Mutex<Option<ActiveStreamBridge>>,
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
            stream_bridge: Mutex::new(None),
            cache: Arc::new(Mutex::new(AtelierCache::default())),
            self_transitions: Arc::new(Mutex::new(HashMap::new())),
            thumbs_in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            initial_workspace: Mutex::new(initial_workspace),
        }
    }

    fn wake_stream_bridge(&self) {
        if let Ok(guard) = self.stream_bridge.lock() {
            if let Some(ref bridge) = *guard {
                bridge.wake();
            }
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
        || rel == PROGRESS_REL_PATH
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

fn is_progress_only(changed: &[String]) -> bool {
    !changed.is_empty() && changed.iter().all(|p| p == PROGRESS_REL_PATH)
}

fn is_db_wal_or_progress_only(changed: &[String]) -> bool {
    !changed.is_empty()
        && changed.iter().all(|p| {
            p == ".uibeni/queue.db" || p == ".uibeni/queue.db-wal" || p == PROGRESS_REL_PATH
        })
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
    if is_progress_only(changed) {
        return false;
    }
    if !is_db_wal_or_progress_only(changed) {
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

fn ensure_stream_bridge(app: &AppHandle, state: &StudioState, root_canon: &Path) {
    if !root_canon.is_dir() {
        return;
    }
    let mut guard = match state.stream_bridge.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(ref active) = *guard {
        if active.root_canon == root_canon {
            active.wake();
            return;
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
    let stop_bg = Arc::clone(&stop);
    let wake_bg = Arc::clone(&wake);
    let root_bg = root_canon.to_path_buf();
    let dir_owned = clean_display_root(root_canon);
    let app_handle = app.clone();

    thread::spawn(move || {
        let mut last_seq = 0u64;
        while !stop_bg.load(Ordering::SeqCst) {
            let endpoint = AtelierStore::open_read_only(&root_bg)
                .ok()
                .flatten()
                .and_then(|store| store.read_active_stream_endpoint().ok().flatten());

            if let Some(ep) = endpoint {
                let dir_emit = dir_owned.clone();
                let app_emit = app_handle.clone();
                let _ =
                    subscribe_sse_stream(ep.port, &ep.token, &stop_bg, move |event, payload| {
                        match event {
                            "progress" => {
                                let _ = app_emit.emit(
                                    "atelier:progress",
                                    json!({ "workspaceDir": dir_emit, "progress": payload }),
                                );
                            }
                            "preview" => {
                                let _ = app_emit.emit(
                                    "atelier:preview",
                                    json!({ "workspaceDir": dir_emit, "preview": payload }),
                                );
                            }
                            "clear_progress" => {
                                let slot_id = payload
                                    .get("slot_id")
                                    .and_then(Value::as_str)
                                    .map(|s| Value::String(s.to_string()))
                                    .unwrap_or(Value::Null);
                                let _ = app_emit.emit(
                                    "atelier:progress",
                                    json!({
                                        "workspaceDir": dir_emit,
                                        "progress": Value::Null,
                                        "slotId": slot_id,
                                    }),
                                );
                            }
                            "job" => {
                                let _ = app_emit.emit(
                                    "atelier:job",
                                    json!({ "workspaceDir": dir_emit, "job": payload }),
                                );
                            }
                            _ => {}
                        }
                    });
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
                continue;
            }

            let (lock, cvar) = &*wake_bg;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == last_seq && !stop_bg.load(Ordering::SeqCst) {
                let (next_g, _) = cvar
                    .wait_timeout(guard, Duration::from_secs(3))
                    .unwrap_or_else(|e| e.into_inner());
                last_seq = *next_g;
            } else {
                last_seq = *guard;
            }
        }
    });

    *guard = Some(ActiveStreamBridge {
        root_canon: root_canon.to_path_buf(),
        stop,
        wake,
    });
}

fn ensure_watching(app: &AppHandle, state: &StudioState, workspace_dir: &str) {
    let ws_path = Path::new(workspace_dir);
    if !ws_path.is_dir() {
        return;
    }
    let root_canon = canonical_or_raw(ws_path);
    ensure_stream_bridge(app, state, &root_canon);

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
    let wake_pair = state
        .stream_bridge
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|b| Arc::clone(&b.wake)));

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
                    let has_progress = changed.iter().any(|p| p == PROGRESS_REL_PATH);
                    if has_progress {
                        let live = read_live_progress(&fp_root);
                        let _ = app_handle.emit(
                            "atelier:progress",
                            json!({
                                "workspaceDir": dir_owned,
                                "progress": live,
                                "slotId": Value::Null,
                            }),
                        );
                    }

                    if changed
                        .iter()
                        .any(|p| p == ".uibeni/queue.db" || p == ".uibeni/queue.db-wal")
                    {
                        if let Some((lock, cvar)) = wake_pair.as_deref() {
                            let mut seq = lock.lock().unwrap_or_else(|e| e.into_inner());
                            *seq = seq.wrapping_add(1);
                            cvar.notify_all();
                        }
                    }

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

fn is_optimistic_self_rpc(req: &RpcRequest) -> bool {
    match req {
        RpcRequest::StagePick { .. }
        | RpcRequest::LockPick { .. }
        | RpcRequest::LockAllStaged { .. }
        | RpcRequest::UnlockSlot { .. }
        | RpcRequest::RejectCandidate { .. }
        | RpcRequest::UnrejectCandidate { .. }
        | RpcRequest::SetCrop { .. }
        | RpcRequest::SetCropBatch { .. } => true,
        RpcRequest::Review(r) if r.action == uibeni_core::service::ReviewAction::Reject => true,
        _ => false,
    }
}

fn may_launch_worker(req: &RpcRequest) -> bool {
    matches!(
        req,
        RpcRequest::Batch(_)
            | RpcRequest::Review(_)
            | RpcRequest::StagePick { .. }
            | RpcRequest::LockPick { .. }
            | RpcRequest::LockAllStaged { .. }
    )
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
    let optimistic_self = is_optimistic_self_rpc(&request);
    let launches_worker = may_launch_worker(&request);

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
        RpcRequest::LoadPlan {
            workspace_dir,
            profile,
            slot_filter,
            preflight,
            refresh_cache,
        } => {
            let cache = Arc::clone(&state.cache);
            tauri::async_runtime::spawn_blocking(move || {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                let plan = handle_plan_cached(
                    &PlanRequest {
                        workspace_dir,
                        profile,
                        slot_ids: None,
                        slot_filter,
                        preflight,
                        refresh_cache,
                    },
                    None,
                    &mut guard,
                )?;
                let val = serde_json::to_value(plan)?;
                Ok::<(Value, Vec<(String, PathBuf)>), uibeni_core::error::UibeniError>((
                    val,
                    Vec::new(),
                ))
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())?
        }
        RpcRequest::ExplainPlan {
            workspace_dir,
            profile,
            slot_ids,
            slot_filter,
            lint_tags,
        } => {
            let cache = Arc::clone(&state.cache);
            tauri::async_runtime::spawn_blocking(move || {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                let report = handle_explain_plan_cached(
                    &ExplainPlanRequest {
                        workspace_dir,
                        profile,
                        slot_ids,
                        slot_filter,
                        lint_tags,
                    },
                    &mut guard,
                )?;
                let val = serde_json::to_value(report)?;
                Ok::<(Value, Vec<(String, PathBuf)>), uibeni_core::error::UibeniError>((
                    val,
                    Vec::new(),
                ))
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())?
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
        if launches_worker {
            state.wake_stream_bridge();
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
    fn watched_rel_tracks_atelier_queue_wal_and_progress_while_ignoring_tmp_and_shm() {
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
                Path::new(r"C:\Work\HinanoAtelier\.uibeni\progress.json")
            )
            .as_deref(),
            Some(".uibeni/progress.json")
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

        // Progress-only and heartbeat-only WAL churn are suppressed.
        assert!(!should_emit_change(
            &[".uibeni/progress.json".to_string()],
            &mut last_fp,
            Some("fp-v1".to_string()),
            &mut last_rev,
            Some(5),
            &transitions,
        ));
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
