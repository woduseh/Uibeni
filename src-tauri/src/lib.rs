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
    imgops::{ensure_thumbnails_batch, thumb_abs_path},
    paths::path_to_clean_string,
    rpc::{dispatch_rpc, dispatch_rpc_cached, RpcRequest},
    service::{
        handle_studio_snapshot_cached, studio_db_fingerprint, studio_revision_and_fingerprint,
    },
    store::UIBENI_RUNTIME_DIR,
};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(150);
const DEBOUNCE_MAX_WAIT: Duration = Duration::from_millis(1000);
const MAX_SELF_TRANSITIONS: usize = 64;

struct ActiveWatcher {
    root_canon: PathBuf,
    _watcher: RecommendedWatcher,
}

struct PendingWatcher {
    watcher: RecommendedWatcher,
    changes: mpsc::Receiver<Vec<String>>,
}

type SelfTransitionsMap = HashMap<PathBuf, BTreeMap<i64, i64>>;

struct StudioState {
    watcher: Mutex<Option<ActiveWatcher>>,
    requested_snapshot: Mutex<u64>,
    cache: Arc<Mutex<AtelierCache>>,
    self_transitions: Arc<Mutex<SelfTransitionsMap>>,
    thumbs_in_flight: Arc<Mutex<BTreeSet<PathBuf>>>,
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
        || rel.starts_with(".uibeni/candidates/");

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
    // The fingerprint can already include a commit newer than the displayed snapshot.
    if current_db_fp.is_some() && current_db_fp == *last_db_fp && current_rev == *last_seen_rev {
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

// Queue events while reading the first snapshot. A failed or superseded open drops
// this watcher without disconnecting the workspace that is still on screen.
fn prepare_watcher(root_canon: &Path) -> notify::Result<PendingWatcher> {
    let (tx, rx) = mpsc::channel::<Vec<String>>();
    let watch_root = root_canon.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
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
    })?;
    watcher.watch(root_canon, RecursiveMode::Recursive)?;
    Ok(PendingWatcher {
        watcher,
        changes: rx,
    })
}

fn activate_watcher(
    app: &AppHandle,
    state: &StudioState,
    workspace_dir: &str,
    root_canon: PathBuf,
    pending: notify::Result<PendingWatcher>,
    snapshot_rev: i64,
) {
    let mut guard = state.watcher.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = guard.take() {
        state
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_workspace(&old.root_canon);
        state
            .self_transitions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&old.root_canon);
    }

    let _ = app
        .asset_protocol_scope()
        .allow_directory(Path::new(workspace_dir), true);
    let _ = app
        .asset_protocol_scope()
        .allow_directory(&root_canon, true);
    let Ok(PendingWatcher { watcher, changes }) = pending else {
        return;
    };
    let dir_owned = clean_display_root(&root_canon);
    let fp_root = root_canon.clone();
    let app_handle = app.clone();
    let self_transitions = Arc::clone(&state.self_transitions);
    thread::spawn(move || {
        let mut last_db_fp = studio_db_fingerprint(&fp_root).ok().flatten();
        let mut last_seen_rev = Some(snapshot_rev);
        run_debouncer_loop(
            changes,
            DEBOUNCE_WINDOW,
            DEBOUNCE_MAX_WAIT,
            move |changed| {
                let (current_rev, current_db_fp) = studio_revision_and_fingerprint(&fp_root)
                    .ok()
                    .flatten()
                    .unzip();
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
            },
        );
    });
    *guard = Some(ActiveWatcher {
        root_canon,
        _watcher: watcher,
    });
}

struct ThumbnailBatch {
    in_flight: Arc<Mutex<BTreeSet<PathBuf>>>,
    runtime: PathBuf,
    items: Vec<(String, PathBuf)>,
}

impl ThumbnailBatch {
    fn claim(
        in_flight: Arc<Mutex<BTreeSet<PathBuf>>>,
        workspace_dir: &str,
        mut items: Vec<(String, PathBuf)>,
    ) -> Self {
        // Identical images in separate workspaces still need separate thumbnails.
        let runtime = Path::new(workspace_dir).join(UIBENI_RUNTIME_DIR);
        {
            let mut guard = in_flight.lock().unwrap_or_else(|e| e.into_inner());
            items.retain(|(sha, _)| guard.insert(thumb_abs_path(&runtime, sha)));
        }
        Self {
            in_flight,
            runtime,
            items,
        }
    }
}

impl Drop for ThumbnailBatch {
    fn drop(&mut self) {
        let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        for (sha, _) in &self.items {
            guard.remove(&thumb_abs_path(&self.runtime, sha));
        }
    }
}

fn spawn_missing_thumbnails(app: AppHandle, workspace_dir: String, batch: ThumbnailBatch) {
    if batch.items.is_empty() {
        return;
    }
    thread::spawn(move || {
        let built = ensure_thumbnails_batch(&batch.runtime, &batch.items);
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

async fn load_snapshot(
    app: AppHandle,
    state: &StudioState,
    workspace_dir: String,
) -> Result<Value, String> {
    let seq = {
        let mut seq = state
            .requested_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *seq += 1;
        *seq
    };
    let root = canonical_or_raw(Path::new(&workspace_dir));
    let already_watching = state
        .watcher
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|active| active.root_canon == root);
    let pending = (!already_watching).then(|| prepare_watcher(&root));
    let cache = Arc::clone(&state.cache);
    let dir_for_worker = workspace_dir.clone();
    let (value, missing, rev) = tauri::async_runtime::spawn_blocking(move || {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let (snapshot, missing) =
            handle_studio_snapshot_cached(Path::new(&dir_for_worker), &mut guard)?;
        drop(guard);
        let rev = snapshot.studio_rev;
        Ok::<_, uibeni_core::error::UibeniError>((serde_json::to_value(snapshot)?, missing, rev))
    })
    .await
    .map_err(|err| format!("worker thread error: {err}"))?
    .map_err(|err| err.to_string())?;

    let clean_dir = clean_display_root(&root);
    {
        let latest = state
            .requested_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if seq != *latest {
            return Ok(value);
        }
        if let Some(watcher) = pending {
            activate_watcher(&app, state, &workspace_dir, root, watcher, rev);
        }
    }
    if !missing.is_empty() {
        let batch = ThumbnailBatch::claim(Arc::clone(&state.thumbs_in_flight), &clean_dir, missing);
        spawn_missing_thumbnails(app, clean_dir, batch);
    }
    Ok(value)
}

#[tauri::command]
async fn rpc_dispatch(
    app: AppHandle,
    state: State<'_, StudioState>,
    request: RpcRequest,
) -> Result<Value, String> {
    match request {
        RpcRequest::LoadStudioSnapshot { workspace_dir } => {
            load_snapshot(app, &state, workspace_dir).await
        }
        RpcRequest::Plan(_) => {
            let cache = Arc::clone(&state.cache);
            tauri::async_runtime::spawn_blocking(move || {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                dispatch_rpc_cached(request, &mut guard)
            })
            .await
            .map_err(|err| format!("worker thread error: {err}"))?
            .map_err(|err| err.to_string())
        }
        other => {
            let transitions_bg = Arc::clone(&state.self_transitions);
            let optimistic_self = other.is_optimistic_self_edit();
            let watch_dir_bg = other.workspace_dir().map(String::from);
            tauri::async_runtime::spawn_blocking(move || {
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
            .map_err(|err| err.to_string())
        }
    }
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
async fn pick_image_file_cmd(window: WebviewWindow) -> Option<String> {
    rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .add_filter("Images", &["png", "webp", "jpg", "jpeg"])
        .pick_file()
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
            pick_image_file_cmd,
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
        for rel in [".uibeni/sheets/review.png", ".uibeni/thumbs/abc.webp"] {
            assert_eq!(normalize_watched_rel(root, &root.join(rel)), None);
        }
    }

    #[test]
    fn thumbnail_claims_cover_only_the_same_workspace_and_release_on_drop() {
        let in_flight = Arc::new(Mutex::new(BTreeSet::new()));
        let claim = |dir| {
            ThumbnailBatch::claim(
                Arc::clone(&in_flight),
                dir,
                vec![("a1b2".to_string(), PathBuf::from("candidate.png"))],
            )
        };
        let first = claim("alpha");
        assert_eq!(first.items.len(), 1);
        assert!(claim("alpha").items.is_empty());
        let second = claim("beta");
        assert_eq!(second.items.len(), 1);
        drop(first);
        assert!(claim("beta").items.is_empty());
        assert_eq!(claim("alpha").items.len(), 1);
        drop(second);
        assert!(in_flight.lock().unwrap().is_empty());
    }

    #[test]
    fn queued_commit_after_snapshot_is_emitted_even_if_initial_fingerprint_includes_it() {
        let mut last_fp = Some("r:6|p:0|l:none".to_owned());
        let mut last_rev = Some(5);
        let mut queued = || {
            should_emit_change(
                &[".uibeni/queue.db-wal".to_string()],
                &mut last_fp,
                Some("r:6|p:0|l:none".to_owned()),
                &mut last_rev,
                Some(6),
                &BTreeMap::new(),
            )
        };
        assert!(queued());
        assert!(!queued());
        assert_eq!(last_rev, Some(6));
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
