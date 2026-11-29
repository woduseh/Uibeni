use crate::{
    error::{Result, UibeniError},
    manifest::SelectionState,
};
use rusqlite::{params, Connection, OptionalExtension};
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

const JOB_SELECT_COLS: &str = "id, batch_id, slot_id, profile_path, backend, sample_index, seed,
    status, depends_on_json, estimated_anlas, remote_job_id, candidate_id,
    error_code, error_message, diagnostic_json, created_at, updated_at,
    batch_size, stage, parent_candidate_id";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    WaitingAnchor,
    Submitting,
    Running,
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
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "uncertain" => Ok(Self::Uncertain),
            other => Err(UibeniError::Database(format!("unknown job status '{other}'"))),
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
pub struct CropRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl CropRect {
    pub fn validate(&self) -> Result<()> {
        let finite = self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite();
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

fn default_job_batch_size() -> u32 {
    1
}

fn default_job_stage() -> String {
    "final".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub batch_id: String,
    pub slot_id: String,
    pub profile_path: String,
    pub backend: String,
    pub sample_index: u32,
    pub seed: u64,
    pub status: JobStatus,
    pub depends_on: Vec<String>,
    pub estimated_anlas: u32,
    #[serde(default = "default_job_batch_size")]
    pub batch_size: u32,
    #[serde(default = "default_job_stage")]
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    pub remote_job_id: Option<String>,
    pub candidate_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub diagnostic: Option<Value>,
    pub created_at: i64,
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
    pub batch_size: u32,
    pub stage: String,
    pub parent_candidate_id: Option<String>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectionRecord {
    pub slot_id: String,
    pub state: SelectionState,
    pub crop: Option<CropRect>,
    pub updated_by: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerLeaseInfo {
    pub worker_id: String,
    pub pid: u32,
    pub started_at: i64,
    pub heartbeat_at: i64,
    pub expires_at: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueCounts {
    pub queued: usize,
    pub waiting_anchor: usize,
    pub submitting: usize,
    pub running: usize,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub uncertain: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportLedgerEntry {
    pub output_rel_path: String,
    pub slot_id: String,
    pub candidate_id: String,
    pub input_hash: String,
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
    pub rejects: BTreeMap<String, Vec<String>>,
    pub picks: BTreeMap<String, String>,
    pub crops: BTreeMap<String, CropRect>,
    pub reroll_slots: Vec<String>,
    pub reroll_jobs: Vec<NewJobInput>,
    pub by_agent: bool,
}

#[derive(Debug, Clone)]
pub struct ReviewDecisionTxOutput {
    pub rejected_count: usize,
    pub staged_count: usize,
    pub cropped_count: usize,
    pub promoted_waiting_jobs: usize,
    pub selections: BTreeMap<String, SelectionRecord>,
    pub reroll_inserted: Vec<JobRecord>,
}

pub struct AtelierStore {
    workspace_dir: PathBuf,
    conn: Connection,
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
        fs::create_dir_all(rt.join("candidates"))?;
        fs::create_dir_all(rt.join("sheets"))?;
        fs::create_dir_all(rt.join("thumbs"))?;

        let db_path = queue_db_path(workspace_dir);
        let conn = Connection::open(&db_path)?;
        configure_connection(&conn)?;
        init_schema(&conn)?;

        Ok(Self {
            workspace_dir: workspace_dir.to_path_buf(),
            conn,
        })
    }

    pub fn open_if_exists(workspace_dir: &Path) -> Result<Option<Self>> {
        let db_path = queue_db_path(workspace_dir);
        if !db_path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open(&db_path)?;
        configure_connection(&conn)?;
        init_schema(&conn)?;
        Ok(Some(Self {
            workspace_dir: workspace_dir.to_path_buf(),
            conn,
        }))
    }

    pub fn open_existing_lightweight(workspace_dir: &Path) -> Result<Option<Self>> {
        let db_path = queue_db_path(workspace_dir);
        if !db_path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open(&db_path)?;
        configure_connection(&conn)?;
        Ok(Some(Self {
            workspace_dir: workspace_dir.to_path_buf(),
            conn,
        }))
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace_dir
    }

    pub fn runtime_dir(&self) -> PathBuf {
        runtime_dir(&self.workspace_dir)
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

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        let val = if paused { "1" } else { "0" };
        self.conn.execute(
            "INSERT INTO schema_meta (key, value) VALUES ('queue_paused', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![val],
        )?;
        Ok(())
    }

    pub fn enqueue_batch(&mut self, jobs: &[NewJobInput]) -> Result<Vec<JobRecord>> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let inserted = enqueue_batch_in_tx(&tx, jobs, now)?;
        tx.commit()?;
        Ok(inserted)
    }

    pub fn clear_staged_and_enqueue_batch(
        &mut self,
        clear_slots: &[String],
        jobs: &[NewJobInput],
        by_agent: bool,
    ) -> Result<Vec<JobRecord>> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        for slot_id in clear_slots {
            let current = get_selection_in_tx(&tx, slot_id)?;
            if by_agent && !current.state.can_agent_update() {
                return Err(UibeniError::SlotLocked(slot_id.clone()));
            }
            if matches!(current.state, SelectionState::Staged { .. }) {
                tx.execute(
                    "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = ?1, updated_at = ?2
                     WHERE slot_id = ?3",
                    params![if by_agent { "agent" } else { "user" }, now, slot_id],
                )?;
            }
        }

        if !jobs.is_empty() {
            tx.execute(
                "INSERT INTO schema_meta (key, value) VALUES ('queue_paused', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            )?;
        }
        let inserted = enqueue_batch_in_tx(&tx, jobs, now)?;
        tx.commit()?;
        Ok(inserted)
    }

    pub fn apply_review_decision(
        &mut self,
        input: &ReviewDecisionTxInput,
    ) -> Result<ReviewDecisionTxOutput> {
        let now = now_epoch_ms();
        let actor = if input.by_agent { "agent" } else { "user" };
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let mut affected_slots: BTreeSet<&str> = BTreeSet::new();
        for slot_id in input.rejects.keys() {
            affected_slots.insert(slot_id.as_str());
        }
        for slot_id in input.picks.keys() {
            affected_slots.insert(slot_id.as_str());
        }
        for slot_id in input.crops.keys() {
            affected_slots.insert(slot_id.as_str());
        }
        for slot_id in &input.reroll_slots {
            affected_slots.insert(slot_id.as_str());
        }

        let mut initial_selections: BTreeMap<String, SelectionRecord> = BTreeMap::new();
        for slot_id in &affected_slots {
            let sel = get_selection_in_tx(&tx, slot_id)?;
            if input.by_agent && !sel.state.can_agent_update() {
                return Err(UibeniError::SlotLocked((*slot_id).to_string()));
            }
            initial_selections.insert((*slot_id).to_string(), sel);
        }

        for slot_id in &input.reroll_slots {
            if input.picks.contains_key(slot_id) {
                return Err(UibeniError::Manifest(format!(
                    "slot '{slot_id}' cannot appear in both 'picks' and 'reroll_slots'"
                )));
            }
        }

        for rect in input.crops.values() {
            rect.validate()?;
        }

        let mut active_by_slot: BTreeMap<String, Vec<CandidateRecord>> = BTreeMap::new();
        for slot_id in input.rejects.keys().chain(input.picks.keys()) {
            if !active_by_slot.contains_key(slot_id) {
                active_by_slot.insert(slot_id.clone(), list_active_candidates_in_tx(&tx, slot_id)?);
            }
        }

        let mut resolved_rejects: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut rejected_set_by_slot: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (slot_id, raw_ids) in &input.rejects {
            if raw_ids.is_empty() {
                continue;
            }
            let locked_id = initial_selections
                .get(slot_id)
                .and_then(|s| match &s.state {
                    SelectionState::Locked { candidate_id } => Some(candidate_id.as_str()),
                    _ => None,
                });
            let active = active_by_slot.get(slot_id).map(Vec::as_slice).unwrap_or(&[]);
            let mut resolved = Vec::with_capacity(raw_ids.len());
            for raw in raw_ids {
                let cid = resolve_badge_from_active(active, raw)?;
                if locked_id == Some(cid.as_str()) {
                    return Err(UibeniError::SlotLocked(slot_id.clone()));
                }
                let cand = get_candidate_in_tx(&tx, &cid)?.ok_or_else(|| {
                    UibeniError::NotFound(format!("candidate '{cid}' not found"))
                })?;
                if &cand.slot_id != slot_id {
                    return Err(UibeniError::Manifest(format!(
                        "candidate '{cid}' belongs to slot '{}', not '{slot_id}'",
                        cand.slot_id
                    )));
                }
                rejected_set_by_slot
                    .entry(slot_id.clone())
                    .or_default()
                    .insert(cid.clone());
                resolved.push(cid);
            }
            resolved_rejects.insert(slot_id.clone(), resolved);
        }

        let mut resolved_picks: BTreeMap<String, String> = BTreeMap::new();
        for (slot_id, raw_cid) in &input.picks {
            let active = active_by_slot.get(slot_id).map(Vec::as_slice).unwrap_or(&[]);
            let cid = resolve_badge_from_active(active, raw_cid)?;
            if rejected_set_by_slot
                .get(slot_id)
                .is_some_and(|set| set.contains(&cid))
            {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' on slot '{slot_id}' cannot be both picked and rejected"
                )));
            }
            let cand = get_candidate_in_tx(&tx, &cid)?.ok_or_else(|| {
                UibeniError::NotFound(format!("candidate '{cid}' not found"))
            })?;
            if &cand.slot_id != slot_id {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' belongs to slot '{}', not '{slot_id}'",
                    cand.slot_id
                )));
            }
            if cand.rejected {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' is rejected and cannot be staged"
                )));
            }
            resolved_picks.insert(slot_id.clone(), cid);
        }

        let mut rejected_count = 0usize;
        for (slot_id, cids) in &resolved_rejects {
            let staged_id = initial_selections
                .get(slot_id)
                .and_then(|s| match &s.state {
                    SelectionState::Staged { candidate_id } => Some(candidate_id.as_str()),
                    _ => None,
                });
            let mut reset_staged = false;
            for cid in cids {
                let changed = tx.execute(
                    "UPDATE candidates SET rejected = 1 WHERE id = ?1 AND slot_id = ?2 AND rejected = 0",
                    params![cid, slot_id],
                )?;
                rejected_count += changed;
                if staged_id == Some(cid.as_str()) {
                    reset_staged = true;
                }
            }
            if reset_staged && !resolved_picks.contains_key(slot_id) {
                tx.execute(
                    "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = ?1, updated_at = ?2
                     WHERE slot_id = ?3",
                    params![actor, now, slot_id],
                )?;
            }
        }

        let mut staged_count = 0usize;
        for (slot_id, cid) in &resolved_picks {
            tx.execute(
                "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
                 VALUES (?1, 'staged', ?2, NULL, ?3, ?4)
                 ON CONFLICT(slot_id) DO UPDATE SET
                   state = 'staged',
                   candidate_id = excluded.candidate_id,
                   updated_by = excluded.updated_by,
                   updated_at = excluded.updated_at",
                params![slot_id, cid, actor, now],
            )?;
            staged_count += 1;
        }

        let mut cropped_count = 0usize;
        for (slot_id, rect) in &input.crops {
            let current = get_selection_in_tx(&tx, slot_id)?;
            let crop_json = serde_json::to_string(rect)?;
            let (state_str, cand_id) = match &current.state {
                SelectionState::Empty => ("empty", None),
                SelectionState::Staged { candidate_id } => ("staged", Some(candidate_id.as_str())),
                SelectionState::Locked { candidate_id } => ("locked", Some(candidate_id.as_str())),
            };
            tx.execute(
                "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(slot_id) DO UPDATE SET
                   crop_json = excluded.crop_json,
                   updated_by = excluded.updated_by,
                   updated_at = excluded.updated_at",
                params![slot_id, state_str, cand_id, crop_json, actor, now],
            )?;
            cropped_count += 1;
        }

        for slot_id in &input.reroll_slots {
            let current = get_selection_in_tx(&tx, slot_id)?;
            if matches!(current.state, SelectionState::Staged { .. }) {
                tx.execute(
                    "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = ?1, updated_at = ?2
                     WHERE slot_id = ?3",
                    params![actor, now, slot_id],
                )?;
            }
        }

        let reroll_inserted = if !input.reroll_jobs.is_empty() {
            tx.execute(
                "INSERT INTO schema_meta (key, value) VALUES ('queue_paused', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            )?;
            enqueue_batch_in_tx(&tx, &input.reroll_jobs, now)?
        } else {
            Vec::new()
        };

        let promoted_waiting_jobs = promote_waiting_in_tx(&tx, now)?;

        let mut selections = BTreeMap::new();
        for slot_id in resolved_picks.keys().chain(input.crops.keys()) {
            if !selections.contains_key(slot_id) {
                selections.insert(slot_id.clone(), get_selection_in_tx(&tx, slot_id)?);
            }
        }

        tx.commit()?;
        Ok(ReviewDecisionTxOutput {
            rejected_count,
            staged_count,
            cropped_count,
            promoted_waiting_jobs,
            selections,
            reroll_inserted,
        })
    }

    pub fn promote_waiting_jobs(&mut self) -> Result<usize> {
        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        let promoted = promote_waiting_in_tx(&tx, now)?;
        tx.commit()?;
        Ok(promoted)
    }

    pub fn claim_next_queued_job(&mut self) -> Result<Option<JobRecord>> {
        self.claim_next_queued_job_filtered(None)
    }

    pub fn claim_next_queued_job_for_backend(&mut self, backend: &str) -> Result<Option<JobRecord>> {
        self.claim_next_queued_job_filtered(Some(backend))
    }

    fn claim_next_queued_job_filtered(
        &mut self,
        backend: Option<&str>,
    ) -> Result<Option<JobRecord>> {
        if self.is_paused()? {
            return Ok(None);
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let _ = promote_waiting_in_tx(&tx, now_epoch_ms())?;
        let next = if let Some(be) = backend {
            let sql = format!(
                "SELECT {JOB_SELECT_COLS}
                 FROM jobs
                 WHERE status = 'queued' AND backend = ?1
                 ORDER BY created_at ASC, sample_index ASC, id ASC
                 LIMIT 1"
            );
            tx.query_row(&sql, params![be], row_to_job).optional()?
        } else {
            let sql = format!(
                "SELECT {JOB_SELECT_COLS}
                 FROM jobs
                 WHERE status = 'queued'
                 ORDER BY created_at ASC, sample_index ASC, id ASC
                 LIMIT 1"
            );
            tx.query_row(&sql, [], row_to_job).optional()?
        };
        tx.commit()?;
        Ok(next)
    }

    pub fn mark_job_submitting(&self, job_id: &str) -> Result<()> {
        let now = now_epoch_ms();
        let updated = self.conn.execute(
            "UPDATE jobs SET status = 'submitting', updated_at = ?1
             WHERE id = ?2 AND status = 'queued'",
            params![now, job_id],
        )?;
        if updated == 0 {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' could not transition queued -> submitting"
            )));
        }
        Ok(())
    }

    pub fn mark_job_running(&self, job_id: &str, remote_job_id: Option<&str>) -> Result<()> {
        let now = now_epoch_ms();
        self.conn.execute(
            "UPDATE jobs SET status = 'running', remote_job_id = COALESCE(?1, remote_job_id), updated_at = ?2
             WHERE id = ?3 AND status IN ('submitting', 'running', 'uncertain')",
            params![remote_job_id, now, job_id],
        )?;
        Ok(())
    }

    pub fn complete_job_with_candidate(
        &mut self,
        job_id: &str,
        candidate: &CandidateRecord,
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, std::slice::from_ref(candidate), false)
    }

    pub fn recover_job_with_candidate(
        &mut self,
        job_id: &str,
        candidate: &CandidateRecord,
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, std::slice::from_ref(candidate), true)
    }

    pub fn complete_job_with_candidates(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, candidates, false)
    }

    pub fn recover_job_with_candidates(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, candidates, true)
    }

    fn complete_job_with_candidates_guarded(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
        from_uncertain: bool,
    ) -> Result<()> {
        let Some(first) = candidates.first() else {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' cannot complete with zero candidates"
            )));
        };
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let expected_sql = if from_uncertain {
            "UPDATE jobs
             SET status = 'completed', candidate_id = ?1, error_code = NULL, error_message = NULL, updated_at = ?2
             WHERE id = ?3 AND status = 'uncertain'"
        } else {
            "UPDATE jobs
             SET status = 'completed', candidate_id = ?1, error_code = NULL, error_message = NULL, updated_at = ?2
             WHERE id = ?3 AND status IN ('submitting', 'running')"
        };
        for candidate in candidates {
            let meta_json = serde_json::to_string(&candidate.meta)?;
            tx.execute(
                "INSERT INTO candidates (
                    id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
                ],
            )?;
        }
        let updated = tx.execute(expected_sql, params![first.id, now, job_id])?;
        if updated == 0 {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' changed state before completion (cancelled or lease fenced)"
            )));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn insert_candidate_standalone(&self, candidate: &CandidateRecord) -> Result<()> {
        let meta_json = serde_json::to_string(&candidate.meta)?;
        self.conn.execute(
            "INSERT INTO candidates (
                id, slot_id, job_id, backend, profile_path, file_rel_path,
                sha256, width, height, seed, rejected, meta_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
            ],
        )?;
        Ok(())
    }

    pub fn fail_job(
        &self,
        job_id: &str,
        error_code: &str,
        error_message: &str,
        diagnostic: Option<&Value>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let diag_str = diagnostic.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "UPDATE jobs
             SET status = 'failed', error_code = ?1, error_message = ?2, diagnostic_json = COALESCE(?3, diagnostic_json), updated_at = ?4
             WHERE id = ?5",
            params![error_code, error_message, diag_str, now, job_id],
        )?;
        Ok(())
    }

    pub fn mark_job_uncertain(
        &self,
        job_id: &str,
        error_code: &str,
        error_message: &str,
        diagnostic: Option<&Value>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let diag_str = diagnostic.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "UPDATE jobs
             SET status = 'uncertain', error_code = ?1, error_message = ?2, diagnostic_json = COALESCE(?3, diagnostic_json), updated_at = ?4
             WHERE id = ?5",
            params![error_code, error_message, diag_str, now, job_id],
        )?;
        Ok(())
    }

    pub fn mark_job_cancelled(&self, job_id: &str) -> Result<()> {
        let now = now_epoch_ms();
        self.conn.execute(
            "UPDATE jobs SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
            params![now, job_id],
        )?;
        Ok(())
    }

    pub fn cancel_pending_and_list_running(
        &mut self,
        batch_id: Option<&str>,
        slot_ids: Option<&[String]>,
    ) -> Result<(usize, Vec<JobRecord>)> {
        let now = now_epoch_ms();
        let slot_filter: Option<BTreeSet<&str>> =
            slot_ids.map(|ids| ids.iter().map(String::as_str).collect());
        let jobs = self.list_jobs(batch_id, None)?;
        let tx = self.conn.transaction()?;
        let mut cancelled = 0usize;
        let mut running_to_cancel = Vec::new();

        for job in jobs {
            if let Some(ref filter) = slot_filter {
                if !filter.contains(job.slot_id.as_str()) {
                    continue;
                }
            }
            match job.status {
                JobStatus::Queued | JobStatus::WaitingAnchor => {
                    tx.execute(
                        "UPDATE jobs SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
                        params![now, job.id],
                    )?;
                    cancelled += 1;
                }
                JobStatus::Running => {
                    running_to_cancel.push(job);
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok((cancelled, running_to_cancel))
    }

    pub fn list_jobs(
        &self,
        batch_id: Option<&str>,
        status_filter: Option<JobStatus>,
    ) -> Result<Vec<JobRecord>> {
        let mut sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs WHERE 1=1");
        let mut binds: Vec<String> = Vec::new();
        if let Some(bid) = batch_id {
            sql.push_str(" AND batch_id = ?");
            binds.push(bid.to_string());
        }
        if let Some(st) = status_filter {
            sql.push_str(" AND status = ?");
            binds.push(st.as_str().to_string());
        }
        sql.push_str(" ORDER BY created_at ASC, sample_index ASC, id ASC");

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn queue_counts(&self, batch_id: Option<&str>) -> Result<QueueCounts> {
        let mut counts = QueueCounts::default();
        let mut apply_row = |status_raw: String, count: i64| -> Result<()> {
            let n = count.max(0) as usize;
            match JobStatus::parse(&status_raw)? {
                JobStatus::Queued => counts.queued = n,
                JobStatus::WaitingAnchor => counts.waiting_anchor = n,
                JobStatus::Submitting => counts.submitting = n,
                JobStatus::Running => counts.running = n,
                JobStatus::Completed => counts.completed = n,
                JobStatus::Failed => counts.failed = n,
                JobStatus::Cancelled => counts.cancelled = n,
                JobStatus::Uncertain => counts.uncertain = n,
            }
            Ok(())
        };

        if let Some(bid) = batch_id {
            let mut stmt = self
                .conn
                .prepare("SELECT status, COUNT(*) FROM jobs WHERE batch_id = ?1 GROUP BY status")?;
            let rows = stmt.query_map(params![bid], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (status_raw, count) = row?;
                apply_row(status_raw, count)?;
            }
        } else {
            let mut stmt = self
                .conn
                .prepare("SELECT status, COUNT(*) FROM jobs GROUP BY status")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (status_raw, count) = row?;
                apply_row(status_raw, count)?;
            }
        }
        Ok(counts)
    }

    pub fn list_active_and_uncertain_jobs(&self) -> Result<Vec<JobRecord>> {
        let sql = format!(
            "SELECT {JOB_SELECT_COLS}
             FROM jobs
             WHERE status IN ('queued', 'waiting_anchor', 'submitting', 'running', 'uncertain')
             ORDER BY created_at ASC, sample_index ASC, id ASC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_recent_jobs(&self, limit: usize) -> Result<Vec<JobRecord>> {
        let sql = format!(
            "SELECT {JOB_SELECT_COLS}
             FROM jobs
             ORDER BY updated_at DESC, id ASC
             LIMIT ?1"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit.max(1) as i64], row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_all_candidates(
        &self,
        include_rejected: bool,
    ) -> Result<BTreeMap<String, Vec<CandidateRecord>>> {
        let sql = if include_rejected {
            "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
             FROM candidates
             ORDER BY slot_id ASC, created_at ASC, id ASC"
        } else {
            "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
             FROM candidates
             WHERE rejected = 0
             ORDER BY slot_id ASC, created_at ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_candidate)?;
        let mut by_slot: BTreeMap<String, Vec<CandidateRecord>> = BTreeMap::new();
        for row in rows {
            let cand = row?;
            by_slot.entry(cand.slot_id.clone()).or_default().push(cand);
        }
        Ok(by_slot)
    }

    pub fn studio_db_fingerprint(&self) -> Result<String> {
        let now = now_epoch_ms();
        let (
            job_count,
            job_max_upd,
            job_sig,
            sel_count,
            sel_max_upd,
            sel_sig,
            cand_total,
            cand_active,
            cand_max_created,
            paused,
            lease_sig,
        ): (i64, i64, i64, i64, i64, i64, i64, i64, i64, String, String) = self.conn.query_row(
            "SELECT
                (SELECT COUNT(*) FROM jobs),
                (SELECT COALESCE(MAX(updated_at), 0) FROM jobs),
                (SELECT COALESCE(SUM(
                    CASE status
                        WHEN 'queued' THEN 1
                        WHEN 'waiting_anchor' THEN 7
                        WHEN 'submitting' THEN 31
                        WHEN 'running' THEN 127
                        WHEN 'completed' THEN 509
                        WHEN 'failed' THEN 2039
                        WHEN 'cancelled' THEN 8191
                        WHEN 'uncertain' THEN 32749
                        ELSE 0
                    END
                ), 0) FROM jobs),
                (SELECT COUNT(*) FROM selections),
                (SELECT COALESCE(MAX(updated_at), 0) FROM selections),
                (SELECT COALESCE(SUM(
                    CASE state
                        WHEN 'staged' THEN 1
                        WHEN 'locked' THEN 1009
                        ELSE 0
                    END + CASE WHEN crop_json IS NOT NULL THEN 100003 ELSE 0 END
                ), 0) FROM selections),
                (SELECT COUNT(*) FROM candidates),
                (SELECT COUNT(*) FROM candidates WHERE rejected = 0),
                (SELECT COALESCE(MAX(created_at), 0) FROM candidates),
                COALESCE((SELECT value FROM schema_meta WHERE key = 'queue_paused'), '0'),
                COALESCE((SELECT worker_id || ':' || CASE WHEN expires_at > ?1 THEN '1' ELSE '0' END FROM worker_lease WHERE id = 1), 'none')",
            params![now],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                ))
            },
        )?;
        Ok(format!(
            "j:{job_count}:{job_max_upd}:{job_sig}|s:{sel_count}:{sel_max_upd}:{sel_sig}|c:{cand_total}:{cand_active}:{cand_max_created}|p:{paused}|l:{lease_sig}"
        ))
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<JobRecord>> {
        let sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs WHERE id = ?1");
        let job = self
            .conn
            .query_row(&sql, params![job_id], row_to_job)
            .optional()?;
        Ok(job)
    }

    pub fn list_candidates(
        &self,
        slot_id: &str,
        include_rejected: bool,
    ) -> Result<Vec<CandidateRecord>> {
        let sql = if include_rejected {
            "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
             FROM candidates
             WHERE slot_id = ?1
             ORDER BY created_at ASC, id ASC"
        } else {
            "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
             FROM candidates
             WHERE slot_id = ?1 AND rejected = 0
             ORDER BY created_at ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![slot_id], row_to_candidate)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn candidate_counts_by_slot(&self) -> Result<BTreeMap<String, usize>> {
        let mut stmt = self
            .conn
            .prepare("SELECT slot_id, COUNT(*) FROM candidates WHERE rejected = 0 GROUP BY slot_id")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
        })?;
        let mut map = BTreeMap::new();
        for row in rows {
            let (slot_id, count) = row?;
            map.insert(slot_id, count);
        }
        Ok(map)
    }

    pub fn get_candidate(&self, candidate_id: &str) -> Result<Option<CandidateRecord>> {
        let rec = self
            .conn
            .query_row(
                "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                        sha256, width, height, seed, rejected, meta_json, created_at
                 FROM candidates WHERE id = ?1",
                params![candidate_id],
                row_to_candidate,
            )
            .optional()?;
        Ok(rec)
    }

    pub fn get_selection(&self, slot_id: &str) -> Result<SelectionRecord> {
        let row = self
            .conn
            .query_row(
                "SELECT slot_id, state, candidate_id, crop_json, updated_by, updated_at
                 FROM selections WHERE slot_id = ?1",
                params![slot_id],
                row_to_selection,
            )
            .optional()?;
        Ok(row.unwrap_or(SelectionRecord {
            slot_id: slot_id.to_string(),
            state: SelectionState::Empty,
            crop: None,
            updated_by: "system".to_string(),
            updated_at: 0,
        }))
    }

    pub fn list_selections(&self) -> Result<BTreeMap<String, SelectionRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT slot_id, state, candidate_id, crop_json, updated_by, updated_at FROM selections",
        )?;
        let rows = stmt.query_map([], row_to_selection)?;
        let mut map = BTreeMap::new();
        for row in rows {
            let rec = row?;
            map.insert(rec.slot_id.clone(), rec);
        }
        Ok(map)
    }

    pub fn resolve_winner_file(&self, slot_id: &str) -> Result<Option<(CandidateRecord, PathBuf)>> {
        let sel = self.get_selection(slot_id)?;
        let Some(candidate_id) = sel.state.candidate_id() else {
            return Ok(None);
        };
        let Some(cand) = self.get_candidate(candidate_id)? else {
            return Ok(None);
        };
        let full = self.runtime_dir().join(&cand.file_rel_path);
        if !full.is_file() {
            return Err(UibeniError::NotFound(format!(
                "winner candidate file missing on disk: {}",
                full.display()
            )));
        }
        Ok(Some((cand, full)))
    }

    pub fn stage_pick(&mut self, slot_id: &str, candidate_id: &str) -> Result<(SelectionRecord, usize)> {
        let current = self.get_selection(slot_id)?;
        if !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        let cand = self.get_candidate(candidate_id)?.ok_or_else(|| {
            UibeniError::NotFound(format!("candidate '{candidate_id}' not found"))
        })?;
        if cand.slot_id != slot_id {
            return Err(UibeniError::Manifest(format!(
                "candidate '{candidate_id}' belongs to slot '{}', not '{slot_id}'",
                cand.slot_id
            )));
        }
        if cand.rejected {
            return Err(UibeniError::Manifest(format!(
                "candidate '{candidate_id}' is rejected and cannot be staged"
            )));
        }

        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
             VALUES (?1, 'staged', ?2, NULL, 'agent', ?3)
             ON CONFLICT(slot_id) DO UPDATE SET
               state = 'staged',
               candidate_id = excluded.candidate_id,
               updated_by = 'agent',
               updated_at = excluded.updated_at",
            params![slot_id, candidate_id, now],
        )?;
        let promoted = promote_waiting_in_tx(&tx, now)?;
        tx.commit()?;

        Ok((self.get_selection(slot_id)?, promoted))
    }

    pub fn lock_pick(&mut self, slot_id: &str, candidate_id: &str) -> Result<(SelectionRecord, usize)> {
        let cand = self.get_candidate(candidate_id)?.ok_or_else(|| {
            UibeniError::NotFound(format!("candidate '{candidate_id}' not found"))
        })?;
        if cand.slot_id != slot_id {
            return Err(UibeniError::Manifest(format!(
                "candidate '{candidate_id}' belongs to slot '{}', not '{slot_id}'",
                cand.slot_id
            )));
        }
        if cand.rejected {
            return Err(UibeniError::Manifest(format!(
                "candidate '{candidate_id}' is rejected and cannot be locked"
            )));
        }
        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
             VALUES (?1, 'locked', ?2, NULL, 'user', ?3)
             ON CONFLICT(slot_id) DO UPDATE SET
               state = 'locked',
               candidate_id = excluded.candidate_id,
               updated_by = 'user',
               updated_at = excluded.updated_at",
            params![slot_id, candidate_id, now],
        )?;
        let promoted = promote_waiting_in_tx(&tx, now)?;
        tx.commit()?;
        Ok((self.get_selection(slot_id)?, promoted))
    }

    pub fn lock_all_staged(&mut self) -> Result<(Vec<SelectionRecord>, usize)> {
        let selections = self.list_selections()?;
        let staged_ids: Vec<String> = selections
            .values()
            .filter(|rec| matches!(rec.state, SelectionState::Staged { .. }))
            .map(|rec| rec.slot_id.clone())
            .collect();
        if staged_ids.is_empty() {
            return Ok((Vec::new(), 0));
        }

        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE selections
             SET state = 'locked', updated_by = 'user', updated_at = ?1
             WHERE state = 'staged' AND candidate_id IS NOT NULL",
            params![now],
        )?;
        let promoted = promote_waiting_in_tx(&tx, now)?;
        tx.commit()?;

        let mut updated = Vec::with_capacity(staged_ids.len());
        for slot_id in staged_ids {
            updated.push(self.get_selection(&slot_id)?);
        }
        Ok((updated, promoted))
    }

    pub fn unlock_slot(&mut self, slot_id: &str) -> Result<SelectionRecord> {
        let current = self.get_selection(slot_id)?;
        let now = now_epoch_ms();
        match current.state {
            SelectionState::Locked { candidate_id } => {
                self.conn.execute(
                    "UPDATE selections SET state = 'staged', candidate_id = ?1, updated_by = 'user', updated_at = ?2
                     WHERE slot_id = ?3",
                    params![candidate_id, now, slot_id],
                )?;
            }
            SelectionState::Empty | SelectionState::Staged { .. } => {}
        }
        self.get_selection(slot_id)
    }

    pub fn clear_staged_for_reroll(&mut self, slot_id: &str) -> Result<()> {
        let current = self.get_selection(slot_id)?;
        if !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        if matches!(current.state, SelectionState::Staged { .. }) {
            let now = now_epoch_ms();
            self.conn.execute(
                "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = 'agent', updated_at = ?1
                 WHERE slot_id = ?2",
                params![now, slot_id],
            )?;
        }
        Ok(())
    }

    pub fn reject_candidates(
        &mut self,
        slot_id: &str,
        candidate_ids: &[String],
        by_agent: bool,
    ) -> Result<usize> {
        let current = self.get_selection(slot_id)?;
        if by_agent && !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        let locked_id = match &current.state {
            SelectionState::Locked { candidate_id } => Some(candidate_id.as_str()),
            _ => None,
        };
        let staged_id = match &current.state {
            SelectionState::Staged { candidate_id } => Some(candidate_id.as_str()),
            _ => None,
        };

        for cid in candidate_ids {
            if locked_id == Some(cid.as_str()) {
                return Err(UibeniError::SlotLocked(slot_id.to_string()));
            }
            let cand = self
                .get_candidate(cid)?
                .ok_or_else(|| UibeniError::NotFound(format!("candidate '{cid}' not found")))?;
            if cand.slot_id != slot_id {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' belongs to slot '{}', not '{slot_id}'",
                    cand.slot_id
                )));
            }
        }

        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        let mut rejected_count = 0usize;
        let mut reset_staged = false;
        for cid in candidate_ids {
            let changed = tx.execute(
                "UPDATE candidates SET rejected = 1 WHERE id = ?1 AND slot_id = ?2 AND rejected = 0",
                params![cid, slot_id],
            )?;
            rejected_count += changed;
            if staged_id == Some(cid.as_str()) {
                reset_staged = true;
            }
        }
        if reset_staged {
            tx.execute(
                "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = ?1, updated_at = ?2
                 WHERE slot_id = ?3",
                params![if by_agent { "agent" } else { "user" }, now, slot_id],
            )?;
        }
        tx.commit()?;
        Ok(rejected_count)
    }

    pub fn set_slot_crop(
        &mut self,
        slot_id: &str,
        crop: Option<CropRect>,
        by_agent: bool,
    ) -> Result<SelectionRecord> {
        let current = self.get_selection(slot_id)?;
        if by_agent && !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        if let Some(ref rect) = crop {
            rect.validate()?;
        }
        let crop_json = crop.as_ref().map(serde_json::to_string).transpose()?;
        let now = now_epoch_ms();
        let actor = if by_agent { "agent" } else { "user" };
        let (state_str, cand_id) = match &current.state {
            SelectionState::Empty => ("empty", None),
            SelectionState::Staged { candidate_id } => ("staged", Some(candidate_id.as_str())),
            SelectionState::Locked { candidate_id } => ("locked", Some(candidate_id.as_str())),
        };
        self.conn.execute(
            "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(slot_id) DO UPDATE SET
               crop_json = excluded.crop_json,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![slot_id, state_str, cand_id, crop_json, actor, now],
        )?;
        self.get_selection(slot_id)
    }

    pub fn read_lease(&self) -> Result<Option<WorkerLeaseInfo>> {
        let now = now_epoch_ms();
        let row = self
            .conn
            .query_row(
                "SELECT worker_id, pid, started_at, heartbeat_at, expires_at FROM worker_lease WHERE id = 1",
                [],
                |row| {
                    let expires_at: i64 = row.get(4)?;
                    Ok(WorkerLeaseInfo {
                        worker_id: row.get(0)?,
                        pid: row.get::<_, i64>(1)? as u32,
                        started_at: row.get(2)?,
                        heartbeat_at: row.get(3)?,
                        expires_at,
                        active: expires_at > now,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn has_active_lease(&self) -> Result<bool> {
        Ok(self.read_lease()?.map(|l| l.active).unwrap_or(false))
    }

    pub fn acquire_lease(&mut self, worker_id: &str, pid: u32, ttl_ms: i64) -> Result<(bool, usize)> {
        let now = now_epoch_ms();
        let expires_at = now + ttl_ms.max(1_000);
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT worker_id, expires_at FROM worker_lease WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        if let Some((owner, current_exp)) = existing {
            if owner != worker_id && current_exp > now {
                tx.commit()?;
                return Ok((false, 0));
            }
        }

        let fenced = tx.execute(
            "UPDATE jobs
             SET status = 'uncertain',
                 error_code = 'WORKER_LEASE_EXPIRED',
                 error_message = 'previous worker stopped before completion; recover or inspect manually without auto-resubmitting',
                 updated_at = ?1
             WHERE status IN ('submitting', 'running')",
            params![now],
        )?;

        tx.execute(
            "INSERT INTO worker_lease (id, worker_id, pid, started_at, heartbeat_at, expires_at)
             VALUES (1, ?1, ?2, ?3, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
               worker_id = excluded.worker_id,
               pid = excluded.pid,
               started_at = excluded.started_at,
               heartbeat_at = excluded.heartbeat_at,
               expires_at = excluded.expires_at",
            params![worker_id, pid as i64, now, expires_at],
        )?;

        tx.commit()?;
        Ok((true, fenced))
    }

    pub fn refresh_lease(&self, worker_id: &str, ttl_ms: i64) -> Result<bool> {
        let now = now_epoch_ms();
        let expires_at = now + ttl_ms.max(1_000);
        let updated = self.conn.execute(
            "UPDATE worker_lease SET heartbeat_at = ?1, expires_at = ?2 WHERE id = 1 AND worker_id = ?3",
            params![now, expires_at, worker_id],
        )?;
        Ok(updated > 0)
    }

    pub fn release_lease(&self, worker_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM worker_lease WHERE id = 1 AND worker_id = ?1",
            params![worker_id],
        )?;
        Ok(())
    }

    pub fn release_lease_if_idle(&mut self, worker_id: &str) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let owner: Option<String> = tx
            .query_row(
                "SELECT worker_id FROM worker_lease WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if owner.as_deref() != Some(worker_id) {
            tx.commit()?;
            return Ok(true);
        }

        let paused = tx
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'queue_paused'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .as_deref()
            == Some("1");

        if !paused {
            let _ = promote_waiting_in_tx(&tx, now)?;
            let has_queued: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM jobs WHERE status = 'queued' LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if has_queued.is_some() {
                tx.commit()?;
                return Ok(false);
            }
        }

        tx.execute(
            "DELETE FROM worker_lease WHERE id = 1 AND worker_id = ?1",
            params![worker_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn load_export_ledger(&self) -> Result<BTreeMap<String, ExportLedgerEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT output_rel_path, slot_id, candidate_id, input_hash, format, width, height, bytes, updated_at
             FROM export_ledger",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ExportLedgerEntry {
                output_rel_path: row.get(0)?,
                slot_id: row.get(1)?,
                candidate_id: row.get(2)?,
                input_hash: row.get(3)?,
                format: row.get(4)?,
                width: row.get::<_, i64>(5)? as u32,
                height: row.get::<_, i64>(6)? as u32,
                bytes: row.get::<_, i64>(7)? as usize,
                updated_at: row.get(8)?,
            })
        })?;
        let mut map = BTreeMap::new();
        for row in rows {
            let entry = row?;
            map.insert(entry.output_rel_path.clone(), entry);
        }
        Ok(map)
    }

    pub fn upsert_export_ledger_entries(&mut self, entries: &[ExportLedgerEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for e in entries {
            tx.execute(
                "INSERT INTO export_ledger (
                    output_rel_path, slot_id, candidate_id, input_hash, format, width, height, bytes, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(output_rel_path) DO UPDATE SET
                   slot_id = excluded.slot_id,
                   candidate_id = excluded.candidate_id,
                   input_hash = excluded.input_hash,
                   format = excluded.format,
                   width = excluded.width,
                   height = excluded.height,
                   bytes = excluded.bytes,
                   updated_at = excluded.updated_at",
                params![
                    e.output_rel_path,
                    e.slot_id,
                    e.candidate_id,
                    e.input_hash,
                    e.format,
                    e.width as i64,
                    e.height as i64,
                    e.bytes as i64,
                    e.updated_at,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_export_ledger_paths(&mut self, paths: &[String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut deleted = 0usize;
        for p in paths {
            deleted += tx.execute(
                "DELETE FROM export_ledger WHERE output_rel_path = ?1",
                params![p],
            )?;
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn get_upload_cache(&self, cache_key: &str) -> Result<Option<UploadCacheRecord>> {
        let rec = self
            .conn
            .query_row(
                "SELECT name, subfolder FROM upload_cache WHERE cache_key = ?1",
                params![cache_key],
                |row| {
                    Ok(UploadCacheRecord {
                        name: row.get(0)?,
                        subfolder: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(rec)
    }

    pub fn put_upload_cache(&self, cache_key: &str, name: &str, subfolder: &str) -> Result<()> {
        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO upload_cache (cache_key, name, subfolder, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(cache_key) DO UPDATE SET
               name = excluded.name,
               subfolder = excluded.subfolder,
               updated_at = excluded.updated_at",
            params![cache_key, name, subfolder, now],
        )?;
        Ok(())
    }

    pub fn delete_upload_cache_by_prefix(&self, prefix: &str) -> Result<usize> {
        let like_pattern = format!("{prefix}%");
        let deleted = self.conn.execute(
            "DELETE FROM upload_cache WHERE cache_key LIKE ?1",
            params![like_pattern],
        )?;
        Ok(deleted)
    }

    pub fn list_active_candidate_sha256s(&self) -> Result<BTreeSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT sha256 FROM candidates WHERE rejected = 0")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = BTreeSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    pub fn list_unreferenced_rejected_candidates(&self) -> Result<Vec<CandidateRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.slot_id, c.job_id, c.backend, c.profile_path, c.file_rel_path,
                    c.sha256, c.width, c.height, c.seed, c.rejected, c.meta_json, c.created_at
             FROM candidates c
             WHERE c.rejected = 1
               AND NOT EXISTS (SELECT 1 FROM selections s WHERE s.candidate_id = c.id)",
        )?;
        let rows = stmt.query_map([], row_to_candidate)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    #[cfg(test)]
    pub fn force_expire_lease_for_test(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE worker_lease SET expires_at = 1 WHERE id = 1",
            [],
        )?;
        Ok(())
    }
}

fn configure_connection(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
         );
         INSERT OR IGNORE INTO schema_meta (key, value) VALUES ('schema_version', '1');
         INSERT OR IGNORE INTO schema_meta (key, value) VALUES ('queue_paused', '0');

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
            updated_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_jobs_status_created ON jobs (status, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_batch ON jobs (batch_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_slot ON jobs (slot_id, created_at);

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
            created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_candidates_slot ON candidates (slot_id, created_at);

         CREATE TABLE IF NOT EXISTS selections (
            slot_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            candidate_id TEXT REFERENCES candidates(id),
            crop_json TEXT,
            updated_by TEXT NOT NULL,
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

         CREATE TABLE IF NOT EXISTS export_ledger (
            output_rel_path TEXT PRIMARY KEY,
            slot_id TEXT NOT NULL,
            candidate_id TEXT NOT NULL,
            input_hash TEXT NOT NULL,
            format TEXT NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            bytes INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS upload_cache (
            cache_key TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            subfolder TEXT NOT NULL,
            updated_at INTEGER NOT NULL
         );",
    )?;
    ensure_jobs_v2_columns(conn)?;
    conn.execute(
        "INSERT INTO schema_meta (key, value) VALUES ('schema_version', '2')
         ON CONFLICT(key) DO UPDATE SET value = '2'",
        [],
    )?;
    Ok(())
}

fn ensure_jobs_v2_columns(conn: &Connection) -> Result<()> {
    let mut existing = BTreeSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(jobs)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for row in rows {
            existing.insert(row?);
        }
    }
    if !existing.contains("batch_size") {
        conn.execute(
            "ALTER TABLE jobs ADD COLUMN batch_size INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    if !existing.contains("stage") {
        conn.execute(
            "ALTER TABLE jobs ADD COLUMN stage TEXT NOT NULL DEFAULT 'final'",
            [],
        )?;
    }
    if !existing.contains("parent_candidate_id") {
        conn.execute("ALTER TABLE jobs ADD COLUMN parent_candidate_id TEXT", [])?;
    }
    Ok(())
}

fn enqueue_batch_in_tx(
    tx: &rusqlite::Transaction<'_>,
    jobs: &[NewJobInput],
    now: i64,
) -> Result<Vec<JobRecord>> {
    let selected_slots = load_selected_slot_set(tx)?;
    let mut inserted = Vec::with_capacity(jobs.len());

    for job in jobs {
        let deps_ready = job.depends_on.iter().all(|dep| selected_slots.contains(dep));
        let status = if deps_ready {
            JobStatus::Queued
        } else {
            JobStatus::WaitingAnchor
        };
        let depends_json = serde_json::to_string(&job.depends_on)?;
        let batch_size = job.batch_size.max(1);
        let stage = if job.stage.trim().is_empty() {
            "final".to_string()
        } else {
            job.stage.clone()
        };
        tx.execute(
            "INSERT INTO jobs (
                id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                status, depends_on_json, estimated_anlas, created_at, updated_at,
                batch_size, stage, parent_candidate_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                job.id,
                job.batch_id,
                job.slot_id,
                job.profile_path,
                job.backend,
                job.sample_index as i64,
                job.seed as i64,
                status.as_str(),
                depends_json,
                job.estimated_anlas as i64,
                now,
                now,
                batch_size as i64,
                stage,
                job.parent_candidate_id,
            ],
        )?;
        inserted.push(JobRecord {
            id: job.id.clone(),
            batch_id: job.batch_id.clone(),
            slot_id: job.slot_id.clone(),
            profile_path: job.profile_path.clone(),
            backend: job.backend.clone(),
            sample_index: job.sample_index,
            seed: job.seed,
            status,
            depends_on: job.depends_on.clone(),
            estimated_anlas: job.estimated_anlas,
            batch_size,
            stage,
            parent_candidate_id: job.parent_candidate_id.clone(),
            remote_job_id: None,
            candidate_id: None,
            error_code: None,
            error_message: None,
            diagnostic: None,
            created_at: now,
            updated_at: now,
        });
    }

    Ok(inserted)
}

fn get_selection_in_tx(tx: &rusqlite::Transaction<'_>, slot_id: &str) -> Result<SelectionRecord> {
    let row = tx
        .query_row(
            "SELECT slot_id, state, candidate_id, crop_json, updated_by, updated_at
             FROM selections WHERE slot_id = ?1",
            params![slot_id],
            row_to_selection,
        )
        .optional()?;
    Ok(row.unwrap_or(SelectionRecord {
        slot_id: slot_id.to_string(),
        state: SelectionState::Empty,
        crop: None,
        updated_by: "system".to_string(),
        updated_at: 0,
    }))
}

fn get_candidate_in_tx(
    tx: &rusqlite::Transaction<'_>,
    candidate_id: &str,
) -> Result<Option<CandidateRecord>> {
    let rec = tx
        .query_row(
            "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                    sha256, width, height, seed, rejected, meta_json, created_at
             FROM candidates WHERE id = ?1",
            params![candidate_id],
            row_to_candidate,
        )
        .optional()?;
    Ok(rec)
}

fn list_active_candidates_in_tx(
    tx: &rusqlite::Transaction<'_>,
    slot_id: &str,
) -> Result<Vec<CandidateRecord>> {
    let mut stmt = tx.prepare(
        "SELECT id, slot_id, job_id, backend, profile_path, file_rel_path,
                sha256, width, height, seed, rejected, meta_json, created_at
         FROM candidates
         WHERE slot_id = ?1 AND rejected = 0
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![slot_id], row_to_candidate)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn resolve_badge_from_active(active: &[CandidateRecord], raw: &str) -> Result<String> {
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

fn load_selected_slot_set(tx: &rusqlite::Transaction<'_>) -> Result<BTreeSet<String>> {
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

fn promote_waiting_in_tx(tx: &rusqlite::Transaction<'_>, now: i64) -> Result<usize> {
    let selected = load_selected_slot_set(tx)?;
    let waiting: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, depends_on_json FROM jobs WHERE status = 'waiting_anchor'",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };

    let mut promoted = 0usize;
    for (job_id, deps_json) in waiting {
        let deps: Vec<String> = serde_json::from_str(&deps_json).unwrap_or_default();
        if deps.iter().all(|dep| selected.contains(dep)) {
            tx.execute(
                "UPDATE jobs SET status = 'queued', updated_at = ?1 WHERE id = ?2",
                params![now, job_id],
            )?;
            promoted += 1;
        }
    }
    Ok(promoted)
}

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    let status_raw: String = row.get(7)?;
    let status = JobStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let deps_raw: String = row.get(8)?;
    let depends_on: Vec<String> = serde_json::from_str(&deps_raw).unwrap_or_default();
    let diag_raw: Option<String> = row.get(14)?;
    let diagnostic = diag_raw.and_then(|s| serde_json::from_str(&s).ok());

    Ok(JobRecord {
        id: row.get(0)?,
        batch_id: row.get(1)?,
        slot_id: row.get(2)?,
        profile_path: row.get(3)?,
        backend: row.get(4)?,
        sample_index: row.get::<_, i64>(5)? as u32,
        seed: row.get::<_, i64>(6)? as u64,
        status,
        depends_on,
        estimated_anlas: row.get::<_, i64>(9)? as u32,
        remote_job_id: row.get(10)?,
        candidate_id: row.get(11)?,
        error_code: row.get(12)?,
        error_message: row.get(13)?,
        diagnostic,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        batch_size: row.get::<_, i64>(17).unwrap_or(1).max(1) as u32,
        stage: row.get::<_, String>(18).unwrap_or_else(|_| "final".to_string()),
        parent_candidate_id: row.get(19)?,
    })
}

fn row_to_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<CandidateRecord> {
    let meta_raw: String = row.get(11)?;
    let meta = serde_json::from_str(&meta_raw).unwrap_or(Value::Null);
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
    })
}

fn row_to_selection(row: &rusqlite::Row<'_>) -> rusqlite::Result<SelectionRecord> {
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
        updated_by: row.get(4)?,
        updated_at: row.get(5)?,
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
        }
    }

    #[test]
    fn waiting_anchor_promotes_on_stage_and_locked_blocks_agent() {
        let dir = tempdir().unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        let jobs = store
            .enqueue_batch(&[
                NewJobInput {
                    id: "job-anchor".into(),
                    batch_id: "batch-1".into(),
                    slot_id: "Char_default".into(),
                    profile_path: "profiles/nai-v45-ref.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 1,
                    seed: 100,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                },
                NewJobInput {
                    id: "job-derived".into(),
                    batch_id: "batch-1".into(),
                    slot_id: "Char_smile".into(),
                    profile_path: "profiles/nai-v45-ref.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 1,
                    seed: 101,
                    depends_on: vec!["Char_default".into()],
                    estimated_anlas: 5,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                },
            ])
            .unwrap();
        assert_eq!(jobs[0].status, JobStatus::Queued);
        assert_eq!(jobs[1].status, JobStatus::WaitingAnchor);

        let cand1 = sample_candidate("cand-1", "Char_default");
        let cand2 = sample_candidate("cand-2", "Char_default");
        store.mark_job_submitting("job-anchor").unwrap();
        store.complete_job_with_candidate("job-anchor", &cand1).unwrap();
        store.insert_candidate_standalone(&cand2).unwrap();

        assert!(store.claim_next_queued_job().unwrap().is_none());

        let (staged, promoted) = store.stage_pick("Char_default", "cand-1").unwrap();
        assert_eq!(promoted, 1);
        assert_eq!(staged.state.candidate_id(), Some("cand-1"));

        let next = store.claim_next_queued_job().unwrap().unwrap();
        assert_eq!(next.id, "job-derived");

        store.lock_pick("Char_default", "cand-1").unwrap();
        let err = store.stage_pick("Char_default", "cand-2").unwrap_err();
        assert!(matches!(err, UibeniError::SlotLocked(ref s) if s == "Char_default"));

        let rej_err = store
            .reject_candidates("Char_default", &["cand-2".into()], true)
            .unwrap_err();
        assert!(matches!(rej_err, UibeniError::SlotLocked(_)));
        assert!(store.clear_staged_for_reroll("Char_default").is_err());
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
                NewJobInput {
                    id: "job-sub".into(),
                    batch_id: "b1".into(),
                    slot_id: "S1".into(),
                    profile_path: "p.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 1,
                    seed: 1,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                },
                NewJobInput {
                    id: "job-run".into(),
                    batch_id: "b1".into(),
                    slot_id: "S2".into(),
                    profile_path: "p.yaml".into(),
                    backend: "comfyui".into(),
                    sample_index: 1,
                    seed: 2,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                },
            ])
            .unwrap();
        store.mark_job_submitting("job-sub").unwrap();
        store.mark_job_submitting("job-run").unwrap();
        store.mark_job_running("job-run", Some("prompt-xyz")).unwrap();

        store.force_expire_lease_for_test().unwrap();
        let (reacquired, fenced_count) = store.acquire_lease("worker-b", 1002, 15_000).unwrap();
        assert!(reacquired);
        assert_eq!(fenced_count, 2);

        let j1 = store.get_job("job-sub").unwrap().unwrap();
        let j2 = store.get_job("job-run").unwrap().unwrap();
        assert_eq!(j1.status, JobStatus::Uncertain);
        assert_eq!(j2.status, JobStatus::Uncertain);
        assert_eq!(j2.remote_job_id.as_deref(), Some("prompt-xyz"));
        assert!(store.claim_next_queued_job().unwrap().is_none());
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
                rejects: BTreeMap::from([("S1".into(), vec!["#1".into()])]),
                picks: BTreeMap::from([
                    ("S1".into(), "#2".into()),
                    ("S_locked".into(), "#1".into()),
                ]),
                by_agent: true,
                ..Default::default()
            })
            .unwrap_err();
        assert!(matches!(atomic_err, UibeniError::SlotLocked(ref s) if s == "S_locked"));
        assert_eq!(store.list_candidates("S1", false).unwrap().len(), 3);
        assert_eq!(store.get_selection("S1").unwrap().state, SelectionState::Empty);

        let out = store
            .apply_review_decision(&ReviewDecisionTxInput {
                rejects: BTreeMap::from([("S1".into(), vec!["#1".into(), "#3".into()])]),
                picks: BTreeMap::from([("S1".into(), "#2".into())]),
                by_agent: true,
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
            .enqueue_batch(&[NewJobInput {
                id: "j1".into(),
                batch_id: "b1".into(),
                slot_id: "S1".into(),
                profile_path: "p.yaml".into(),
                backend: "comfyui".into(),
                sample_index: 1,
                seed: 1,
                depends_on: vec![],
                estimated_anlas: 0,
                batch_size: 1,
                stage: "final".into(),
                parent_candidate_id: None,
            }])
            .unwrap();
        let fp3 = store.studio_db_fingerprint().unwrap();
        assert_ne!(fp2, fp3);

        assert!(!store.release_lease_if_idle("w1").unwrap());
        assert!(store.has_active_lease().unwrap());

        store.mark_job_submitting("j1").unwrap();
        store.mark_job_cancelled("j1").unwrap();
        assert!(store
            .complete_job_with_candidate("j1", &sample_candidate("c_late", "S1"))
            .is_err());
        assert!(store.get_candidate("c_late").unwrap().is_none());

        assert!(store.release_lease_if_idle("w1").unwrap());
        assert!(!store.has_active_lease().unwrap());
    }
}
