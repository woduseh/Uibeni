mod curation;
mod jobs;
mod lease;

use crate::{
    error::{Result, UibeniError},
    manifest::SelectionState,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const UIBENI_RUNTIME_DIR: &str = ".uibeni";
pub const QUEUE_DB_FILENAME: &str = "queue.db";
pub const DEFAULT_LEASE_TTL_MS: i64 = 15_000;
pub const SCHEMA_VERSION: i32 = 6;

pub(super) const CANDIDATE_SELECT_COLS: &str =
    "id, slot_id, job_id, backend, profile_path, file_rel_path,
    sha256, width, height, seed, rejected, meta_json, created_at,
    dhash, sharpness, stage, parent_candidate_id, generation_hop, recipe_json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub enum JobStatus {
    Queued,
    WaitingAnchor,
    Submitting,
    Running,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    Uncertain,
}

impl JobStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::WaitingAnchor => "waiting_anchor",
            Self::Submitting => "submitting",
            Self::Running => "running",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Uncertain => "uncertain",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "queued" => Ok(Self::Queued),
            "waiting_anchor" => Ok(Self::WaitingAnchor),
            "submitting" => Ok(Self::Submitting),
            "running" => Ok(Self::Running),
            "cancelling" => Ok(Self::Cancelling),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "uncertain" => Ok(Self::Uncertain),
            other => Err(UibeniError::Database(format!(
                "unknown job status '{other}'"
            ))),
        }
    }

    pub fn is_terminal_or_parked(&self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Cancelled
                | Self::Uncertain
                | Self::WaitingAnchor
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct CropRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl CropRect {
    pub fn validate(&self) -> Result<()> {
        let finite =
            self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite();
        if !finite
            || self.x < 0.0
            || self.y < 0.0
            || self.w <= 0.0
            || self.h <= 0.0
            || self.x + self.w > 1.0001
            || self.y + self.h > 1.0001
        {
            return Err(UibeniError::Export(format!(
                "invalid normalized crop rect: {:?}",
                self
            )));
        }
        Ok(())
    }
}

pub fn deserialize_optional_crop_rect<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<CropRect>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum CropRectInput {
        Object(CropRect),
        Tuple([f64; 4]),
    }

    let opt = Option::<CropRectInput>::deserialize(deserializer)?;
    Ok(opt.map(|input| match input {
        CropRectInput::Object(rect) => rect,
        CropRectInput::Tuple([x, y, w, h]) => CropRect { x, y, w, h },
    }))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct JobParamsOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg_rescale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variety_plus: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(test, ts(type = "Record<string, unknown>"))]
    pub bindings: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(test, ts(type = "Record<string, unknown>"))]
    pub extra_params: BTreeMap<String, Value>,
}

impl JobParamsOverride {
    pub fn is_empty(&self) -> bool {
        self.scale.is_none()
            && self.cfg.is_none()
            && self.denoise.is_none()
            && self.strength.is_none()
            && self.noise.is_none()
            && self.steps.is_none()
            && self.cfg_rescale.is_none()
            && self.sampler.is_none()
            && self.noise_schedule.is_none()
            && self.variety_plus.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.vars.is_empty()
            && self.bindings.is_empty()
            && self.extra_params.is_empty()
    }

    pub fn merge_from(&mut self, other: &Self) {
        if let Some(v) = other.scale {
            self.scale = Some(v);
        }
        if let Some(v) = other.cfg {
            self.cfg = Some(v);
        }
        if let Some(v) = other.denoise {
            self.denoise = Some(v);
        }
        if let Some(v) = other.strength {
            self.strength = Some(v);
        }
        if let Some(v) = other.noise {
            self.noise = Some(v);
        }
        if let Some(v) = other.steps {
            self.steps = Some(v);
        }
        if let Some(v) = other.cfg_rescale {
            self.cfg_rescale = Some(v);
        }
        if let Some(ref v) = other.sampler {
            self.sampler = Some(v.clone());
        }
        if let Some(ref v) = other.noise_schedule {
            self.noise_schedule = Some(v.clone());
        }
        if let Some(v) = other.variety_plus {
            self.variety_plus = Some(v);
        }
        if let Some(v) = other.width {
            self.width = Some(v);
        }
        if let Some(v) = other.height {
            self.height = Some(v);
        }
        if let Some(ref v) = other.model {
            self.model = Some(v.clone());
        }
        if let Some(ref v) = other.effort {
            self.effort = Some(v.clone());
        }
        for (k, v) in &other.vars {
            self.vars.insert(k.clone(), v.clone());
        }
        for (k, v) in &other.bindings {
            self.bindings.insert(k.clone(), v.clone());
        }
        for (k, v) in &other.extra_params {
            self.extra_params.insert(k.clone(), v.clone());
        }
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(v) = self.scale {
            if !v.is_finite() || !(0.0..=30.0).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.scale must be 0.0..=30.0, got {v}"
                )));
            }
        }
        if let Some(v) = self.cfg {
            if !v.is_finite() || !(0.0..=30.0).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.cfg must be 0.0..=30.0, got {v}"
                )));
            }
        }
        if let Some(v) = self.denoise {
            if !v.is_finite() || !(0.01..=1.0).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.denoise must be 0.01..=1.0, got {v}"
                )));
            }
        }
        if let Some(v) = self.strength {
            if !v.is_finite() || !(0.01..=0.99).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.strength must be 0.01..=0.99, got {v}"
                )));
            }
        }
        if let Some(v) = self.noise {
            if !v.is_finite() || !(0.0..=0.99).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.noise must be 0.0..=0.99, got {v}"
                )));
            }
        }
        if let Some(v) = self.steps {
            if !(1..=150).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.steps must be 1..=150, got {v}"
                )));
            }
        }
        if let Some(v) = self.cfg_rescale {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.cfg_rescale must be 0.0..=1.0, got {v}"
                )));
            }
        }
        if let Some(ref s) = self.sampler {
            if s.trim().is_empty() || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.sampler is invalid: '{s}'"
                )));
            }
        }
        if let Some(ref ns) = self.noise_schedule {
            if ns.trim().is_empty() || ns.len() > 64 || !ns.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.noise_schedule is invalid: '{ns}'"
                )));
            }
        }
        if let Some(w) = self.width {
            if !(64..=4096).contains(&w) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.width must be 64..=4096, got {w}"
                )));
            }
        }
        if let Some(h) = self.height {
            if !(64..=4096).contains(&h) {
                return Err(UibeniError::Manifest(format!(
                    "params_override.height must be 64..=4096, got {h}"
                )));
            }
        }
        if let Some(ref model) = self.model {
            let trimmed = model.trim();
            if trimmed.is_empty()
                || trimmed.len() > 128
                || !trimmed.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
                })
            {
                return Err(UibeniError::Manifest(format!(
                    "params_override.model is invalid: '{model}'"
                )));
            }
        }
        if let Some(ref effort) = self.effort {
            let trimmed = effort.trim();
            if trimmed.is_empty()
                || trimmed.len() > 32
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err(UibeniError::Manifest(format!(
                    "params_override.effort is invalid: '{effort}'"
                )));
            }
        }
        Ok(())
    }
}

fn default_job_batch_size() -> u32 {
    1
}

fn default_job_stage() -> String {
    "final".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct JobRecord {
    pub id: String,
    pub batch_id: String,
    pub slot_id: String,
    pub profile_path: String,
    pub backend: String,
    pub sample_index: u32,
    #[cfg_attr(test, ts(type = "number"))]
    pub seed: u64,
    pub status: JobStatus,
    pub depends_on: Vec<String>,
    pub estimated_anlas: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_hash: Option<String>,
    #[serde(default = "default_job_batch_size")]
    pub batch_size: u32,
    #[serde(default = "default_job_stage")]
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params_override: Option<JobParamsOverride>,
    #[serde(default)]
    pub auto_stage: bool,
    #[serde(default)]
    pub auto_lock: bool,
    pub remote_job_id: Option<String>,
    pub candidate_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    #[cfg_attr(test, ts(type = "unknown | null"))]
    pub diagnostic: Option<Value>,
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
    #[cfg_attr(test, ts(type = "number"))]
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewJobInput {
    pub id: String,
    pub batch_id: String,
    pub slot_id: String,
    pub profile_path: String,
    pub backend: String,
    pub sample_index: u32,
    pub seed: u64,
    pub depends_on: Vec<String>,
    pub estimated_anlas: u32,
    pub input_hash: Option<String>,
    pub batch_size: u32,
    pub stage: String,
    pub parent_candidate_id: Option<String>,
    pub params_override: Option<JobParamsOverride>,
    pub auto_stage: bool,
    pub auto_lock: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateRecord {
    pub id: String,
    pub slot_id: String,
    pub job_id: Option<String>,
    pub backend: String,
    pub profile_path: String,
    pub file_rel_path: String,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub seed: u64,
    pub rejected: bool,
    pub meta: Value,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dhash: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<f32>,
    #[serde(default = "default_job_stage")]
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    #[serde(default)]
    pub generation_hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectionRecord {
    pub slot_id: String,
    pub state: SelectionState,
    pub crop: Option<CropRect>,
    pub updated_at: i64,
}

impl SelectionRecord {
    // A reviewer may have staged, replaced or locked a target while we
    // compiled the batch. Crop-only changes remain independent of admission.
    fn check_selection_unchanged(&self, expected: &BTreeMap<String, Self>) -> Result<()> {
        let prior = expected
            .get(&self.slot_id)
            .map(|s| &s.state)
            .unwrap_or(&SelectionState::Empty);
        if &self.state != prior {
            return Err(UibeniError::Manifest(format!(
                "slot '{}' selection changed during preparation. Review the selection before retrying",
                self.slot_id
            )));
        }
        Ok(())
    }

    pub fn empty(slot_id: impl Into<String>) -> Self {
        Self {
            slot_id: slot_id.into(),
            state: SelectionState::Empty,
            crop: None,
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct WorkerLeaseInfo {
    pub worker_id: String,
    pub pid: u32,
    #[cfg_attr(test, ts(type = "number"))]
    pub started_at: i64,
    #[cfg_attr(test, ts(type = "number"))]
    pub heartbeat_at: i64,
    #[cfg_attr(test, ts(type = "number"))]
    pub expires_at: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct QueueCounts {
    pub queued: usize,
    pub waiting_anchor: usize,
    pub submitting: usize,
    pub running: usize,
    #[serde(default)]
    pub cancelling: usize,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub uncertain: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotLastError {
    pub job_id: String,
    pub status: JobStatus,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportLedgerEntry {
    pub target_bot_dir: String,
    pub output_rel_path: String,
    pub slot_id: String,
    pub candidate_id: String,
    pub input_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_sha256: Option<String>,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadCacheRecord {
    pub name: String,
    pub subfolder: String,
}

#[derive(Debug, Clone, Default)]
pub struct ReviewDecisionTxInput {
    pub unlocks: Vec<String>,
    pub unstages: Vec<String>,
    pub rejects: BTreeMap<String, Vec<String>>,
    pub picks: BTreeMap<String, String>,
    pub locks: BTreeMap<String, String>,
    pub require_staged: bool,
    pub require_unlocked: bool,
    pub crops: BTreeMap<String, Option<CropRect>>,
    pub reroll_slots: Vec<String>,
    pub reroll_jobs: Vec<NewJobInput>,
}

#[derive(Debug, Clone)]
pub struct ReviewDecisionTxOutput {
    pub unlocked_count: usize,
    pub unstaged_count: usize,
    pub rejected_count: usize,
    pub staged_count: usize,
    pub locked_count: usize,
    pub cropped_count: usize,
    pub promoted_waiting_jobs: usize,
    pub selections: BTreeMap<String, SelectionRecord>,
    pub reroll_inserted: Vec<JobRecord>,
}

pub struct AtelierStore {
    pub(super) workspace_dir: PathBuf,
    pub(super) conn: Connection,
}

#[derive(Default)]
pub struct StudioSnapshotBundle {
    pub studio_rev: i64,
    pub selections: BTreeMap<String, SelectionRecord>,
    pub active_and_uncertain: Vec<JobRecord>,
    pub recent_jobs: Vec<JobRecord>,
    pub queue_counts: QueueCounts,
    pub paused: bool,
    pub lease: Option<WorkerLeaseInfo>,
    pub all_candidates: BTreeMap<String, Vec<CandidateRecord>>,
    pub rejected_counts: BTreeMap<String, usize>,
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn runtime_dir(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join(UIBENI_RUNTIME_DIR)
}

pub fn queue_db_path(workspace_dir: &Path) -> PathBuf {
    runtime_dir(workspace_dir).join(QUEUE_DB_FILENAME)
}

impl AtelierStore {
    pub fn open(workspace_dir: &Path) -> Result<Self> {
        let rt = runtime_dir(workspace_dir);
        fs::create_dir_all(&rt)?;
        let store = Self::open_rw(
            workspace_dir,
            Connection::open(queue_db_path(workspace_dir))?,
        )?;
        for name in ["candidates", "sheets", "thumbs"] {
            fs::create_dir_all(rt.join(name))?;
        }
        Ok(store)
    }

    pub fn open_if_exists(workspace_dir: &Path) -> Result<Option<Self>> {
        let db_path = queue_db_path(workspace_dir);
        if !db_path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Self::open_rw(workspace_dir, conn).map(Some)
    }

    fn open_rw(workspace_dir: &Path, conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        let version = check_write_version(&conn)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        let mut store = Self {
            workspace_dir: workspace_dir.to_path_buf(),
            conn,
        };
        if version < SCHEMA_VERSION {
            let tx = store.write_tx()?;
            if check_write_version(&tx)? < SCHEMA_VERSION {
                init_and_migrate_schema(&tx)?;
            }
            tx.commit()?;
        }
        Ok(store)
    }

    pub fn open_read_only(workspace_dir: &Path) -> Result<Option<Self>> {
        let db_path = queue_db_path(workspace_dir);
        if !db_path.is_file() {
            return Ok(None);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&db_path, flags)?;
        configure_ro_connection(&conn)?;
        Ok(Some(Self {
            workspace_dir: workspace_dir.to_path_buf(),
            conn,
        }))
    }

    pub fn open_existing_lightweight(workspace_dir: &Path) -> Result<Option<Self>> {
        Self::open_if_exists(workspace_dir)
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace_dir
    }

    pub fn runtime_dir(&self) -> PathBuf {
        runtime_dir(&self.workspace_dir)
    }

    pub fn quick_check(&self) -> Result<()> {
        let result: String = self
            .conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if result != "ok" {
            return Err(UibeniError::Database(format!(
                "queue.db quick_check: {result}"
            )));
        }
        Ok(())
    }

    #[expect(clippy::disallowed_methods)]
    pub(super) fn write_tx(&mut self) -> Result<rusqlite::Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    pub fn studio_rev(&self) -> Result<i64> {
        let rev: i64 = self.conn.query_row(
            "SELECT COALESCE((SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key = 'studio_rev'), 0)",
            [],
            |row| row.get(0),
        )?;
        Ok(rev)
    }

    pub fn is_paused(&self) -> Result<bool> {
        let val: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'queue_paused'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(val.as_deref() == Some("1"))
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        let val = if paused { "1" } else { "0" };
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO schema_meta (key, value) VALUES ('queue_paused', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![val],
        )?;
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn studio_db_fingerprint(&self) -> Result<String> {
        Ok(self.studio_revision_and_fingerprint()?.1)
    }

    pub(crate) fn studio_revision_and_fingerprint(&self) -> Result<(i64, String)> {
        let now = now_epoch_ms();
        let (rev, paused, lease_sig): (i64, String, String) = self.conn.query_row(
            "SELECT
                COALESCE((SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key = 'studio_rev'), 0),
                COALESCE((SELECT value FROM schema_meta WHERE key = 'queue_paused'), '0'),
                COALESCE((SELECT worker_id || ':' || CASE WHEN expires_at > ?1 THEN '1' ELSE '0' END FROM worker_lease WHERE id = 1), 'none')",
            params![now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok((rev, format!("r:{rev}|p:{paused}|l:{lease_sig}")))
    }

    pub fn read_snapshot_bundle(&self) -> Result<StudioSnapshotBundle> {
        self.begin_read_snapshot()?.studio_bundle()
    }

    pub(crate) fn begin_read_snapshot(&self) -> Result<ReadSnapshot<'_>> {
        self.conn.execute_batch("BEGIN DEFERRED")?;
        Ok(ReadSnapshot(self))
    }
}

pub(crate) struct ReadSnapshot<'a>(&'a AtelierStore);

impl Drop for ReadSnapshot<'_> {
    fn drop(&mut self) {
        let _ = self.0.conn.execute_batch("ROLLBACK");
    }
}

impl ReadSnapshot<'_> {
    pub(crate) fn studio_bundle(&self) -> Result<StudioSnapshotBundle> {
        let store = self.0;
        Ok(StudioSnapshotBundle {
            studio_rev: store.studio_rev()?,
            selections: store.list_selections()?,
            active_and_uncertain: store.list_active_and_uncertain_jobs()?,
            recent_jobs: store.list_recent_jobs(30)?,
            queue_counts: store.queue_counts(None)?,
            paused: store.is_paused()?,
            lease: store.read_lease()?,
            all_candidates: store.list_all_candidates(false)?,
            rejected_counts: store.rejected_counts_by_slot()?,
        })
    }
}

fn configure_ro_connection(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA query_only = ON;",
    )?;
    Ok(())
}

fn read_user_version(conn: &Connection) -> Result<i32> {
    let ver: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(ver)
}

fn check_write_version(conn: &Connection) -> Result<i32> {
    let version = read_user_version(conn)?;
    if version > SCHEMA_VERSION {
        return Err(UibeniError::Database(format!(
            "queue.db schema {version} is newer than supported schema {SCHEMA_VERSION}; update Uibeni before writing"
        )));
    }
    Ok(version)
}

fn init_and_migrate_schema(conn: &rusqlite::Transaction<'_>) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
         );
         INSERT OR IGNORE INTO schema_meta (key, value) VALUES ('queue_paused', '0');
         INSERT OR IGNORE INTO schema_meta (key, value) VALUES ('studio_rev', '1');

         CREATE TABLE IF NOT EXISTS jobs (
            id TEXT PRIMARY KEY,
            batch_id TEXT NOT NULL,
            slot_id TEXT NOT NULL,
            profile_path TEXT NOT NULL,
            backend TEXT NOT NULL,
            sample_index INTEGER NOT NULL,
            seed INTEGER NOT NULL,
            status TEXT NOT NULL,
            depends_on_json TEXT NOT NULL DEFAULT '[]',
            estimated_anlas INTEGER NOT NULL DEFAULT 0,
            remote_job_id TEXT,
            candidate_id TEXT,
            error_code TEXT,
            error_message TEXT,
            diagnostic_json TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            batch_size INTEGER NOT NULL DEFAULT 1,
            stage TEXT NOT NULL DEFAULT 'final',
            parent_candidate_id TEXT,
            params_override_json TEXT,
            auto_stage INTEGER NOT NULL DEFAULT 0,
            input_hash TEXT
         );

         CREATE TABLE IF NOT EXISTS candidates (
            id TEXT PRIMARY KEY,
            slot_id TEXT NOT NULL,
            job_id TEXT,
            backend TEXT NOT NULL,
            profile_path TEXT NOT NULL,
            file_rel_path TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            seed INTEGER NOT NULL,
            rejected INTEGER NOT NULL DEFAULT 0,
            meta_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            dhash INTEGER,
            sharpness REAL,
            stage TEXT NOT NULL DEFAULT 'final',
            parent_candidate_id TEXT,
            generation_hop INTEGER NOT NULL DEFAULT 0,
            recipe_json TEXT
         );

         CREATE TABLE IF NOT EXISTS selections (
            slot_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            candidate_id TEXT REFERENCES candidates(id),
            crop_json TEXT,
            updated_by TEXT NOT NULL DEFAULT 'user',
            updated_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS worker_lease (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            worker_id TEXT NOT NULL,
            pid INTEGER NOT NULL,
            started_at INTEGER NOT NULL,
            heartbeat_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS upload_cache (
            cache_key TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            subfolder TEXT NOT NULL,
            updated_at INTEGER NOT NULL
         );",
    )?;

    ensure_table_columns(
        conn,
        "jobs",
        &[
            ("batch_size", "INTEGER NOT NULL DEFAULT 1"),
            ("stage", "TEXT NOT NULL DEFAULT 'final'"),
            ("parent_candidate_id", "TEXT"),
            ("params_override_json", "TEXT"),
            ("auto_stage", "INTEGER NOT NULL DEFAULT 0"),
            ("input_hash", "TEXT"),
        ],
    )?;
    ensure_table_columns(
        conn,
        "candidates",
        &[
            ("dhash", "INTEGER"),
            ("sharpness", "REAL"),
            ("stage", "TEXT NOT NULL DEFAULT 'final'"),
            ("parent_candidate_id", "TEXT"),
            ("generation_hop", "INTEGER NOT NULL DEFAULT 0"),
            ("recipe_json", "TEXT"),
        ],
    )?;
    migrate_export_ledger(conn)?;

    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_jobs_status_created ON jobs (status, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_status_backend_created ON jobs (status, backend, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_batch ON jobs (batch_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_slot ON jobs (slot_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_updated ON jobs (updated_at DESC);
         CREATE INDEX IF NOT EXISTS idx_candidates_slot ON candidates (slot_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_candidates_slot_rejected ON candidates (slot_id, rejected, created_at);
         CREATE INDEX IF NOT EXISTS idx_candidates_sha256 ON candidates (sha256);
         CREATE INDEX IF NOT EXISTS idx_candidates_job ON candidates (job_id);",
    )?;
    conn.execute(
        "INSERT INTO schema_meta (key, value) VALUES ('schema_version', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SCHEMA_VERSION.to_string()],
    )?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

fn migrate_export_ledger(conn: &rusqlite::Transaction<'_>) -> Result<()> {
    let unscoped = conn.table_exists(None, "export_ledger")?
        && !conn.column_exists(None, "export_ledger", "target_bot_dir")?;
    if unscoped {
        conn.execute_batch("ALTER TABLE export_ledger RENAME TO export_ledger_unscoped;")?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS export_ledger (
            target_bot_dir TEXT NOT NULL,
            output_rel_path TEXT NOT NULL,
            slot_id TEXT NOT NULL,
            candidate_id TEXT NOT NULL,
            input_hash TEXT NOT NULL,
            output_sha256 TEXT,
            format TEXT NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            bytes INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (target_bot_dir, output_rel_path)
         );",
    )?;
    ensure_table_columns(conn, "export_ledger", &[("output_sha256", "TEXT")])?;
    if unscoped {
        // v4 never recorded the target. Its history must not authorize overwrites or pruning.
        conn.execute_batch(
            "INSERT INTO export_ledger (
                target_bot_dir, output_rel_path, slot_id, candidate_id, input_hash,
                format, width, height, bytes, updated_at
             ) SELECT '', output_rel_path, slot_id, candidate_id, input_hash,
                format, width, height, bytes, updated_at FROM export_ledger_unscoped;
             DROP TABLE export_ledger_unscoped;",
        )?;
    }
    Ok(())
}

fn ensure_table_columns(conn: &Connection, table: &str, columns: &[(&str, &str)]) -> Result<()> {
    let mut existing = BTreeSet::new();
    {
        let pragma_sql = format!("PRAGMA table_info({table})");
        let mut stmt = conn.prepare(&pragma_sql)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for row in rows {
            existing.insert(row?);
        }
    }
    for (col_name, col_def) in columns {
        if !existing.contains(*col_name) {
            let alter = format!("ALTER TABLE {table} ADD COLUMN {col_name} {col_def}");
            conn.execute(&alter, [])?;
        }
    }
    Ok(())
}

pub(super) fn bump_studio_rev_in_tx(tx: &rusqlite::Transaction<'_>) -> Result<i64> {
    let current: i64 = tx.query_row(
        "SELECT COALESCE((SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key = 'studio_rev'), 0)",
        [],
        |row| row.get(0),
    )?;
    let next = current.saturating_add(1);
    tx.execute(
        "INSERT INTO schema_meta (key, value) VALUES ('studio_rev', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![next.to_string()],
    )?;
    Ok(next)
}

pub(super) fn insert_candidate_in_tx(
    tx: &rusqlite::Transaction<'_>,
    candidate: &CandidateRecord,
) -> Result<()> {
    let meta_json = serde_json::to_string(&candidate.meta)?;
    let recipe_json = candidate
        .recipe
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let stage = if candidate.stage.trim().is_empty() {
        "final"
    } else {
        candidate.stage.as_str()
    };
    tx.execute(
        "INSERT INTO candidates (
            id, slot_id, job_id, backend, profile_path, file_rel_path,
            sha256, width, height, seed, rejected, meta_json, created_at,
            dhash, sharpness, stage, parent_candidate_id, generation_hop, recipe_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            candidate.id,
            candidate.slot_id,
            candidate.job_id,
            candidate.backend,
            candidate.profile_path,
            candidate.file_rel_path,
            candidate.sha256,
            candidate.width as i64,
            candidate.height as i64,
            candidate.seed as i64,
            if candidate.rejected { 1 } else { 0 },
            meta_json,
            candidate.created_at,
            candidate.dhash.map(|v| v as i64),
            candidate.sharpness.map(f64::from),
            stage,
            candidate.parent_candidate_id,
            candidate.generation_hop as i64,
            recipe_json,
        ],
    )?;
    Ok(())
}

pub(super) fn get_selection_in_tx(
    tx: &rusqlite::Transaction<'_>,
    slot_id: &str,
) -> Result<SelectionRecord> {
    let row = tx
        .query_row(
            "SELECT slot_id, state, candidate_id, crop_json, updated_at
             FROM selections WHERE slot_id = ?1",
            params![slot_id],
            row_to_selection,
        )
        .optional()?;
    Ok(row.unwrap_or_else(|| SelectionRecord::empty(slot_id)))
}

pub(super) fn get_candidate_in_tx(
    tx: &rusqlite::Transaction<'_>,
    candidate_id: &str,
) -> Result<Option<CandidateRecord>> {
    let sql = format!("SELECT {CANDIDATE_SELECT_COLS} FROM candidates WHERE id = ?1");
    let rec = tx
        .query_row(&sql, params![candidate_id], row_to_candidate)
        .optional()?;
    Ok(rec)
}

pub(super) fn list_active_candidates_in_tx(
    tx: &rusqlite::Transaction<'_>,
    slot_id: &str,
) -> Result<Vec<CandidateRecord>> {
    let sql = format!(
        "SELECT {CANDIDATE_SELECT_COLS}
         FROM candidates
         WHERE slot_id = ?1 AND rejected = 0
         ORDER BY created_at ASC, id ASC"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(params![slot_id], row_to_candidate)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn resolve_badge_from_active(active: &[CandidateRecord], raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if let Some(num_str) = trimmed.strip_prefix('#') {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx >= 1 {
                if let Some(found) = active.get(idx - 1) {
                    return Ok(found.id.clone());
                }
            }
            return Err(UibeniError::NotFound(format!(
                "candidate badge '{trimmed}' out of range (active candidates: {})",
                active.len()
            )));
        }
    }
    Ok(trimmed.to_string())
}

pub(super) fn load_selected_slot_set(tx: &rusqlite::Transaction<'_>) -> Result<BTreeSet<String>> {
    let mut stmt = tx.prepare(
        "SELECT slot_id FROM selections WHERE state IN ('staged', 'locked') AND candidate_id IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut set = BTreeSet::new();
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

pub(super) fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    let status_col = row.as_ref().column_index("status")?;
    let status_raw: String = row.get(status_col)?;
    let status = JobStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            status_col,
            rusqlite::types::Type::Text,
            Box::new(err),
        )
    })?;
    let deps_raw: String = row.get("depends_on_json")?;
    let depends_on = serde_json::from_str(&deps_raw).unwrap_or_default();
    let diag_raw: Option<String> = row.get("diagnostic_json")?;
    let diagnostic = diag_raw.and_then(|s| serde_json::from_str(&s).ok());
    let override_raw: Option<String> = row.get("params_override_json")?;
    let params_override = override_raw.and_then(|s| serde_json::from_str(&s).ok());
    let input_hash = match row.get("input_hash") {
        Err(rusqlite::Error::InvalidColumnName(_)) => None,
        result => result?,
    };

    Ok(JobRecord {
        id: row.get("id")?,
        batch_id: row.get("batch_id")?,
        slot_id: row.get("slot_id")?,
        profile_path: row.get("profile_path")?,
        backend: row.get("backend")?,
        sample_index: row.get("sample_index")?,
        seed: row.get::<_, i64>("seed")? as u64,
        status,
        depends_on,
        estimated_anlas: row.get("estimated_anlas")?,
        input_hash,
        remote_job_id: row.get("remote_job_id")?,
        candidate_id: row.get("candidate_id")?,
        error_code: row.get("error_code")?,
        error_message: row.get("error_message")?,
        diagnostic,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        batch_size: row.get::<_, u32>("batch_size")?.max(1),
        stage: row.get("stage")?,
        parent_candidate_id: row.get("parent_candidate_id")?,
        params_override,
        auto_stage: row.get::<_, i64>("auto_stage")? >= 1,
        auto_lock: row.get::<_, i64>("auto_stage")? >= 2,
    })
}

pub(super) fn row_to_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<CandidateRecord> {
    let meta_raw: String = row.get(11)?;
    let meta: Value = serde_json::from_str(&meta_raw).unwrap_or(Value::Null);
    let dhash_raw: Option<i64> = row.get(13)?;
    let sharpness_raw: Option<f64> = row.get(14)?;
    let stage_col: String = row
        .get::<_, String>(15)
        .unwrap_or_else(|_| "final".to_string());
    let parent_col: Option<String> = row.get(16)?;
    let hop_col: i64 = row.get::<_, i64>(17).unwrap_or(0);
    let recipe_raw: Option<String> = row.get(18)?;
    let recipe = recipe_raw.and_then(|s| serde_json::from_str(&s).ok());

    let stage = if stage_col == "final" {
        meta.get("stage")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or(stage_col)
    } else {
        stage_col
    };
    let parent_candidate_id = parent_col.or_else(|| {
        meta.get("parent_candidate_id")
            .and_then(Value::as_str)
            .map(String::from)
    });
    let generation_hop = if hop_col > 0 {
        hop_col as u32
    } else {
        meta.get("generation_hop")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
    };

    Ok(CandidateRecord {
        id: row.get(0)?,
        slot_id: row.get(1)?,
        job_id: row.get(2)?,
        backend: row.get(3)?,
        profile_path: row.get(4)?,
        file_rel_path: row.get(5)?,
        sha256: row.get(6)?,
        width: row.get::<_, i64>(7)? as u32,
        height: row.get::<_, i64>(8)? as u32,
        seed: row.get::<_, i64>(9)? as u64,
        rejected: row.get::<_, i64>(10)? != 0,
        meta,
        created_at: row.get(12)?,
        dhash: dhash_raw.map(|v| v as u64),
        sharpness: sharpness_raw.map(|v| v as f32),
        stage,
        parent_candidate_id,
        generation_hop,
        recipe,
    })
}

pub(super) fn row_to_selection(row: &rusqlite::Row<'_>) -> rusqlite::Result<SelectionRecord> {
    let slot_id: String = row.get(0)?;
    let state_raw: String = row.get(1)?;
    let candidate_id: Option<String> = row.get(2)?;
    let crop_raw: Option<String> = row.get(3)?;
    let state = match (state_raw.as_str(), candidate_id) {
        ("staged", Some(cid)) => SelectionState::Staged { candidate_id: cid },
        ("locked", Some(cid)) => SelectionState::Locked { candidate_id: cid },
        _ => SelectionState::Empty,
    };
    let crop = crop_raw.and_then(|s| serde_json::from_str(&s).ok());
    Ok(SelectionRecord {
        slot_id,
        state,
        crop,
        updated_at: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn sample_candidate(id: &str, slot_id: &str) -> CandidateRecord {
        CandidateRecord {
            id: id.to_string(),
            slot_id: slot_id.to_string(),
            job_id: None,
            backend: "novelai".to_string(),
            profile_path: "profiles/nai-v45-ref.yaml".to_string(),
            file_rel_path: format!("candidates/{slot_id}/{id}.png"),
            sha256: "abc123".to_string(),
            width: 832,
            height: 1216,
            seed: 42,
            rejected: false,
            meta: json!({}),
            created_at: now_epoch_ms(),
            dhash: Some(0x1234_5678_9abc_def0),
            sharpness: Some(42.5),
            stage: "final".to_string(),
            parent_candidate_id: None,
            generation_hop: 0,
            recipe: Some(json!({ "model": "nai-diffusion-4-5-full" })),
        }
    }

    fn sample_job(id: &str, slot_id: &str, backend: &str, deps: Vec<&str>) -> NewJobInput {
        NewJobInput {
            id: id.to_string(),
            batch_id: "batch-1".to_string(),
            slot_id: slot_id.to_string(),
            profile_path: "profiles/nai-v45-ref.yaml".to_string(),
            backend: backend.to_string(),
            sample_index: 1,
            seed: 100,
            depends_on: deps.into_iter().map(String::from).collect(),
            estimated_anlas: 0,
            input_hash: None,
            batch_size: 1,
            stage: "final".to_string(),
            parent_candidate_id: None,
            params_override: None,
            auto_stage: false,
            auto_lock: false,
        }
    }

    fn legacy_workspace(dir: &Path, version: i32) {
        crate::init_workspace_with_options(
            dir,
            "legacy",
            Some("bot"),
            crate::InitPreset::default(),
        )
        .unwrap();
        let mut store = AtelierStore::open(dir).unwrap();
        let mut job = sample_job("old", "Hero", "novelai", vec![]);
        job.auto_stage = true;
        store.enqueue_batch(&[job]).unwrap();
        store
            .insert_candidate_standalone(&sample_candidate("c", "Hero"))
            .unwrap();
        store.lock_pick("Hero", "c").unwrap();
        store
            .conn
            .execute_batch("ALTER TABLE jobs DROP COLUMN input_hash;")
            .unwrap();
        if version == 4 {
            store.conn.execute_batch(
                "DROP TABLE export_ledger;
                 CREATE TABLE export_ledger (
                     output_rel_path TEXT PRIMARY KEY,
                     slot_id TEXT NOT NULL, candidate_id TEXT NOT NULL, input_hash TEXT NOT NULL,
                     format TEXT NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL,
                     bytes INTEGER NOT NULL, updated_at INTEGER NOT NULL
                 );
                 INSERT INTO export_ledger VALUES ('assets/hero.webp', 'Hero', 'c', 'source', 'webp', 10, 20, 30, 40);"
            ).unwrap();
        } else {
            store.conn.execute_batch(
                "ALTER TABLE export_ledger DROP COLUMN output_sha256;
                 INSERT INTO export_ledger VALUES ('bot', 'assets/hero.webp', 'Hero', 'c', 'source', 'webp', 10, 20, 30, 40);"
            ).unwrap();
        }
        store
            .conn
            .execute(
                "UPDATE schema_meta SET value = ?1 WHERE key = 'schema_version'",
                [version.to_string()],
            )
            .unwrap();
        store
            .conn
            .pragma_update(None, "user_version", version)
            .unwrap();
    }

    #[test]
    fn legacy_reads_never_migrate_and_writes_preserve_ledger_ownership() {
        for version in [4, 5] {
            let temp = tempdir().unwrap();
            let dir = temp.path();
            legacy_workspace(dir, version);
            let before = fs::read(queue_db_path(dir)).unwrap();
            crate::service::review_summary(&crate::service::ReviewRequest {
                workspace_dir: dir.to_string_lossy().into_owned(),
                action: crate::service::ReviewAction::Summary,
                ..Default::default()
            })
            .unwrap();
            crate::export::export_workspace(
                dir,
                &crate::export::ExportOptions {
                    dry_run: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let ro = AtelierStore::open_read_only(dir).unwrap().unwrap();
            assert_eq!(read_user_version(&ro.conn).unwrap(), version);
            ro.quick_check().unwrap();
            assert_eq!(
                ro.unscoped_export_count().unwrap(),
                usize::from(version == 4)
            );
            let snapshot = ro.read_snapshot_bundle().unwrap();
            assert_eq!(snapshot.recent_jobs[0].input_hash, None);
            assert!(snapshot.recent_jobs[0].auto_stage);
            let before_ledger = ro.load_export_ledger("bot").unwrap();
            if version == 4 {
                assert!(before_ledger.is_empty());
            } else {
                assert_eq!(before_ledger["assets/hero.webp"].output_sha256, None);
            }
            drop(ro);
            assert_eq!(fs::read(queue_db_path(dir)).unwrap(), before);

            let mut upgraded = AtelierStore::open_if_exists(dir).unwrap().unwrap();
            assert_eq!(read_user_version(&upgraded.conn).unwrap(), SCHEMA_VERSION);
            upgraded.quick_check().unwrap();
            assert_eq!(
                upgraded.unscoped_export_count().unwrap(),
                usize::from(version == 4)
            );
            assert_eq!(upgraded.load_export_ledger("bot").unwrap(), before_ledger);
            assert!(upgraded.load_export_ledger("other-bot").unwrap().is_empty());
            assert_eq!(
                upgraded.get_selection("Hero").unwrap().state.candidate_id(),
                Some("c")
            );
            assert_eq!(upgraded.get_job("old").unwrap().unwrap().input_hash, None);
            let owner = if version == 4 { "" } else { "bot" };
            let preserved: i64 = upgraded.conn.query_row(
                "SELECT count(*) FROM export_ledger WHERE target_bot_dir = ?1 AND output_rel_path = 'assets/hero.webp'
                 AND slot_id = 'Hero' AND candidate_id = 'c' AND input_hash = 'source' AND format = 'webp'
                 AND width = 10 AND height = 20 AND bytes = 30 AND updated_at = 40 AND output_sha256 IS NULL",
                [owner], |row| row.get(0)
            ).unwrap();
            assert_eq!(preserved, 1);
            let mut new_job = sample_job("new", "Other", "novelai", vec![]);
            new_job.input_hash = Some("new-input".into());
            upgraded.enqueue_batch(&[new_job]).unwrap();
            drop(upgraded);
            let reopened = AtelierStore::open(dir).unwrap();
            assert_eq!(
                reopened
                    .get_job("new")
                    .unwrap()
                    .unwrap()
                    .input_hash
                    .as_deref(),
                Some("new-input")
            );
        }
    }

    #[test]
    fn queue_diagnostics_do_not_initialize_an_empty_database() {
        let temp = tempdir().unwrap();
        fs::create_dir_all(runtime_dir(temp.path())).unwrap();
        let path = queue_db_path(temp.path());
        fs::write(&path, []).unwrap();
        let store = AtelierStore::open_read_only(temp.path()).unwrap().unwrap();
        store.quick_check().unwrap();
        assert_eq!(store.unscoped_export_count().unwrap(), 0);
        drop(store);
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
    }

    #[test]
    fn failed_legacy_upgrade_rolls_back_and_future_schemas_are_never_written() {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        legacy_workspace(dir, 4);
        let db_path = queue_db_path(dir);
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("ALTER TABLE export_ledger RENAME COLUMN format TO unknown_format;")
            .unwrap();
        assert!(AtelierStore::open(dir).is_err());
        assert_eq!(read_user_version(&conn).unwrap(), 4);
        let preserved: String = conn
            .query_row("SELECT unknown_format FROM export_ledger", [], |r| r.get(0))
            .unwrap();
        assert_eq!(preserved, "webp");
        assert!(conn.prepare("SELECT input_hash FROM jobs").is_err());
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(conn);
        let before = fs::read(&db_path).unwrap();
        assert!(AtelierStore::open(dir).is_err());
        assert!(AtelierStore::open_if_exists(dir).is_err());
        assert_eq!(fs::read(&db_path).unwrap(), before);
    }

    #[test]
    fn ledger_hashes_and_obsolete_paths_commit_together_per_target() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();
        let mut entry = ExportLedgerEntry {
            target_bot_dir: "bot".into(),
            output_rel_path: "assets/hero.webp".into(),
            slot_id: "Hero".into(),
            candidate_id: "c".into(),
            input_hash: "input".into(),
            output_sha256: Some("hash-1".into()),
            format: "webp".into(),
            width: 10,
            height: 20,
            bytes: 30,
            updated_at: 40,
        };
        let rev = store.studio_rev().unwrap();
        store
            .apply_export_ledger_batch(std::slice::from_ref(&entry), &[])
            .unwrap();
        assert_eq!(store.studio_rev().unwrap(), rev + 1);
        assert_eq!(
            store.load_export_ledger("bot").unwrap()[&entry.output_rel_path],
            entry
        );
        let obsolete = [("bot".to_string(), entry.output_rel_path.clone())];
        entry.output_rel_path = "assets/Hero.webp".into();
        entry.output_sha256 = Some("hash-2".into());
        store
            .apply_export_ledger_batch(std::slice::from_ref(&entry), &obsolete)
            .unwrap();
        assert_eq!(store.studio_rev().unwrap(), rev + 2);
        let ledger = store.load_export_ledger("bot").unwrap();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[&entry.output_rel_path], entry);
    }

    #[test]
    fn waiting_anchor_promotes_on_stage_and_locked_blocks_agent() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let jobs = store
            .enqueue_batch(&[
                sample_job("job-anchor", "Char_default", "novelai", vec![]),
                sample_job("job-derived", "Char_smile", "novelai", vec!["Char_default"]),
            ])
            .unwrap();
        assert_eq!(jobs[0].status, JobStatus::Queued);
        assert_eq!(jobs[1].status, JobStatus::WaitingAnchor);

        let cand1 = sample_candidate("cand-1", "Char_default");
        let cand2 = sample_candidate("cand-2", "Char_default");
        crate::write_atomic(&store.runtime_dir().join(&cand1.file_rel_path), b"png1").unwrap();
        crate::write_atomic(&store.runtime_dir().join(&cand2.file_rel_path), b"png2").unwrap();
        store.mark_job_submitting("job-anchor", None).unwrap();
        store
            .complete_job_with_candidate("job-anchor", &cand1)
            .unwrap();
        store.insert_candidate_standalone(&cand2).unwrap();

        assert!(store.claim_next_queued_job(None, None).unwrap().is_none());

        let (staged, promoted) = store.stage_pick("Char_default", "cand-1").unwrap();
        assert_eq!(promoted, 1);
        assert_eq!(staged.state.candidate_id(), Some("cand-1"));

        let next = store.claim_next_queued_job(None, None).unwrap().unwrap();
        assert_eq!(next.id, "job-derived");

        store.lock_pick("Char_default", "cand-1").unwrap();
        let winner_rej_err = store
            .reject_candidates("Char_default", &["cand-1".into()])
            .unwrap_err();
        assert!(matches!(winner_rej_err, UibeniError::SlotLocked(ref s) if s == "Char_default"));

        let non_winner_rej = store
            .reject_candidates("Char_default", &["cand-2".into()])
            .unwrap();
        assert_eq!(non_winner_rej, 1);
        store
            .unreject_candidates("Char_default", &["cand-2".into()])
            .unwrap();

        let (restaged, _) = store.stage_pick("Char_default", "cand-2").unwrap();
        assert_eq!(restaged.state.candidate_id(), Some("cand-2"));
        store.clear_staged_for_reroll("Char_default").unwrap();
    }

    #[test]
    fn clearing_or_rejecting_staged_anchor_demotes_dependent_jobs_back_to_waiting_anchor() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        store
            .enqueue_batch(&[
                sample_job("j-anchor", "Anchor", "novelai", vec![]),
                sample_job("j-child", "Child", "novelai", vec!["Anchor"]),
            ])
            .unwrap();
        let c1 = sample_candidate("c-a1", "Anchor");
        let c2 = sample_candidate("c-a2", "Anchor");
        store.mark_job_submitting("j-anchor", None).unwrap();
        store.complete_job_with_candidate("j-anchor", &c1).unwrap();
        store.insert_candidate_standalone(&c2).unwrap();

        let (_, promoted) = store.stage_pick("Anchor", "c-a1").unwrap();
        assert_eq!(promoted, 1);
        assert_eq!(
            store.get_job("j-child").unwrap().unwrap().status,
            JobStatus::Queued
        );

        store.reject_candidates("Anchor", &["c-a1".into()]).unwrap();
        assert_eq!(
            store.get_selection("Anchor").unwrap().state,
            SelectionState::Empty
        );
        assert_eq!(
            store.get_job("j-child").unwrap().unwrap().status,
            JobStatus::WaitingAnchor
        );
        assert!(store.claim_next_queued_job(None, None).unwrap().is_none());

        let (_, re_promoted) = store.stage_pick("Anchor", "c-a2").unwrap();
        assert_eq!(re_promoted, 1);
        assert_eq!(
            store.get_job("j-child").unwrap().unwrap().status,
            JobStatus::Queued
        );

        store.clear_staged_for_reroll("Anchor").unwrap();
        assert_eq!(
            store.get_job("j-child").unwrap().unwrap().status,
            JobStatus::WaitingAnchor
        );
    }

    #[test]
    fn auto_stage_stages_single_completed_candidate_preserving_crop_and_respecting_lock() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let draft = sample_candidate("c-draft", "Hero");
        store.insert_candidate_standalone(&draft).unwrap();
        store.stage_pick("Hero", "c-draft").unwrap();
        let crop = CropRect {
            x: 0.1,
            y: 0.05,
            w: 0.8,
            h: 0.85,
        };
        store.set_slot_crop("Hero", Some(crop.clone())).unwrap();

        let mut refine_job = sample_job("j-ref", "Hero", "comfyui", vec![]);
        refine_job.stage = "refine".into();
        refine_job.parent_candidate_id = Some("c-draft".into());
        refine_job.auto_stage = true;
        store.enqueue_batch(&[refine_job]).unwrap();
        store.mark_job_submitting("j-ref", None).unwrap();

        let mut refined = sample_candidate("c-ref", "Hero");
        refined.stage = "refine".into();
        refined.parent_candidate_id = Some("c-draft".into());
        store
            .complete_job_with_candidate("j-ref", &refined)
            .unwrap();

        let sel = store.get_selection("Hero").unwrap();
        assert_eq!(
            sel.state,
            SelectionState::Staged {
                candidate_id: "c-ref".into()
            }
        );
        assert_eq!(sel.crop, Some(crop));

        let mut job2 = sample_job("j-after-lock", "Hero", "comfyui", vec![]);
        job2.auto_stage = true;
        store.enqueue_batch(&[job2]).unwrap();
        store.mark_job_submitting("j-after-lock", None).unwrap();
        store.lock_pick("Hero", "c-ref").unwrap();
        let c3 = sample_candidate("c-after", "Hero");
        store
            .complete_job_with_candidate("j-after-lock", &c3)
            .unwrap();
        assert_eq!(
            store.get_selection("Hero").unwrap().state,
            SelectionState::Locked {
                candidate_id: "c-ref".into()
            }
        );
    }

    #[test]
    fn expired_lease_fences_orphaned_submitting_and_running_jobs_to_uncertain() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let (acquired, fenced) = store.acquire_lease("worker-a", 1001, 15_000).unwrap();
        assert!(acquired);
        assert_eq!(fenced, 0);

        let (second_acq, _) = store.acquire_lease("worker-b", 1002, 15_000).unwrap();
        assert!(!second_acq);

        store
            .enqueue_batch(&[
                sample_job("job-sub", "S1", "novelai", vec![]),
                sample_job("job-run", "S2", "comfyui", vec![]),
            ])
            .unwrap();
        store.mark_job_submitting("job-sub", None).unwrap();
        store.mark_job_submitting("job-run", None).unwrap();
        store
            .mark_job_running("job-run", Some("prompt-xyz"), None)
            .unwrap();

        store.force_expire_lease_for_test().unwrap();
        let (reacquired, fenced_count) = store.acquire_lease("worker-b", 1002, 15_000).unwrap();
        assert!(reacquired);
        assert_eq!(fenced_count, 2);

        let j1 = store.get_job("job-sub").unwrap().unwrap();
        let j2 = store.get_job("job-run").unwrap().unwrap();
        assert_eq!(j1.status, JobStatus::Uncertain);
        assert_eq!(j2.status, JobStatus::Uncertain);
        assert_eq!(j2.remote_job_id.as_deref(), Some("prompt-xyz"));
        assert!(store.claim_next_queued_job(None, None).unwrap().is_none());
    }

    #[test]
    fn decide_resolves_badges_before_rejects_and_rolls_back_atomically() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        for cid in ["c1", "c2", "c3"] {
            store
                .insert_candidate_standalone(&sample_candidate(cid, "S1"))
                .unwrap();
        }
        store
            .insert_candidate_standalone(&sample_candidate("c_lock", "S_locked"))
            .unwrap();
        store.lock_pick("S_locked", "c_lock").unwrap();

        let atomic_err = store
            .apply_review_decision(&ReviewDecisionTxInput {
                rejects: BTreeMap::from([
                    ("S1".into(), vec!["#1".into()]),
                    ("S_locked".into(), vec!["#1".into()]),
                ]),
                picks: BTreeMap::from([("S1".into(), "#2".into())]),
                ..Default::default()
            })
            .unwrap_err();
        assert!(matches!(atomic_err, UibeniError::SlotLocked(ref s) if s == "S_locked"));
        assert_eq!(store.list_candidates("S1", false).unwrap().len(), 3);
        assert_eq!(
            store.get_selection("S1").unwrap().state,
            SelectionState::Empty
        );

        let out = store
            .apply_review_decision(&ReviewDecisionTxInput {
                rejects: BTreeMap::from([("S1".into(), vec!["#1".into(), "#3".into()])]),
                picks: BTreeMap::from([("S1".into(), "#2".into())]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(out.rejected_count, 2);
        assert_eq!(out.staged_count, 1);
        assert_eq!(
            store.get_selection("S1").unwrap().state,
            SelectionState::Staged {
                candidate_id: "c2".into()
            }
        );
        let remaining = store.list_candidates("S1", false).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "c2");
    }

    #[test]
    fn release_lease_if_idle_prevents_dead_queue_and_fingerprint_ignores_heartbeat() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let (acq, _) = store.acquire_lease("w1", 42, 15_000).unwrap();
        assert!(acq);
        let fp1 = store.studio_db_fingerprint().unwrap();
        assert!(store.refresh_lease("w1", 15_000).unwrap());
        let fp2 = store.studio_db_fingerprint().unwrap();
        assert_eq!(fp1, fp2);

        store
            .enqueue_batch(&[sample_job("j1", "S1", "comfyui", vec![])])
            .unwrap();
        let fp3 = store.studio_db_fingerprint().unwrap();
        assert_ne!(fp2, fp3);

        assert!(!store.release_lease_if_idle("w1").unwrap());
        assert!(store.has_active_lease().unwrap());

        store.mark_job_submitting("j1", None).unwrap();
        store.mark_job_cancelled("j1").unwrap();
        assert!(store
            .complete_job_with_candidate("j1", &sample_candidate("c_late", "S1"))
            .is_err());
        assert!(store.get_candidate("c_late").unwrap().is_none());

        assert!(store.release_lease_if_idle("w1").unwrap());
        assert!(!store.has_active_lease().unwrap());
    }

    #[test]
    fn read_only_open_performs_zero_writes_and_unreject_and_unknown_backend_work() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();
        let cand = sample_candidate("c1", "S1");
        let cand_file = store.runtime_dir().join(&cand.file_rel_path);
        fs::create_dir_all(cand_file.parent().unwrap()).unwrap();
        fs::write(&cand_file, b"png").unwrap();
        store.insert_candidate_standalone(&cand).unwrap();
        store
            .enqueue_batch(&[sample_job("j_bad", "S1", "unknown_backend", vec![])])
            .unwrap();
        let rev_before = store.studio_rev().unwrap();
        drop(store);

        let ro = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
        assert_eq!(ro.studio_rev().unwrap(), rev_before);
        let fetched = ro.get_candidate("c1").unwrap().unwrap();
        assert_eq!(fetched.dhash, Some(0x1234_5678_9abc_def0));
        assert_eq!(fetched.sharpness, Some(42.5));
        assert!(fetched.recipe.is_some());
        let bundle = ro.read_snapshot_bundle().unwrap();
        assert_eq!(bundle.studio_rev, rev_before);
        drop(ro);

        let mut rw = AtelierStore::open(dir.path()).unwrap();
        assert_eq!(rw.studio_rev().unwrap(), rev_before);

        assert_eq!(rw.reject_candidates("S1", &["c1".into()]).unwrap(), 1);
        assert!(rw.list_candidates("S1", false).unwrap().is_empty());
        assert_eq!(rw.list_rejected_candidates("S1").unwrap().len(), 1);

        assert_eq!(rw.unreject_candidates("S1", &["c1".into()]).unwrap(), 1);
        assert_eq!(rw.list_candidates("S1", false).unwrap().len(), 1);

        assert_eq!(rw.reject_candidates("S1", &["c1".into()]).unwrap(), 1);
        fs::remove_file(&cand_file).unwrap();
        assert!(matches!(
            rw.unreject_candidates("S1", &["c1".into()]),
            Err(UibeniError::NotFound(_))
        ));

        rw.enqueue_batch(&[
            sample_job("j_guard", "S1", "comfyui", vec![]),
            sample_job("j_fenced", "S1", "novelai", vec![]),
        ])
        .unwrap();
        rw.mark_job_submitting("j_guard", None).unwrap();
        assert!(rw.mark_job_cancelled("j_guard").unwrap());
        rw.fail_job("j_guard", "ERR", "late fail", None).unwrap();
        assert!(!rw
            .fail_active_job("j_guard", "ERR", "late fail", None)
            .unwrap());
        rw.mark_job_uncertain("j_guard", "UNC", "late unc", None)
            .unwrap();
        assert_eq!(
            rw.get_job("j_guard").unwrap().unwrap().status,
            JobStatus::Cancelled
        );

        rw.mark_job_submitting("j_fenced", None).unwrap();
        rw.mark_job_uncertain("j_fenced", "WORKER_LEASE_EXPIRED", "fenced", None)
            .unwrap();
        assert!(!rw
            .fail_active_job("j_fenced", "NOVELAI_BUSY", "late backend err", None)
            .unwrap());
        assert_eq!(
            rw.get_job("j_fenced").unwrap().unwrap().status,
            JobStatus::Uncertain
        );

        let (acq, _) = rw.acquire_lease("w_clean", 99, 15_000).unwrap();
        assert!(acq);
        assert!(rw.release_lease_if_idle("w_clean").unwrap());
        assert_eq!(
            rw.get_job("j_bad").unwrap().unwrap().status,
            JobStatus::Failed
        );
    }

    #[test]
    fn ledger_and_candidates_share_one_wal_snapshot_while_another_client_writes() {
        let dir = tempdir().unwrap();
        let mut writer = AtelierStore::open(dir.path()).unwrap();
        let reader = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
        {
            let read = reader.begin_read_snapshot().unwrap();
            assert!(reader.load_export_ledger("bot").unwrap().is_empty());
            writer
                .insert_candidate_standalone(&sample_candidate("new", "Hero"))
                .unwrap();
            writer.stage_pick("Hero", "new").unwrap();
            let before = read.studio_bundle().unwrap();
            assert!(before.all_candidates.is_empty());
            assert!(before.selections.is_empty());
        }
        let after = reader.read_snapshot_bundle().unwrap();
        assert_eq!(after.all_candidates["Hero"][0].id, "new");
        assert_eq!(after.selections["Hero"].state.candidate_id(), Some("new"));
    }

    #[test]
    fn concurrent_wal_readers_and_immediate_writers_never_busy_fail() {
        use std::sync::Arc;
        use std::thread;

        let dir = tempdir().unwrap();
        let mut init = AtelierStore::open(dir.path()).unwrap();
        for i in 0..8 {
            init.insert_candidate_standalone(&sample_candidate(&format!("c{i}"), &format!("S{i}")))
                .unwrap();
        }
        drop(init);

        let ws = Arc::new(dir.path().to_path_buf());
        let mut handles = Vec::new();

        for t in 0..4 {
            let ws_c = Arc::clone(&ws);
            handles.push(thread::spawn(move || {
                let mut st = AtelierStore::open(&ws_c).unwrap();
                for iter in 0..20 {
                    let slot = format!("S{}", (t + iter) % 8);
                    let cid = format!("c{}", (t + iter) % 8);
                    let _ = st.stage_pick(&slot, &cid).unwrap();
                    let _ = st
                        .set_slot_crop(
                            &slot,
                            Some(CropRect {
                                x: 0.05,
                                y: 0.05,
                                w: 0.9,
                                h: 0.9,
                            }),
                        )
                        .unwrap();
                }
            }));
        }
        for _ in 0..4 {
            let ws_c = Arc::clone(&ws);
            handles.push(thread::spawn(move || {
                let st = AtelierStore::open_read_only(&ws_c).unwrap().unwrap();
                for _ in 0..40 {
                    let _ = st.studio_db_fingerprint().unwrap();
                    let _ = st.list_all_candidates(false).unwrap();
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn worker_lease_fencing_blocks_stale_worker_claims_and_state_transitions() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let (acq_a, _) = store.acquire_lease("worker-a", 101, 15_000).unwrap();
        assert!(acq_a);
        store
            .enqueue_batch(&[sample_job("j-fence-1", "S1", "novelai", vec![])])
            .unwrap();

        store.force_expire_lease_for_test().unwrap();
        let (acq_b, _) = store.acquire_lease("worker-b", 202, 15_000).unwrap();
        assert!(acq_b);

        let claim_err = store
            .claim_next_queued_job(Some("novelai"), Some("worker-a"))
            .unwrap_err();
        assert!(
            matches!(claim_err, UibeniError::Backend { ref code, .. } if code == "WORKER_LEASE_LOST"),
            "err={claim_err:?}"
        );

        let claimed = store
            .claim_next_queued_job(Some("novelai"), Some("worker-b"))
            .unwrap()
            .expect("worker-b claims queued job");
        assert_eq!(claimed.id, "j-fence-1");

        let send_err = store
            .mark_novelai_job_sending("j-fence-1", Some("worker-a"))
            .unwrap_err();
        assert!(
            matches!(send_err, UibeniError::Backend { ref code, .. } if code == "WORKER_LEASE_LOST"),
            "err={send_err:?}"
        );

        store
            .mark_novelai_job_sending("j-fence-1", Some("worker-b"))
            .unwrap();
        assert_eq!(
            store.get_job("j-fence-1").unwrap().unwrap().status,
            JobStatus::Running
        );
    }

    #[test]
    fn gc_keeps_ancestors_of_retained_edits_and_releases_a_discarded_chain() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();
        for (id, parent) in [
            ("original", None),
            ("edit", Some("original")),
            ("cutout", Some("edit")),
        ] {
            let mut item = sample_candidate(id, "Hero");
            item.parent_candidate_id = parent.map(String::from);
            store.insert_candidate_standalone(&item).unwrap();
        }
        store
            .reject_candidates("Hero", &["original".into(), "edit".into()])
            .unwrap();
        assert!(store
            .list_unreferenced_rejected_candidates()
            .unwrap()
            .is_empty());
        assert!(store
            .claim_and_delete_unreferenced_rejected_candidates()
            .unwrap()
            .is_empty());
        store.reject_candidates("Hero", &["cutout".into()]).unwrap();
        assert_eq!(
            store
                .claim_and_delete_unreferenced_rejected_candidates()
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn gc_preserves_rejected_candidate_referenced_by_active_refine_job() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let parent = sample_candidate("cand-parent", "Hero");
        store.insert_candidate_standalone(&parent).unwrap();
        store
            .reject_candidates("Hero", &["cand-parent".into()])
            .unwrap();

        let mut refine = sample_job("job-refine", "Hero", "comfyui", vec![]);
        refine.stage = "refine".into();
        refine.parent_candidate_id = Some("cand-parent".into());
        store.enqueue_batch(&[refine]).unwrap();

        assert!(store
            .list_unreferenced_rejected_candidates()
            .unwrap()
            .is_empty());
        assert!(store
            .claim_and_delete_unreferenced_rejected_candidates()
            .unwrap()
            .is_empty());
        assert!(store.get_candidate("cand-parent").unwrap().is_some());

        store.mark_job_cancelled("job-refine").unwrap();
        let victims = store
            .claim_and_delete_unreferenced_rejected_candidates()
            .unwrap();
        assert_eq!(victims.len(), 1);
        assert_eq!(victims[0].id, "cand-parent");
        assert!(store.get_candidate("cand-parent").unwrap().is_none());
        assert!(store
            .claim_and_delete_unreferenced_rejected_candidates()
            .unwrap()
            .is_empty());
    }
}
