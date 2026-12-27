use super::{
    bump_studio_rev_in_tx, get_selection_in_tx, insert_candidate_in_tx, load_selected_slot_set,
    now_epoch_ms, row_to_job, AtelierStore, CandidateRecord, JobRecord, JobStatus, NewJobInput,
    QueueCounts, SelectionRecord, SlotLastError,
};
use crate::{
    error::{Result, UibeniError},
    manifest::SelectionState,
};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

// The page and its counts must use the same batch and slot constraints. Bind
// the slot list as one value so large ateliers do not hit SQLite's variable limit.
fn job_scope(batch_id: Option<&str>, slot_ids: Option<&[String]>) -> Result<(String, Vec<String>)> {
    let mut sql = String::from("FROM jobs WHERE 1=1");
    let mut binds = Vec::new();
    if let Some(bid) = batch_id {
        sql.push_str(" AND batch_id = ?");
        binds.push(bid.to_owned());
    }
    if let Some(ids) = slot_ids {
        sql.push_str(" AND slot_id IN (SELECT value FROM json_each(?))");
        binds.push(serde_json::to_string(ids)?);
    }
    Ok((sql, binds))
}

fn mark_cancelling_in_tx(tx: &rusqlite::Transaction<'_>, job_id: &str, now: i64) -> Result<bool> {
    Ok(tx.execute(
        "UPDATE jobs
         SET status = 'cancelling',
             error_code = 'CANCEL_DRAINING',
             error_message = 'cancel requested after send; preserving in-flight result',
             updated_at = ?1
         WHERE id = ?2 AND status IN ('submitting', 'running')",
        params![now, job_id],
    )? > 0)
}

pub(super) fn enqueue_batch_in_tx(
    tx: &rusqlite::Transaction<'_>,
    jobs: &[NewJobInput],
    now: i64,
) -> Result<Vec<JobRecord>> {
    let selected_slots = load_selected_slot_set(tx)?;
    let mut inserted = Vec::with_capacity(jobs.len());

    for job in jobs {
        if let Some(ref ov) = job.params_override {
            ov.validate()?;
        }
        let deps_ready = job
            .depends_on
            .iter()
            .all(|dep| selected_slots.contains(dep));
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
        let params_override = job.params_override.clone().filter(|ov| !ov.is_empty());
        let override_json = params_override
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let auto_mode = if job.auto_lock {
            2i64
        } else if job.auto_stage {
            1i64
        } else {
            0i64
        };
        tx.execute(
            "INSERT INTO jobs (
                id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                status, depends_on_json, estimated_anlas, created_at, updated_at,
                batch_size, stage, parent_candidate_id, params_override_json, auto_stage, input_hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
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
                override_json,
                auto_mode,
                job.input_hash,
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
            input_hash: job.input_hash.clone(),
            batch_size,
            stage,
            parent_candidate_id: job.parent_candidate_id.clone(),
            params_override,
            auto_stage: job.auto_stage || job.auto_lock,
            auto_lock: job.auto_lock,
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

pub(super) fn reconcile_waiting_and_queued_in_tx(
    tx: &rusqlite::Transaction<'_>,
    now: i64,
) -> Result<(usize, usize)> {
    let selected = load_selected_slot_set(tx)?;
    let pending: Vec<(String, String, String, Option<String>)> = {
        let mut stmt = tx.prepare(
            "SELECT id, status, depends_on_json, remote_job_id FROM jobs WHERE status IN ('waiting_anchor', 'queued')",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };

    let mut promoted = 0usize;
    let mut demoted = 0usize;
    for (job_id, status, deps_json, remote_job_id) in pending {
        let deps: Vec<String> = serde_json::from_str(&deps_json).unwrap_or_default();
        if status == "waiting_anchor" {
            if deps.iter().all(|dep| selected.contains(dep)) {
                tx.execute(
                    "UPDATE jobs SET status = 'queued', updated_at = ?1 WHERE id = ?2",
                    params![now, job_id],
                )?;
                promoted += 1;
            }
        } else if status == "queued"
            && remote_job_id.is_none()
            && !deps.is_empty()
            && deps.iter().any(|dep| !selected.contains(dep))
        {
            tx.execute(
                "UPDATE jobs SET status = 'waiting_anchor', updated_at = ?1 WHERE id = ?2",
                params![now, job_id],
            )?;
            demoted += 1;
        }
    }
    Ok((promoted, demoted))
}

fn ensure_worker_lease_in_tx(
    tx: &rusqlite::Transaction<'_>,
    worker_id: &str,
    now: i64,
) -> Result<()> {
    let valid: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM worker_lease WHERE id = 1 AND worker_id = ?1 AND expires_at > ?2",
            params![worker_id, now],
            |row| row.get(0),
        )
        .optional()?;
    if valid.is_none() {
        return Err(UibeniError::Backend {
            backend: "worker",
            code: "WORKER_LEASE_LOST".to_string(),
            message: format!("worker lease '{worker_id}' expired or taken over"),
            uncertain: false,
        });
    }
    Ok(())
}

impl AtelierStore {
    pub fn enqueue_batch(&mut self, jobs: &[NewJobInput]) -> Result<Vec<JobRecord>> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let inserted = enqueue_batch_in_tx(&tx, jobs, now)?;
        if !inserted.is_empty() {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn clear_staged_and_enqueue_batch(
        &mut self,
        clear_slots: &[String],
        jobs: &[NewJobInput],
    ) -> Result<Vec<JobRecord>> {
        self.enqueue_prepared_batch(clear_slots, jobs, None)
    }

    pub(crate) fn enqueue_prepared_batch(
        &mut self,
        clear_slots: &[String],
        jobs: &[NewJobInput],
        expected: Option<&BTreeMap<String, SelectionRecord>>,
    ) -> Result<Vec<JobRecord>> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let mut mutated = false;

        let clear: BTreeSet<_> = clear_slots.iter().map(String::as_str).collect();
        let mut targets = clear.clone();
        targets.extend(jobs.iter().map(|job| job.slot_id.as_str()));
        for slot_id in targets {
            let current = get_selection_in_tx(&tx, slot_id)?;
            if let Some(expected) = expected {
                current.check_selection_unchanged(expected)?;
            }
            if clear.contains(slot_id) && current.state != SelectionState::Empty {
                tx.execute(
                    "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = 'user', updated_at = ?1
                     WHERE slot_id = ?2",
                    params![now, slot_id],
                )?;
                mutated = true;
            } else if matches!(current.state, SelectionState::Locked { .. }) {
                tx.execute(
                    "UPDATE selections SET state = 'staged', updated_by = 'user', updated_at = ?1
                     WHERE slot_id = ?2",
                    params![now, slot_id],
                )?;
                mutated = true;
            }
        }
        let inserted = enqueue_batch_in_tx(&tx, jobs, now)?;
        let (promoted, demoted) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        if mutated || !inserted.is_empty() || promoted > 0 || demoted > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn promote_waiting_jobs(&mut self) -> Result<usize> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let (promoted, demoted) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        if promoted > 0 || demoted > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(promoted)
    }

    pub fn demote_queued_job_to_waiting(&mut self, job_id: &str) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs SET status = 'waiting_anchor', updated_at = ?1
             WHERE id = ?2 AND status = 'queued'",
            params![now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn claim_next_queued_job(
        &mut self,
        backend: Option<&str>,
        worker_id: Option<&str>,
    ) -> Result<Option<JobRecord>> {
        if self.is_paused()? {
            return Ok(None);
        }
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let (promoted, demoted) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        if promoted > 0 || demoted > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        let next = if let Some(be) = backend {
            let sql = "SELECT jobs.*
                 FROM jobs
                 WHERE status = 'queued' AND backend = ?1
                 ORDER BY CASE WHEN remote_job_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                          created_at ASC, sample_index ASC, id ASC
                 LIMIT 1";
            tx.query_row(sql, params![be], row_to_job).optional()?
        } else {
            let sql = "SELECT jobs.*
                 FROM jobs
                 WHERE status = 'queued'
                 ORDER BY CASE WHEN remote_job_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                          created_at ASC, sample_index ASC, id ASC
                 LIMIT 1";
            tx.query_row(sql, [], row_to_job).optional()?
        };
        tx.commit()?;
        Ok(next)
    }

    pub fn fail_unknown_backend_jobs(&mut self) -> Result<usize> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'failed',
                 error_code = 'UNSUPPORTED_BACKEND',
                 error_message = 'job backend is not handled by any active worker lane',
                 updated_at = ?1
             WHERE status = 'queued' AND backend NOT IN ('novelai', 'comfyui')",
            params![now],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn mark_job_submitting(&mut self, job_id: &str, worker_id: Option<&str>) -> Result<()> {
        self.begin_submission(job_id, worker_id, JobStatus::Submitting)
    }

    pub fn mark_job_running(
        &mut self,
        job_id: &str,
        remote_job_id: Option<&str>,
        worker_id: Option<&str>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let updated = tx.execute(
            "UPDATE jobs SET status = 'running', remote_job_id = COALESCE(?1, remote_job_id), updated_at = ?2
             WHERE id = ?3 AND status IN ('submitting', 'running', 'uncertain')",
            params![remote_job_id, now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn requeue_comfy_job_for_reattach(
        &mut self,
        job_id: &str,
        remote_job_id: &str,
    ) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'queued',
                 remote_job_id = ?1,
                 error_code = NULL,
                 error_message = NULL,
                 updated_at = ?2
             WHERE id = ?3 AND backend = 'comfyui' AND status = 'uncertain'
               AND (remote_job_id IS NULL OR remote_job_id = ?1)
               AND error_code IS NOT 'RESULT_UNREGISTERED'",
            params![remote_job_id, now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn mark_comfy_job_reattached_running(
        &mut self,
        job_id: &str,
        remote_job_id: &str,
        worker_id: Option<&str>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'running', updated_at = ?1
             WHERE id = ?2 AND status = 'queued' AND remote_job_id = ?3",
            params![now, job_id, remote_job_id],
        )?;
        if updated == 0 {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' could not reattach queued -> running"
            )));
        }
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_novelai_job_sending(
        &mut self,
        job_id: &str,
        worker_id: Option<&str>,
    ) -> Result<()> {
        self.begin_submission(job_id, worker_id, JobStatus::Running)
    }

    fn begin_submission(
        &mut self,
        job_id: &str,
        worker_id: Option<&str>,
        next: JobStatus,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let (slot_id, status, paused): (String, String, bool) = tx.query_row(
            "SELECT slot_id, status, EXISTS(
                 SELECT 1 FROM schema_meta WHERE key = 'queue_paused' AND value = '1'
             ) FROM jobs WHERE id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if matches!(status.as_str(), "cancelled" | "cancelling") {
            let (backend, code) = if next == JobStatus::Running {
                ("novelai", "NOVELAI_CANCELLED")
            } else {
                ("comfyui", "COMFYUI_CANCELLED")
            };
            return Err(UibeniError::Backend {
                backend,
                code: code.into(),
                message: "job cancelled before send".into(),
                uncertain: false,
            });
        }
        if paused {
            return Err(UibeniError::Backend {
                backend: "worker",
                code: "QUEUE_PAUSED".into(),
                message: "queue paused before send".into(),
                uncertain: false,
            });
        }
        if !get_selection_in_tx(&tx, &slot_id)?.state.can_agent_update() {
            // The first sample may already have fulfilled this batch's own
            // auto-lock. A manual lock, even of the same image, ends that exception.
            let own_auto_lock: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM jobs pending
                    JOIN selections s ON s.slot_id = pending.slot_id
                    JOIN jobs winner ON winner.batch_id = pending.batch_id
                        AND winner.slot_id = pending.slot_id
                        AND winner.candidate_id = s.candidate_id
                    WHERE pending.id = ?1 AND pending.auto_stage = 2
                      AND s.updated_by = 'auto_lock' AND winner.auto_stage = 2
                      AND winner.status = 'completed'
                      AND winner.sample_index < pending.sample_index
                 )",
                [job_id],
                |row| row.get(0),
            )?;
            if !own_auto_lock {
                return Err(UibeniError::SlotLocked(slot_id));
            }
        }
        if status != "queued" {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' could not transition {status} -> {}",
                next.as_str()
            )));
        }
        tx.execute(
            "UPDATE jobs SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![next.as_str(), now, job_id],
        )?;
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn requeue_running_job_for_retry(
        &mut self,
        job_id: &str,
        worker_id: Option<&str>,
    ) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let updated = tx.execute(
            "UPDATE jobs SET status = 'queued', updated_at = ?1
             WHERE id = ?2 AND status = 'running'",
            params![now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn complete_job_with_candidate(
        &mut self,
        job_id: &str,
        candidate: &CandidateRecord,
    ) -> Result<()> {
        self.complete_job_with_candidates(job_id, std::slice::from_ref(candidate))
    }

    pub fn recover_job_with_candidate(
        &mut self,
        job_id: &str,
        candidate: &CandidateRecord,
    ) -> Result<()> {
        self.recover_job_with_candidates(job_id, std::slice::from_ref(candidate))
    }

    pub fn complete_job_with_candidates(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, candidates, false)
            .map(|_| ())
    }

    pub fn recover_job_with_candidates(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
    ) -> Result<()> {
        self.complete_job_with_candidates_guarded(job_id, candidates, true)
            .map(|_| ())
    }

    // Return the promotions made by this transaction. Recovery can finish
    // outside a worker, in which case ready dependents need a wake-up.
    pub(crate) fn complete_job_with_candidates_guarded(
        &mut self,
        job_id: &str,
        candidates: &[CandidateRecord],
        from_uncertain: bool,
    ) -> Result<usize> {
        let Some(first) = candidates.first() else {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' cannot complete with zero candidates"
            )));
        };
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let job_meta: Option<(String, i64, i64, String)> = tx
            .query_row(
                "SELECT slot_id, auto_stage, sample_index, status FROM jobs WHERE id = ?1",
                params![job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let expected_sql = if from_uncertain {
            "UPDATE jobs
             SET status = 'completed', candidate_id = ?1, error_code = NULL, error_message = NULL, updated_at = ?2
             WHERE id = ?3 AND status = 'uncertain'"
        } else {
            "UPDATE jobs
             SET status = 'completed', candidate_id = ?1, error_code = NULL, error_message = NULL, updated_at = ?2
             WHERE id = ?3 AND status IN ('submitting', 'running', 'cancelling')"
        };
        for candidate in candidates {
            insert_candidate_in_tx(&tx, candidate)?;
        }
        let updated = tx.execute(expected_sql, params![first.id, now, job_id])?;
        if updated == 0 {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' changed state before completion (cancelled or lease fenced)"
            )));
        }
        let mut promoted = 0;
        if let Some((slot_id, auto_mode, sample_index, prev_status)) = job_meta {
            if auto_mode > 0 && prev_status != "cancelling" {
                let current = get_selection_in_tx(&tx, &slot_id)?;
                let should_select =
                    sample_index <= 1 || matches!(current.state, SelectionState::Empty);
                if current.state.can_agent_update() && should_select {
                    let (target_state, author) = if auto_mode >= 2 {
                        ("locked", "auto_lock")
                    } else {
                        ("staged", "agent")
                    };
                    tx.execute(
                        "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
                         VALUES (?1, ?2, ?3, NULL, ?4, ?5)
                         ON CONFLICT(slot_id) DO UPDATE SET
                           state = excluded.state,
                           candidate_id = excluded.candidate_id,
                           updated_by = excluded.updated_by,
                           updated_at = excluded.updated_at",
                        params![slot_id, target_state, first.id, author, now],
                    )?;
                    promoted = reconcile_waiting_and_queued_in_tx(&tx, now)?.0;
                }
            }
        }
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(promoted)
    }

    pub fn fail_job(
        &mut self,
        job_id: &str,
        error_code: &str,
        error_message: &str,
        diagnostic: Option<&Value>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let diag_str = diagnostic.map(serde_json::to_string).transpose()?;
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'failed', error_code = ?1, error_message = ?2, diagnostic_json = COALESCE(?3, diagnostic_json), updated_at = ?4
             WHERE id = ?5
               AND status IN ('queued', 'waiting_anchor', 'submitting', 'running', 'cancelling', 'uncertain')",
            params![error_code, error_message, diag_str, now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    // An older /history response must never fail a job that another recovery
    // has already reattached, completed, or fenced again.
    pub(crate) fn fail_uncertain_job(
        &mut self,
        job: &JobRecord,
        error_code: &str,
        error_message: &str,
    ) -> Result<bool> {
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs SET status = 'failed', error_code = ?1, error_message = ?2, updated_at = ?3
             WHERE id = ?4 AND status = 'uncertain' AND updated_at = ?5
               AND remote_job_id IS ?6 AND error_code IS ?7",
            params![
                error_code, error_message, now_epoch_ms(), job.id,
                job.updated_at, job.remote_job_id, job.error_code
            ],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn fail_active_job(
        &mut self,
        job_id: &str,
        error_code: &str,
        error_message: &str,
        diagnostic: Option<&Value>,
    ) -> Result<bool> {
        let now = now_epoch_ms();
        let diag_str = diagnostic.map(serde_json::to_string).transpose()?;
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'failed', error_code = ?1, error_message = ?2, diagnostic_json = COALESCE(?3, diagnostic_json), updated_at = ?4
             WHERE id = ?5
               AND status IN ('queued', 'submitting', 'running')",
            params![error_code, error_message, diag_str, now, job_id],
        )?;
        // A definitive failure ends a draining cancellation even if the
        // cancel committed just before this write. Uncertain jobs stay parked.
        if updated > 0
            || tx.execute(
                "UPDATE jobs SET status = 'cancelled', updated_at = ?1
                 WHERE id = ?2 AND status = 'cancelling'",
                params![now, job_id],
            )? > 0
        {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn mark_job_uncertain(
        &mut self,
        job_id: &str,
        error_code: &str,
        error_message: &str,
        diagnostic: Option<&Value>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let diag_str = diagnostic.map(serde_json::to_string).transpose()?;
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'uncertain', error_code = ?1, error_message = ?2, diagnostic_json = COALESCE(?3, diagnostic_json), updated_at = ?4
             WHERE id = ?5
               AND status IN ('submitting', 'running', 'cancelling')",
            params![error_code, error_message, diag_str, now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mark_job_cancelled(&mut self, job_id: &str) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'cancelled', updated_at = ?1
             WHERE id = ?2
               AND status IN ('queued', 'waiting_anchor', 'submitting', 'running', 'cancelling')",
            params![now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn mark_job_cancelling(&mut self, job_id: &str) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let updated = mark_cancelling_in_tx(&tx, job_id, now)?;
        if updated {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn cancel_pending_and_list_running(
        &mut self,
        batch_id: Option<&str>,
        slot_ids: Option<&[String]>,
    ) -> Result<(usize, Vec<JobRecord>, Vec<String>)> {
        let now = now_epoch_ms();
        let (scope, binds) = job_scope(batch_id, slot_ids)?;
        let tx = self.write_tx()?;
        let jobs = {
            let mut stmt = tx.prepare(&format!(
                "SELECT jobs.* {scope} AND status IN ('queued','waiting_anchor','submitting','running')
                 ORDER BY created_at, sample_index, id"
            ))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(binds), row_to_job)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut cancelled = 0usize;
        let mut running_to_cancel = Vec::new();
        let mut remote_prompts_to_cancel = Vec::new();

        // Commit the whole scope before contacting ComfyUI. A concurrent
        // NovelAI response may still be saved, but cannot retry or auto-pick.
        for job in jobs {
            let running = matches!(job.status, JobStatus::Running | JobStatus::Submitting);
            if running && job.backend == "novelai" {
                mark_cancelling_in_tx(&tx, &job.id, now)?;
            } else {
                tx.execute(
                    "UPDATE jobs SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
                    params![now, job.id],
                )?;
            }
            if running {
                running_to_cancel.push(job);
            } else {
                if job.backend == "comfyui" {
                    if let Some(pid) = job.remote_job_id {
                        remote_prompts_to_cancel.push(pid);
                    }
                }
                cancelled += 1;
            }
        }
        if cancelled > 0 || !running_to_cancel.is_empty() {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok((cancelled, running_to_cancel, remote_prompts_to_cancel))
    }

    pub fn list_jobs(
        &self,
        batch_id: Option<&str>,
        status_filter: Option<JobStatus>,
    ) -> Result<Vec<JobRecord>> {
        let (scope, binds) = job_scope(batch_id, None)?;
        self.query_jobs(&scope, binds, status_filter.as_slice(), None)
    }

    pub(crate) fn batch_has_pending_work(&self, batch_id: &str) -> Result<bool> {
        // A parked job cannot progress without a new anchor selection.
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE batch_id = ?1
             AND status IN ('queued', 'submitting', 'running', 'cancelling'))",
            [batch_id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn job_page(
        &self,
        batch_id: Option<&str>,
        slot_ids: Option<&[String]>,
        statuses: &[JobStatus],
        limit: Option<usize>,
    ) -> Result<(QueueCounts, usize, Vec<JobRecord>)> {
        let (scope, binds) = job_scope(batch_id, slot_ids)?;
        let (counts, matched) = self.count_jobs(&scope, &binds, statuses)?;
        let jobs = self.query_jobs(&scope, binds, statuses, limit)?;
        Ok((counts, matched, jobs))
    }

    fn query_jobs(
        &self,
        scope: &str,
        mut binds: Vec<String>,
        statuses: &[JobStatus],
        limit: Option<usize>,
    ) -> Result<Vec<JobRecord>> {
        let mut scope = scope.to_owned();
        if !statuses.is_empty() {
            let placeholders = vec!["?"; statuses.len()].join(", ");
            scope.push_str(&format!(" AND status IN ({placeholders})"));
            binds.extend(statuses.iter().map(|s| s.as_str().to_owned()));
        }
        let sql = if let Some(limit) = limit {
            // Keep the sort small even when a whole batch has one timestamp.
            // Read the large input/diagnostic JSON only for the newest N rows,
            // and preserve chronological order in the returned page.
            binds.push(limit.min(i64::MAX as usize).to_string());
            format!(
                "SELECT jobs.* FROM (
                        SELECT rowid AS job_row {scope}
                        ORDER BY created_at DESC, sample_index DESC, id DESC LIMIT ?
                     ) page JOIN jobs ON jobs.rowid = page.job_row
                     ORDER BY jobs.created_at, jobs.sample_index, jobs.id"
            )
        } else {
            format!("SELECT jobs.* {scope} ORDER BY created_at, sample_index, id")
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let jobs = stmt
            .query_map(rusqlite::params_from_iter(binds), row_to_job)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(jobs)
    }

    pub fn queue_counts(&self, batch_id: Option<&str>) -> Result<QueueCounts> {
        let (scope, binds) = job_scope(batch_id, None)?;
        Ok(self.count_jobs(&scope, &binds, &[])?.0)
    }

    fn count_jobs(
        &self,
        scope: &str,
        binds: &[String],
        statuses: &[JobStatus],
    ) -> Result<(QueueCounts, usize)> {
        let sql = format!("SELECT status, COUNT(*) {scope} GROUP BY status");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(binds))?;
        let mut counts = QueueCounts::default();
        let mut matched = 0;
        while let Some(row) = rows.next()? {
            let status = JobStatus::parse(&row.get::<_, String>(0)?)?;
            let n = row.get::<_, i64>(1)? as usize;
            if statuses.is_empty() || statuses.contains(&status) {
                matched += n;
            }
            match status {
                JobStatus::Queued => counts.queued = n,
                JobStatus::WaitingAnchor => counts.waiting_anchor = n,
                JobStatus::Submitting => counts.submitting = n,
                JobStatus::Running => counts.running = n,
                JobStatus::Cancelling => counts.cancelling = n,
                JobStatus::Completed => counts.completed = n,
                JobStatus::Failed => counts.failed = n,
                JobStatus::Cancelled => counts.cancelled = n,
                JobStatus::Uncertain => counts.uncertain = n,
            }
        }
        Ok((counts, matched))
    }

    pub fn list_active_and_uncertain_jobs(&self) -> Result<Vec<JobRecord>> {
        let sql = "SELECT jobs.*
             FROM jobs
             WHERE status IN ('queued', 'waiting_anchor', 'submitting', 'running', 'cancelling', 'uncertain')
             ORDER BY created_at ASC, sample_index ASC, id ASC";
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_recent_jobs(&self, limit: usize) -> Result<Vec<JobRecord>> {
        let sql = "SELECT jobs.*
             FROM jobs
             ORDER BY updated_at DESC, id ASC
             LIMIT ?1";
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![limit.max(1) as i64], row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn latest_error_jobs_by_slot(
        &self,
        slot_id_filter: Option<&str>,
    ) -> Result<BTreeMap<String, SlotLastError>> {
        let mut map = BTreeMap::new();
        let mut collect_row =
            |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, SlotLastError)> {
                let slot_id: String = row.get(0)?;
                let job_id: String = row.get(1)?;
                let status_raw: String = row.get(2)?;
                let error_code: Option<String> = row.get(3)?;
                let error_message: Option<String> = row.get(4)?;
                let updated_at: i64 = row.get(5)?;
                let status = JobStatus::parse(&status_raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Text,
                        Box::new(err),
                    )
                })?;
                Ok((
                    slot_id,
                    SlotLastError {
                        job_id,
                        status,
                        error_code,
                        error_message,
                        updated_at,
                    },
                ))
            };

        if let Some(target_slot) = slot_id_filter {
            let mut stmt = self.conn.prepare(
                "SELECT slot_id, id, status, error_code, error_message, updated_at
                 FROM jobs
                 WHERE status IN ('failed', 'uncertain') AND slot_id = ?1
                 ORDER BY updated_at DESC, created_at DESC, id DESC
                 LIMIT 1",
            )?;
            let rows = stmt.query_map(params![target_slot], &mut collect_row)?;
            for row in rows {
                let (slot_id, err_info) = row?;
                map.entry(slot_id).or_insert(err_info);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT slot_id, id, status, error_code, error_message, updated_at
                 FROM jobs
                 WHERE status IN ('failed', 'uncertain')
                 ORDER BY updated_at DESC, created_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([], &mut collect_row)?;
            for row in rows {
                let (slot_id, err_info) = row?;
                map.entry(slot_id).or_insert(err_info);
            }
        }
        Ok(map)
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<JobRecord>> {
        let sql = "SELECT jobs.* FROM jobs WHERE id = ?1";
        let job = self
            .conn
            .query_row(sql, params![job_id], row_to_job)
            .optional()?;
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn wait_checks_only_the_requested_batch_and_ignores_parked_jobs() {
        let dir = tempdir().unwrap();
        let store = AtelierStore::open(dir.path()).unwrap();
        store.conn.execute_batch(
            "INSERT INTO jobs (id, batch_id, slot_id, profile_path, backend, sample_index,
                    seed, status, depends_on_json, estimated_anlas, created_at, updated_at, diagnostic_json)
             VALUES ('a','first','A','profile','novelai',1,1,'queued','[]',0,0,0,X'FF'),
                    ('b','other','B','profile','novelai',1,2,'queued','[]',0,0,0,X'FF');"
        ).unwrap();
        for status in [
            JobStatus::Queued,
            JobStatus::WaitingAnchor,
            JobStatus::Submitting,
            JobStatus::Running,
            JobStatus::Cancelling,
            JobStatus::Completed,
            JobStatus::Failed,
            JobStatus::Cancelled,
            JobStatus::Uncertain,
        ] {
            store
                .conn
                .execute("UPDATE jobs SET status=?1 WHERE id='a'", [status.as_str()])
                .unwrap();
            assert_eq!(
                store.batch_has_pending_work("first").unwrap(),
                !status.is_terminal_or_parked(),
                "{status:?}"
            );
        }
    }
}
