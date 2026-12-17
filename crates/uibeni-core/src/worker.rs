mod inputs;
mod output;

use inputs::{ImageInput, JobInputs};
pub(crate) use output::save_comfy_outputs_and_complete;
use output::save_novelai_output;

use crate::{
    cache::WorkspaceCacheEntry,
    comfyui::{ComfyUiClient, ComfyWaitAbort, ComfyWsStream},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    live_stream::{LiveEventServer, LivePreviewEvent},
    novelai::{
        build_novelai_request, encode_image_as_png,
        normalize_nai_reference_canvas_for_model_with_crop, NovelAiClient,
    },
    profile::{
        apply_novelai_params_override, compile_slot, novelai_is_v5_precise_reference_model,
        NativeSpec, ResolvedComfyUiSpec, ResolvedComfyValue, NOVELAI_DEFAULT_JITTER_MIN_MS,
    },
    store::{
        now_epoch_ms, runtime_dir, AtelierStore, CropRect, JobParamsOverride, JobRecord, JobStatus,
        DEFAULT_LEASE_TTL_MS,
    },
    write_atomic,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const LIVE_PROGRESS_FILENAME: &str = "progress.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct LiveProgressInfo {
    pub job_id: String,
    pub slot_id: String,
    pub backend: String,
    pub node: Option<String>,
    pub step: u32,
    pub max_steps: u32,
    #[cfg_attr(test, ts(type = "number"))]
    pub updated_at: i64,
}

pub fn read_live_progress(workspace_dir: &Path) -> Option<LiveProgressInfo> {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    let raw = fs::read_to_string(path).ok()?;
    let info: LiveProgressInfo = serde_json::from_str(&raw).ok()?;
    if now_epoch_ms().saturating_sub(info.updated_at) > 30_000 {
        return None;
    }
    Some(info)
}

fn write_live_progress(workspace_dir: &Path, info: &LiveProgressInfo) {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    if let Ok(bytes) = serde_json::to_vec(info) {
        let _ = write_atomic(&path, &bytes);
    }
}

fn clear_live_progress(workspace_dir: &Path) {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    if path.is_file() {
        let _ = fs::remove_file(path);
    }
}

#[derive(Debug, Clone)]
pub struct WorkerOptions {
    pub lease_ttl_ms: i64,
    pub heartbeat_interval_ms: u64,
    pub min_jitter_floor_ms: u64,
    pub enable_event_stream: bool,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            lease_ttl_ms: DEFAULT_LEASE_TTL_MS,
            heartbeat_interval_ms: 2_000,
            min_jitter_floor_ms: NOVELAI_DEFAULT_JITTER_MIN_MS,
            enable_event_stream: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerRunReport {
    pub acquired: bool,
    pub fenced_stale_jobs: usize,
    pub processed: usize,
    pub completed: usize,
    pub failed: usize,
    pub uncertain: usize,
}

#[derive(Debug, Clone, Default)]
struct LaneStats {
    processed: usize,
    completed: usize,
    failed: usize,
    uncertain: usize,
}

#[derive(Default)]
struct LaneCoordinator {
    nai_idle: bool,
    comfy_idle: bool,
    nai_exited: bool,
    comfy_exited: bool,
    shutdown: bool,
}

struct LaneExitGuard<'a> {
    is_nai: bool,
    coord: &'a Arc<(Mutex<LaneCoordinator>, Condvar)>,
}

impl Drop for LaneExitGuard<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = &**self.coord;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_nai {
            guard.nai_idle = true;
            guard.nai_exited = true;
        } else {
            guard.comfy_idle = true;
            guard.comfy_exited = true;
        }
        cvar.notify_all();
    }
}

struct LeaseHeartbeatGuard {
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    lease_lost: Arc<AtomicBool>,
    released: AtomicBool,
    handle: Option<JoinHandle<()>>,
    workspace_dir: PathBuf,
    worker_id: String,
}

impl LeaseHeartbeatGuard {
    fn start(workspace_dir: &Path, worker_id: String, ttl_ms: i64, interval_ms: u64) -> Self {
        let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_bg = Arc::clone(&stop_signal);
        let lease_lost = Arc::new(AtomicBool::new(false));
        let lost_bg = Arc::clone(&lease_lost);
        let ws = workspace_dir.to_path_buf();
        let wid = worker_id.clone();
        let sleep_step = Duration::from_millis(interval_ms.clamp(100, 5_000));

        let handle = thread::spawn(move || {
            let mut store_opt = AtelierStore::open_existing_lightweight(&ws).ok().flatten();
            let (lock, cvar) = &*stop_bg;
            loop {
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if *guard {
                    break;
                }
                let (guard, _) = cvar
                    .wait_timeout(guard, sleep_step)
                    .unwrap_or_else(|e| e.into_inner());
                if *guard {
                    break;
                }
                drop(guard);

                if store_opt.is_none() {
                    store_opt = AtelierStore::open_existing_lightweight(&ws).ok().flatten();
                }
                if let Some(ref store) = store_opt {
                    match store.refresh_lease(&wid, ttl_ms) {
                        Ok(true) => {}
                        Ok(false) => {
                            lost_bg.store(true, Ordering::SeqCst);
                            break;
                        }
                        Err(_) => {
                            store_opt = None;
                        }
                    }
                }
            }
        });

        Self {
            stop_signal,
            lease_lost,
            released: AtomicBool::new(false),
            handle: Some(handle),
            workspace_dir: workspace_dir.to_path_buf(),
            worker_id,
        }
    }

    fn is_lease_lost(&self) -> bool {
        self.lease_lost.load(Ordering::SeqCst)
    }

    fn mark_lease_lost(&self) {
        self.lease_lost.store(true, Ordering::SeqCst);
    }

    fn mark_released(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.stop_signal;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if !self.released.load(Ordering::SeqCst) {
            if let Ok(Some(mut store)) =
                AtelierStore::open_existing_lightweight(&self.workspace_dir)
            {
                let _ = store.release_lease(&self.worker_id);
            }
        }
    }
}

pub fn ensure_worker_spawned(workspace_dir: &Path) -> Result<bool> {
    let store = AtelierStore::open(workspace_dir)?;
    if store.is_paused()? || store.has_active_lease()? {
        return Ok(false);
    }
    let bin = resolve_uibeni_cli_bin()?;
    let mut cmd = Command::new(bin);
    cmd.arg("worker")
        .arg("--workspace")
        .arg(workspace_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Win32 CreateProcessW: CREATE_NO_WINDOW (0x08000000) | CREATE_NEW_PROCESS_GROUP (0x00000200).
        // DETACHED_PROCESS must NOT be combined with CREATE_NO_WINDOW (returns ERROR_INVALID_PARAMETER).
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn()?;
    Ok(true)
}

fn resolve_uibeni_cli_bin() -> Result<PathBuf> {
    let custom = env::var("UIBENI_CLI_BIN").ok();
    let current = env::current_exe()?;
    let path_os = env::var_os("PATH");
    resolve_uibeni_cli_bin_from(custom.as_deref(), &current, path_os.as_deref())
}

fn resolve_uibeni_cli_bin_from(
    custom_env: Option<&str>,
    current_exe: &Path,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf> {
    if let Some(custom) = custom_env {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    let bin_name = if cfg!(windows) {
        "uibeni.exe"
    } else {
        "uibeni"
    };
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem == "uibeni" {
        return Ok(current_exe.to_path_buf());
    }
    if let Some(dir) = current_exe.parent() {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(path_os) = path_env {
        for dir in env::split_paths(path_os) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(UibeniError::NotFound(format!(
        "'{bin_name}' worker CLI binary not found (set UIBENI_CLI_BIN, place '{bin_name}' alongside the executable, or add it to PATH)"
    )))
}

type NaiRefCacheKey = (String, bool, Option<[u64; 4]>);

#[derive(Default)]
struct WorkerSessionCache {
    ws_cache: WorkspaceCacheEntry,
    nai_ref_canvases: HashMap<NaiRefCacheKey, Arc<Vec<u8>>>,
    nai_img2img_pngs: HashMap<String, Arc<Vec<u8>>>,
}

impl WorkerSessionCache {
    fn compile_job(&mut self, ws: &Path, job: &JobRecord) -> Result<NativeSpec> {
        let mut slot = self
            .ws_cache
            .get_or_load_plan(ws)?
            .slots
            .iter()
            .find(|s| s.id == job.slot_id)
            .cloned()
            .ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{}' not found in manifest", job.slot_id))
            })?;
        let profile = self.ws_cache.get_or_load_profile(ws, &job.profile_path)?;
        let spec = compile_slot(ws, &mut self.ws_cache, &profile, &mut slot)?;
        if job.remote_job_id.is_none()
            && job.input_hash.is_some()
            && job.depends_on != slot.depends_on
        {
            return Err(UibeniError::Backend {
                backend: "worker",
                code: "JOB_INPUT_CHANGED".into(),
                message: "anchor dependencies changed since enqueue; review and enqueue again"
                    .into(),
                uncertain: false,
            });
        }
        Ok(spec)
    }

    fn get_or_normalize_nai_ref(
        &mut self,
        model: &str,
        image: &ImageInput,
        crop: Option<&CropRect>,
    ) -> Result<Arc<Vec<u8>>> {
        let is_v5 = novelai_is_v5_precise_reference_model(model);
        let crop_bits = crop.map(|c| [c.x.to_bits(), c.y.to_bits(), c.w.to_bits(), c.h.to_bits()]);
        let key = (image.sha256.clone(), is_v5, crop_bits);
        if let Some(cached) = self.nai_ref_canvases.get(&key) {
            return Ok(Arc::clone(cached));
        }
        let canvas_png = Arc::new(normalize_nai_reference_canvas_for_model_with_crop(
            model,
            &image.bytes,
            crop,
        )?);
        self.nai_ref_canvases.insert(key, Arc::clone(&canvas_png));
        Ok(canvas_png)
    }

    fn get_or_encode_nai_img2img(&mut self, image: &ImageInput) -> Result<Arc<Vec<u8>>> {
        if let Some(cached) = self.nai_img2img_pngs.get(&image.sha256) {
            return Ok(Arc::clone(cached));
        }
        let encoded = Arc::new(encode_image_as_png(&image.bytes)?);
        self.nai_img2img_pngs
            .insert(image.sha256.clone(), Arc::clone(&encoded));
        Ok(encoded)
    }
}

pub fn run_worker_until_idle(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
) -> Result<WorkerRunReport> {
    let mut store = AtelierStore::open(workspace_dir)?;
    let worker_id = format!("worker-{}", uuid::Uuid::new_v4().simple());

    let live_server = if options.enable_event_stream {
        LiveEventServer::start().ok()
    } else {
        None
    };

    let (acquired, fenced) = store.acquire_lease_with_stream(
        &worker_id,
        std::process::id(),
        options.lease_ttl_ms,
        live_server.as_ref().map(LiveEventServer::port),
        live_server.as_ref().map(LiveEventServer::token),
    )?;

    let mut report = WorkerRunReport {
        acquired,
        fenced_stale_jobs: fenced,
        ..Default::default()
    };
    if !acquired {
        return Ok(report);
    }

    let heartbeat = LeaseHeartbeatGuard::start(
        workspace_dir,
        worker_id.clone(),
        options.lease_ttl_ms,
        options.heartbeat_interval_ms,
    );

    let coord = Arc::new((Mutex::new(LaneCoordinator::default()), Condvar::new()));
    let release_lock = Mutex::new(store);
    let live_ref = live_server.as_ref();

    let coord_nai = Arc::clone(&coord);
    let coord_comfy = Arc::clone(&coord);
    let wid_ref = worker_id.as_str();

    let (nai_res, comfy_res) = thread::scope(|scope| {
        let nai_handle = scope.spawn(|| {
            run_novelai_lane_persistent(
                workspace_dir,
                runtime,
                options,
                &heartbeat,
                &coord_nai,
                &release_lock,
                wid_ref,
                live_ref,
            )
        });
        let comfy_handle = scope.spawn(|| {
            run_comfyui_lane_persistent(
                workspace_dir,
                runtime,
                &heartbeat,
                &coord_comfy,
                &release_lock,
                wid_ref,
                live_ref,
            )
        });
        let nai_out = nai_handle
            .join()
            .unwrap_or_else(|_| Err(UibeniError::Database("novelai lane panicked".into())));
        let comfy_out = comfy_handle
            .join()
            .unwrap_or_else(|_| Err(UibeniError::Database("comfyui lane panicked".into())));
        (nai_out, comfy_out)
    });

    if let Some(srv) = live_server.as_ref() {
        srv.publish_event("clear_progress", &json!({}));
    }
    clear_live_progress(workspace_dir);
    for stats in [nai_res?, comfy_res?] {
        report.processed += stats.processed;
        report.completed += stats.completed;
        report.failed += stats.failed;
        report.uncertain += stats.uncertain;
    }

    Ok(report)
}

fn try_coordinate_idle(
    is_nai: bool,
    heartbeat: &LeaseHeartbeatGuard,
    coord: &Arc<(Mutex<LaneCoordinator>, Condvar)>,
    release_lock: &Mutex<AtelierStore>,
    worker_id: &str,
) -> Result<bool> {
    let (lock, cvar) = &**coord;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown || heartbeat.is_lease_lost() {
        guard.shutdown = true;
        cvar.notify_all();
        return Ok(true);
    }
    if is_nai {
        guard.nai_idle = true;
    } else {
        guard.comfy_idle = true;
    }

    if guard.nai_idle && guard.comfy_idle {
        let released = {
            let mut st = release_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.release_lease_if_idle(worker_id)?
        };
        if released {
            heartbeat.mark_released();
            guard.shutdown = true;
            cvar.notify_all();
            return Ok(true);
        }
        let sibling_exited = if is_nai {
            guard.comfy_exited
        } else {
            guard.nai_exited
        };
        if sibling_exited {
            guard.shutdown = true;
            cvar.notify_all();
            return Ok(true);
        }
        guard.nai_idle = false;
        guard.comfy_idle = false;
        cvar.notify_all();
        return Ok(false);
    }

    // The sibling lane is still active; wait briefly so newly enqueued or promoted jobs
    // for this lane start within <= 350ms instead of starving until the sibling finishes.
    let (mut next_guard, _) = cvar
        .wait_timeout(guard, Duration::from_millis(350))
        .unwrap_or_else(|e| e.into_inner());
    let done = next_guard.shutdown || heartbeat.is_lease_lost();
    if done {
        next_guard.shutdown = true;
        cvar.notify_all();
        return Ok(true);
    }
    if is_nai {
        next_guard.nai_idle = false;
    } else {
        next_guard.comfy_idle = false;
    }
    Ok(false)
}

fn wake_sibling_lane(is_nai: bool, coord: &Arc<(Mutex<LaneCoordinator>, Condvar)>) {
    let (lock, cvar) = &**coord;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if is_nai {
        guard.nai_idle = false;
    } else {
        guard.comfy_idle = false;
    }
    cvar.notify_all();
}

#[allow(clippy::too_many_arguments)]
fn run_novelai_lane_persistent(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
    heartbeat: &LeaseHeartbeatGuard,
    coord: &Arc<(Mutex<LaneCoordinator>, Condvar)>,
    release_lock: &Mutex<AtelierStore>,
    worker_id: &str,
    live_server: Option<&LiveEventServer>,
) -> Result<LaneStats> {
    let _exit_guard = LaneExitGuard {
        is_nai: true,
        coord,
    };
    let Some(mut store) = AtelierStore::open_existing_lightweight(workspace_dir)? else {
        return Ok(LaneStats::default());
    };
    let mut stats = LaneStats::default();
    let mut last_nai_finished: Option<Instant> = None;
    let mut cache = WorkerSessionCache::default();
    let shared_client: Option<NovelAiClient> = runtime
        .novelai_token
        .as_ref()
        .map(|tok| NovelAiClient::new(runtime.novelai_url.clone(), tok.clone(), 120_000));

    loop {
        if heartbeat.is_lease_lost() {
            break;
        }
        match store.claim_next_queued_job(Some("novelai"), Some(worker_id)) {
            Ok(Some(job)) => {
                wake_sibling_lane(true, coord);
                stats.processed += 1;
                if let Some(srv) = live_server {
                    srv.publish_event(
                        "progress",
                        &json!(LiveProgressInfo {
                            job_id: job.id.clone(),
                            slot_id: job.slot_id.clone(),
                            backend: "novelai".to_string(),
                            node: Some("generate".to_string()),
                            step: 0,
                            max_steps: 1,
                            updated_at: now_epoch_ms(),
                        }),
                    );
                }
                let res = execute_novelai_job(
                    workspace_dir,
                    &mut store,
                    options,
                    heartbeat,
                    worker_id,
                    &job,
                    &mut last_nai_finished,
                    &mut cache,
                    shared_client.as_ref(),
                );
                record_job_outcome(&mut store, heartbeat, &job, res, &mut stats, live_server)?;
                wake_sibling_lane(true, coord);
            }
            Ok(None) => {
                if try_coordinate_idle(true, heartbeat, coord, release_lock, worker_id)? {
                    break;
                }
            }
            Err(UibeniError::Backend { ref code, .. }) if code == "WORKER_LEASE_LOST" => {
                heartbeat.mark_lease_lost();
                break;
            }
            Err(err) => return Err(err),
        }
    }

    Ok(stats)
}

struct InFlightComfyJob {
    job: JobRecord,
    spec: ResolvedComfyUiSpec,
    prompt_id: String,
    recipe: Value,
}

#[allow(clippy::too_many_arguments)]
fn run_comfyui_lane_persistent(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    heartbeat: &LeaseHeartbeatGuard,
    coord: &Arc<(Mutex<LaneCoordinator>, Condvar)>,
    release_lock: &Mutex<AtelierStore>,
    worker_id: &str,
    live_server: Option<&LiveEventServer>,
) -> Result<LaneStats> {
    let _exit_guard = LaneExitGuard {
        is_nai: false,
        coord,
    };
    let Some(mut store) = AtelierStore::open_existing_lightweight(workspace_dir)? else {
        return Ok(LaneStats::default());
    };
    let mut stats = LaneStats::default();
    let mut cache = WorkerSessionCache::default();
    let client_id = uuid::Uuid::new_v4().to_string();
    let shared_client = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        300_000,
    );
    let mut ws: Option<ComfyWsStream> = None;
    let mut ws_attempted = false;

    loop {
        if heartbeat.is_lease_lost() {
            break;
        }
        let mut in_flight = submit_next_comfy_job(
            workspace_dir,
            &mut store,
            &shared_client,
            heartbeat,
            worker_id,
            &mut cache,
            &client_id,
            &mut ws,
            &mut ws_attempted,
            &mut stats,
            live_server,
        )?;

        if in_flight.is_none() {
            if try_coordinate_idle(false, heartbeat, coord, release_lock, worker_id)? {
                break;
            }
            continue;
        }

        wake_sibling_lane(false, coord);
        while let Some(current) = in_flight {
            let prefetched = submit_next_comfy_job(
                workspace_dir,
                &mut store,
                &shared_client,
                heartbeat,
                worker_id,
                &mut cache,
                &client_id,
                &mut ws,
                &mut ws_attempted,
                &mut stats,
                live_server,
            );

            let res = await_and_save_comfy_job(
                workspace_dir,
                &mut store,
                &shared_client,
                heartbeat,
                &current,
                &mut ws,
                live_server,
            );
            record_job_outcome(
                &mut store,
                heartbeat,
                &current.job,
                res,
                &mut stats,
                live_server,
            )?;
            wake_sibling_lane(false, coord);

            if heartbeat.is_lease_lost() {
                break;
            }
            // Finish the current remote prompt even when the next claim failed.
            in_flight = prefetched?;
        }
    }

    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn submit_next_comfy_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    client: &ComfyUiClient,
    heartbeat: &LeaseHeartbeatGuard,
    worker_id: &str,
    cache: &mut WorkerSessionCache,
    client_id: &str,
    ws: &mut Option<ComfyWsStream>,
    ws_attempted: &mut bool,
    stats: &mut LaneStats,
    live_server: Option<&LiveEventServer>,
) -> Result<Option<InFlightComfyJob>> {
    loop {
        if heartbeat.is_lease_lost() {
            return Ok(None);
        }
        let job = match store.claim_next_queued_job(Some("comfyui"), Some(worker_id)) {
            Ok(Some(j)) => j,
            Ok(None) => return Ok(None),
            Err(UibeniError::Backend { ref code, .. }) if code == "WORKER_LEASE_LOST" => {
                heartbeat.mark_lease_lost();
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        stats.processed += 1;
        match prepare_and_submit_comfy_job(
            workspace_dir,
            store,
            client,
            worker_id,
            &job,
            cache,
            client_id,
            ws,
            ws_attempted,
        ) {
            Ok(submitted) => return Ok(Some(submitted)),
            Err(err) => {
                record_job_outcome(store, heartbeat, &job, Err(err), stats, live_server)?;
                if heartbeat.is_lease_lost() {
                    return Ok(None);
                }
            }
        }
    }
}

fn apply_comfy_params_override(workflow: &mut BTreeMap<String, Value>, ov: &JobParamsOverride) {
    if ov.is_empty() {
        return;
    }
    let effective_cfg = ov.cfg.or(ov.scale);
    let effective_denoise = ov.denoise.or(ov.strength);
    for node_val in workflow.values_mut() {
        let Some(obj) = node_val.as_object_mut() else {
            continue;
        };
        let class_type = obj.get("class_type").and_then(Value::as_str).unwrap_or("");
        let is_sampler = class_type.contains("Sampler") || class_type.contains("KSampler");
        let is_latent = class_type.contains("EmptyLatent") || class_type.contains("LatentImage");
        let Some(inputs) = obj.get_mut("inputs").and_then(Value::as_object_mut) else {
            continue;
        };
        if is_sampler {
            if let Some(cfg) = effective_cfg {
                if inputs.get("cfg").is_some_and(|v| !v.is_array()) {
                    inputs.insert("cfg".to_string(), json!(cfg));
                }
            }
            if let Some(denoise) = effective_denoise {
                if inputs.get("denoise").is_some_and(|v| !v.is_array()) {
                    inputs.insert("denoise".to_string(), json!(denoise));
                }
            }
            if let Some(steps) = ov.steps {
                if inputs.get("steps").is_some_and(|v| !v.is_array()) {
                    inputs.insert("steps".to_string(), json!(steps));
                }
            }
            if let Some(ref sampler) = ov.sampler {
                let trimmed = sampler.trim();
                if !trimmed.is_empty() && inputs.get("sampler_name").is_some_and(|v| !v.is_array())
                {
                    inputs.insert("sampler_name".to_string(), json!(trimmed));
                }
            }
            if let Some(ref scheduler) = ov.noise_schedule {
                let trimmed = scheduler.trim();
                if !trimmed.is_empty() && inputs.get("scheduler").is_some_and(|v| !v.is_array()) {
                    inputs.insert("scheduler".to_string(), json!(trimmed));
                }
            }
        }
        if is_latent {
            if let Some(w) = ov.width {
                if inputs.get("width").is_some_and(|v| !v.is_array()) {
                    inputs.insert("width".to_string(), json!(w));
                }
            }
            if let Some(h) = ov.height {
                if inputs.get("height").is_some_and(|v| !v.is_array()) {
                    inputs.insert("height".to_string(), json!(h));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_and_submit_comfy_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    client: &ComfyUiClient,
    worker_id: &str,
    job: &JobRecord,
    cache: &mut WorkerSessionCache,
    client_id: &str,
    ws: &mut Option<ComfyWsStream>,
    ws_attempted: &mut bool,
) -> Result<InFlightComfyJob> {
    let NativeSpec::Comfyui(spec) = cache.compile_job(workspace_dir, job)? else {
        return Err(UibeniError::Profile(format!(
            "job '{}' no longer has a ComfyUI profile",
            job.id
        )));
    };
    let mut inputs = JobInputs::new(store, job);
    if job.remote_job_id.is_none() {
        inputs.verify(0, |inputs| {
            spec.input_hash_with(|path| inputs.static_sha256(path))
        })?;
    }

    if !*ws_attempted {
        *ws_attempted = true;
        *ws = client.connect_ws(client_id);
    }

    if let Some(ref existing_prompt_id) = job.remote_job_id {
        store.mark_comfy_job_reattached_running(&job.id, existing_prompt_id, Some(worker_id))?;
        let recipe = json!({
            "backend": "comfyui",
            "profile": job.profile_path,
            "workflow": spec.workflow_rel_path,
            "seed": job.seed,
            "batch_size": job.batch_size,
            "stage": job.stage,
            "parent_candidate_id": job.parent_candidate_id,
            "params_override": job.params_override,
            "reattached": true,
        });
        return Ok(InFlightComfyJob {
            job: job.clone(),
            spec,
            prompt_id: existing_prompt_id.clone(),
            recipe,
        });
    }

    let mut workflow = spec.workflow_template.clone();
    let mut had_image_upload = false;
    let mut resolved_bindings_summary = serde_json::Map::new();

    for binding in &spec.bindings {
        let val = match &binding.value {
            ResolvedComfyValue::Json(v) => v.clone(),
            ResolvedComfyValue::Seed { offset } => {
                let effective = (job.seed as i64).saturating_add(*offset).max(0);
                Value::from(effective)
            }
            ResolvedComfyValue::Image(img_ref) => {
                let image = inputs.image(img_ref)?;
                let remote_name =
                    client.upload_image_bytes_cached(store, &image.path, &image.bytes)?;
                had_image_upload = true;
                Value::String(remote_name)
            }
        };
        let label = format!("{}.{}", binding.node_id, binding.field);
        resolved_bindings_summary.insert(label, val.clone());
        if let Some(inputs) = workflow
            .get_mut(&binding.node_id)
            .and_then(Value::as_object_mut)
            .and_then(|n| n.get_mut("inputs"))
            .and_then(Value::as_object_mut)
        {
            inputs.insert(binding.field.clone(), val);
        }
    }

    if let Some((ref batch_node_id, ref batch_field)) = spec.batch_size_target {
        if let Some(inputs) = workflow
            .get_mut(batch_node_id)
            .and_then(Value::as_object_mut)
            .and_then(|n| n.get_mut("inputs"))
            .and_then(Value::as_object_mut)
        {
            inputs.insert(batch_field.clone(), Value::from(job.batch_size.max(1)));
        }
    }

    if let Some(ref ov) = job.params_override {
        apply_comfy_params_override(&mut workflow, ov);
    }

    let recipe = json!({
        "backend": "comfyui",
        "profile": job.profile_path,
        "workflow": spec.workflow_rel_path,
        "seed": job.seed,
        "batch_size": job.batch_size,
        "stage": job.stage,
        "parent_candidate_id": job.parent_candidate_id,
        "params_override": job.params_override,
        "bindings": Value::Object(resolved_bindings_summary),
        "anchor_inputs": inputs.into_anchors(),
    });

    let prompt_id = match client.submit_prompt_with_client_id(&workflow, client_id, || {
        store.mark_job_submitting(&job.id, Some(worker_id))
    }) {
        Ok(id) => id,
        Err(err) => {
            if had_image_upload {
                let msg = err.to_string().to_ascii_lowercase();
                if msg.contains("loadimage") || msg.contains("invalid image file") {
                    let _ = client.invalidate_upload_cache_with_store(store);
                }
            }
            return Err(err);
        }
    };

    store.mark_job_running(&job.id, Some(&prompt_id), Some(worker_id))?;

    Ok(InFlightComfyJob {
        job: job.clone(),
        spec,
        prompt_id,
        recipe,
    })
}

fn await_and_save_comfy_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    client: &ComfyUiClient,
    heartbeat: &LeaseHeartbeatGuard,
    in_flight: &InFlightComfyJob,
    ws: &mut Option<ComfyWsStream>,
    live_server: Option<&LiveEventServer>,
) -> Result<()> {
    let job_id = in_flight.job.id.clone();
    let slot_id = in_flight.job.slot_id.clone();
    let max_images = in_flight.job.batch_size.max(1) as usize;
    let mut last_reported_step: Option<(u32, u32)> = None;
    let mut last_disk_write = Instant::now() - Duration::from_secs(2);
    let mut last_preview_emit = Instant::now() - Duration::from_secs(2);
    let cur_step = std::cell::Cell::new(0u32);
    let cur_max = std::cell::Cell::new(0u32);

    let images = client.wait_for_prompt_done_with_preview(
        ws,
        &in_flight.prompt_id,
        in_flight.spec.output_node.as_deref(),
        max_images,
        in_flight.spec.poll_interval_ms,
        in_flight.spec.timeout_ms,
        || {
            if heartbeat.is_lease_lost() {
                ComfyWaitAbort::LeaseLost
            } else if store
                .get_job(&job_id)
                .ok()
                .flatten()
                .map(|j| j.status == JobStatus::Cancelled)
                .unwrap_or(false)
            {
                ComfyWaitAbort::Cancelled
            } else {
                ComfyWaitAbort::None
            }
        },
        |evt| {
            cur_step.set(evt.value);
            cur_max.set(evt.max);
            let key = (evt.value, evt.max);
            if last_reported_step != Some(key) {
                last_reported_step = Some(key);
                let info = LiveProgressInfo {
                    job_id: job_id.clone(),
                    slot_id: slot_id.clone(),
                    backend: "comfyui".to_string(),
                    node: evt.node,
                    step: evt.value,
                    max_steps: evt.max,
                    updated_at: now_epoch_ms(),
                };
                if let Some(srv) = live_server {
                    srv.publish_event("progress", &json!(info));
                }
                if last_disk_write.elapsed() >= Duration::from_millis(500)
                    || (evt.max > 0 && evt.value >= evt.max)
                {
                    last_disk_write = Instant::now();
                    write_live_progress(workspace_dir, &info);
                }
            }
        },
        |frame| {
            if let Some(srv) = live_server {
                if last_preview_emit.elapsed() >= Duration::from_millis(220) {
                    last_preview_emit = Instant::now();
                    let ev = LivePreviewEvent {
                        job_id: job_id.clone(),
                        slot_id: slot_id.clone(),
                        backend: "comfyui".to_string(),
                        step: cur_step.get(),
                        max_steps: cur_max.get(),
                        mime: frame.mime,
                        data_b64: B64.encode(&frame.bytes),
                        updated_at: now_epoch_ms(),
                    };
                    srv.publish_event("preview", &json!(ev));
                }
            }
        },
    )?;

    if images.is_empty() {
        return Err(UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_NO_IMAGE".to_string(),
            message: "ComfyUI returned no output image".to_string(),
            uncertain: false,
        });
    }

    save_comfy_outputs_and_complete(
        store,
        &in_flight.job,
        &images,
        Some(&in_flight.spec.workflow_rel_path),
        &in_flight.prompt_id,
        Some(&in_flight.recipe),
        false,
    )
}

fn record_job_outcome(
    store: &mut AtelierStore,
    heartbeat: &LeaseHeartbeatGuard,
    job: &JobRecord,
    result: Result<()>,
    stats: &mut LaneStats,
    live_server: Option<&LiveEventServer>,
) -> Result<()> {
    if heartbeat.is_lease_lost() {
        return Ok(());
    }
    let status_label = match result {
        Ok(()) => {
            stats.completed += 1;
            "completed"
        }
        Err(UibeniError::Backend { code, .. }) if code == "WORKER_LEASE_LOST" => {
            heartbeat.mark_lease_lost();
            return Ok(());
        }
        Err(UibeniError::Backend { code, .. }) if code == "QUEUE_PAUSED" => "queued",
        Err(UibeniError::Backend { code, .. }) if code == "ANCHOR_NOT_READY" => {
            if store.demote_queued_job_to_waiting(&job.id)? {
                "waiting_anchor"
            } else {
                return Ok(());
            }
        }
        Err(UibeniError::Backend {
            code,
            message,
            uncertain,
            ..
        }) => {
            let current_status = store.get_job(&job.id)?.map(|j| j.status);
            if matches!(current_status, Some(JobStatus::Cancelled)) {
                "cancelled"
            } else if matches!(current_status, Some(JobStatus::Uncertain)) {
                return Ok(());
            } else if uncertain {
                store.mark_job_uncertain(&job.id, &code, &message, None)?;
                stats.uncertain += 1;
                "uncertain"
            } else if matches!(current_status, Some(JobStatus::Cancelling))
                || code == "COMFYUI_CANCELLED"
                || code == "NOVELAI_CANCELLED"
            {
                store.mark_job_cancelled(&job.id)?;
                "cancelled"
            } else if store.fail_active_job(&job.id, &code, &message, None)? {
                stats.failed += 1;
                "failed"
            } else {
                return Ok(());
            }
        }
        Err(err) => {
            let current_status = store.get_job(&job.id)?.map(|j| j.status);
            if matches!(current_status, Some(JobStatus::Cancelling)) {
                store.mark_job_cancelled(&job.id)?;
                "cancelled"
            } else if store.fail_active_job(
                &job.id,
                "JOB_EXECUTION_ERROR",
                &err.to_string(),
                None,
            )? {
                stats.failed += 1;
                "failed"
            } else {
                return Ok(());
            }
        }
    };

    if let Some(srv) = live_server {
        srv.publish_event(
            "job",
            &json!({
                "job_id": job.id,
                "slot_id": job.slot_id,
                "backend": job.backend,
                "status": status_label,
                "updated_at": now_epoch_ms(),
            }),
        );
        srv.publish_event(
            "clear_progress",
            &json!({
                "job_id": job.id,
                "slot_id": job.slot_id,
                "backend": job.backend,
            }),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_novelai_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    options: &WorkerOptions,
    heartbeat: &LeaseHeartbeatGuard,
    worker_id: &str,
    job: &JobRecord,
    last_nai_finished: &mut Option<Instant>,
    cache: &mut WorkerSessionCache,
    client: Option<&NovelAiClient>,
) -> Result<()> {
    let NativeSpec::Novelai(mut spec) = cache.compile_job(workspace_dir, job)? else {
        return Err(UibeniError::Profile(format!(
            "job '{}' no longer has a NovelAI profile",
            job.id
        )));
    };
    let client = client.ok_or_else(|| UibeniError::Backend {
        backend: "novelai",
        code: "NOVELAI_TOKEN_MISSING".to_string(),
        message: "NovelAI API token is not configured (set NOVELAI_API_TOKEN or run 'uibeni auth set-novelai-token')".to_string(),
        uncertain: false,
    })?;
    if let Some(ref ov) = job.params_override {
        apply_novelai_params_override(&mut spec, ov)?;
    }
    let mut inputs = JobInputs::new(store, job);
    inputs.verify(spec.estimated_anlas, |inputs| {
        spec.input_hash_with(|path| inputs.static_sha256(path))
    })?;

    if let Some(prev) = *last_nai_finished {
        let min_ms = spec.jitter_min_ms.max(options.min_jitter_floor_ms);
        let max_ms = spec.jitter_max_ms.max(min_ms);
        let target_ms = random_range_u64(min_ms, max_ms);
        let elapsed = prev.elapsed();
        let delay = Duration::from_millis(target_ms);
        if delay > elapsed {
            thread::sleep(delay - elapsed);
        }
    }

    let mut normalized_refs = Vec::with_capacity(spec.references.len());
    for r in &spec.references {
        normalized_refs.push(cache.get_or_normalize_nai_ref(
            &spec.model,
            inputs.image(&r.source)?,
            r.crop.as_ref(),
        )?);
    }

    let img2img_png = if let Some(ref i2i) = spec.img2img {
        Some(cache.get_or_encode_nai_img2img(inputs.image(&i2i.source)?)?)
    } else {
        None
    };

    let anchor_inputs = inputs.into_anchors();
    let ref_slices: Vec<&[u8]> = normalized_refs.iter().map(|b| b.as_slice()).collect();
    let payload = build_novelai_request(
        &spec,
        job.seed,
        &ref_slices,
        img2img_png.as_deref().map(Vec::as_slice),
    );

    const MAX_BUSY_RETRIES: usize = 5;
    let backoff_schedule_ms: [u64; MAX_BUSY_RETRIES] = if options.min_jitter_floor_ms == 0 {
        [15, 25, 40, 60, 80]
    } else {
        [2_500, 5_000, 9_000, 14_000, 20_000]
    };
    let mut busy_attempt = 0usize;
    let output = loop {
        let res = client.generate_image_with_timeout(&payload, spec.timeout_ms, || {
            store.mark_novelai_job_sending(&job.id, Some(worker_id))
        });
        *last_nai_finished = Some(Instant::now());
        match res {
            Ok(out) => break out,
            Err(UibeniError::Backend {
                ref code,
                uncertain: false,
                ..
            }) if code == "NOVELAI_BUSY" && busy_attempt < MAX_BUSY_RETRIES => {
                if !store.requeue_running_job_for_retry(&job.id, Some(worker_id))? {
                    return Err(UibeniError::Backend {
                        backend: "novelai",
                        code: "NOVELAI_CANCELLED".to_string(),
                        message: "job cancelled during retry backoff".to_string(),
                        uncertain: false,
                    });
                }
                let base_ms = backoff_schedule_ms[busy_attempt];
                let jitter_ms = if options.min_jitter_floor_ms == 0 {
                    0
                } else {
                    random_range_u64(0, 1_000)
                };
                let mut remaining_ms = base_ms.saturating_add(jitter_ms);
                while remaining_ms > 0 {
                    if heartbeat.is_lease_lost() {
                        return Err(UibeniError::Backend {
                            backend: "novelai",
                            code: "WORKER_LEASE_LOST".to_string(),
                            message: "worker lease lost during backoff".to_string(),
                            uncertain: false,
                        });
                    }
                    let slice = remaining_ms.min(200);
                    thread::sleep(Duration::from_millis(slice));
                    remaining_ms -= slice;
                }
                if heartbeat.is_lease_lost() {
                    return Err(UibeniError::Backend {
                        backend: "novelai",
                        code: "WORKER_LEASE_LOST".to_string(),
                        message: "worker lease lost during backoff".to_string(),
                        uncertain: false,
                    });
                }
                busy_attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };

    let recipe = json!({
        "backend": "novelai",
        "profile": job.profile_path,
        "model": spec.model,
        "width": spec.width,
        "height": spec.height,
        "steps": spec.steps,
        "scale": spec.scale,
        "sampler": spec.sampler,
        "noise_schedule": spec.noise_schedule,
        "cfg_rescale": spec.cfg_rescale,
        "quality_toggle": spec.quality_toggle,
        "uc_preset": spec.uc_preset,
        "variety_plus": spec.variety_plus,
        "effort": spec.effort,
        "seed": job.seed,
        "stage": job.stage,
        "parent_candidate_id": job.parent_candidate_id,
        "params_override": job.params_override,
        "base_caption": spec.base_caption,
        "negative_prompt": spec.negative_prompt,
        "characters": spec.characters.iter().map(|c| json!({
            "prompt": c.prompt,
            "negative_prompt": c.negative_prompt,
        })).collect::<Vec<_>>(),
        "references": spec.references.len(),
        "img2img_strength": spec.img2img.as_ref().map(|i| i.strength),
        "anchor_inputs": anchor_inputs,
    });

    let meta = json!({
        "backend": "novelai",
        "model": spec.model,
        "width": spec.width,
        "height": spec.height,
        "steps": spec.steps,
        "scale": spec.scale,
        "sampler": spec.sampler,
        "seed": job.seed,
        "stage": job.stage,
        "parent_candidate_id": job.parent_candidate_id,
        "base_caption": spec.base_caption,
        "references": spec.references.len(),
        "img2img": spec.img2img.is_some(),
    });
    save_novelai_output(store, job, &output, meta, recipe)
}

pub fn random_seed_u64() -> u64 {
    (uuid::Uuid::new_v4().as_u128() & 0x7FFF_FFFF) as u64
}

fn random_range_u64(min: u64, max: u64) -> u64 {
    if max <= min {
        return min;
    }
    let span = max - min + 1;
    let rand_val = (uuid::Uuid::new_v4().as_u128() as u64) % span;
    min + rand_val
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_seed_fits_signed_31_bit_range() {
        for _ in 0..100 {
            let s = random_seed_u64();
            assert!(s <= 0x7FFF_FFFF);
        }
    }

    #[test]
    fn resolve_uibeni_cli_bin_never_falls_back_to_studio_exe() {
        let dir = tempfile::tempdir().unwrap();
        let bin_name = if cfg!(windows) {
            "uibeni.exe"
        } else {
            "uibeni"
        };
        let studio_dir = dir.path().join("studio_only");
        fs::create_dir_all(&studio_dir).unwrap();
        let studio_exe = studio_dir.join(if cfg!(windows) {
            "uibeni-studio.exe"
        } else {
            "uibeni-studio"
        });
        fs::write(&studio_exe, b"gui").unwrap();

        // Missing sibling & empty PATH must return NotFound rather than re-spawning studio GUI.
        let err = resolve_uibeni_cli_bin_from(None, &studio_exe, Some(std::ffi::OsStr::new("")))
            .unwrap_err();
        assert!(matches!(err, UibeniError::NotFound(_)), "err={err:?}");

        // PATH resolution succeeds when CLI binary is on PATH.
        let path_dir = dir.path().join("path_bin");
        fs::create_dir_all(&path_dir).unwrap();
        let path_cli = path_dir.join(bin_name);
        fs::write(&path_cli, b"cli").unwrap();
        let found_path =
            resolve_uibeni_cli_bin_from(None, &studio_exe, Some(path_dir.as_os_str())).unwrap();
        assert_eq!(found_path, path_cli);

        // Sibling binary takes precedence over PATH.
        let sibling_cli = studio_dir.join(bin_name);
        fs::write(&sibling_cli, b"cli-sibling").unwrap();
        let found_sibling =
            resolve_uibeni_cli_bin_from(None, &studio_exe, Some(path_dir.as_os_str())).unwrap();
        assert_eq!(found_sibling, sibling_cli);

        // Explicit UIBENI_CLI_BIN takes precedence over everything.
        let custom_cli = dir.path().join("custom_uibeni.exe");
        fs::write(&custom_cli, b"cli-custom").unwrap();
        let found_custom = resolve_uibeni_cli_bin_from(
            Some(custom_cli.to_str().unwrap()),
            &studio_exe,
            Some(path_dir.as_os_str()),
        )
        .unwrap();
        assert_eq!(found_custom, custom_cli);
    }
}
