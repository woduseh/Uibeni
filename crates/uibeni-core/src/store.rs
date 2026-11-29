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
        let tx = self.conn.transaction()?;
        let selected_slots = load_selected_slot_set(&tx)?;
        let mut inserted = Vec::with_capacity(jobs.len());

        for job in jobs {
            let deps_ready = job.depends_on.iter().all(|dep| selected_slots.contains(dep));
            let status = if deps_ready {
                JobStatus::Queued
            } else {
                JobStatus::WaitingAnchor
            };
            let depends_json = serde_json::to_string(&job.depends_on)?;
            tx.execute(
                "INSERT INTO jobs (
                    id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                    status, depends_on_json, estimated_anlas, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
                remote_job_id: None,
                candidate_id: None,
                error_code: None,
                error_message: None,
                diagnostic: None,
                created_at: now,
                updated_at: now,
            });
        }

        tx.commit()?;
        Ok(inserted)
    }

    pub fn promote_waiting_jobs(&mut self) -> Result<usize> {
        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        let promoted = promote_waiting_in_tx(&tx, now)?;
        tx.commit()?;
        Ok(promoted)
    }

    pub fn claim_next_queued_job(&mut self) -> Result<Option<JobRecord>> {
        if self.is_paused()? {
            return Ok(None);
        }
        let tx = self.conn.transaction()?;
        let _ = promote_waiting_in_tx(&tx, now_epoch_ms())?;
        let next = tx
            .query_row(
                "SELECT id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                        status, depends_on_json, estimated_anlas, remote_job_id, candidate_id,
                        error_code, error_message, diagnostic_json, created_at, updated_at
                 FROM jobs
                 WHERE status = 'queued'
                 ORDER BY created_at ASC, sample_index ASC, id ASC
                 LIMIT 1",
                [],
                row_to_job,
            )
            .optional()?;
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
        let now = now_epoch_ms();
        let meta_json = serde_json::to_string(&candidate.meta)?;
        let tx = self.conn.transaction()?;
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
        tx.execute(
            "UPDATE jobs
             SET status = 'completed', candidate_id = ?1, error_code = NULL, error_message = NULL, updated_at = ?2
             WHERE id = ?3",
            params![candidate.id, now, job_id],
        )?;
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
        let mut sql = String::from(
            "SELECT id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                    status, depends_on_json, estimated_anlas, remote_job_id, candidate_id,
                    error_code, error_message, diagnostic_json, created_at, updated_at
             FROM jobs WHERE 1=1",
        );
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
        let jobs = self.list_jobs(batch_id, None)?;
        let mut counts = QueueCounts::default();
        for job in jobs {
            match job.status {
                JobStatus::Queued => counts.queued += 1,
                JobStatus::WaitingAnchor => counts.waiting_anchor += 1,
                JobStatus::Submitting => counts.submitting += 1,
                JobStatus::Running => counts.running += 1,
                JobStatus::Completed => counts.completed += 1,
                JobStatus::Failed => counts.failed += 1,
                JobStatus::Cancelled => counts.cancelled += 1,
                JobStatus::Uncertain => counts.uncertain += 1,
            }
        }
        Ok(counts)
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<JobRecord>> {
        let job = self
            .conn
            .query_row(
                "SELECT id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                        status, depends_on_json, estimated_anlas, remote_job_id, candidate_id,
                        error_code, error_message, diagnostic_json, created_at, updated_at
                 FROM jobs WHERE id = ?1",
                params![job_id],
                row_to_job,
            )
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
         );",
    )?;
    Ok(())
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
}
