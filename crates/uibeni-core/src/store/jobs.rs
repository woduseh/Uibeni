use super::{
    bump_studio_rev_in_tx, get_selection_in_tx, insert_candidate_in_tx, load_selected_slot_set,
    now_epoch_ms, row_to_job, AtelierStore, CandidateRecord, JobRecord, JobStatus, NewJobInput,
    QueueCounts, SlotLastError, JOB_SELECT_COLS,
};
use crate::{
    error::{Result, UibeniError},
    manifest::SelectionState,
};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn list_jobs_in_tx(
    tx: &rusqlite::Transaction<'_>,
    batch_id: Option<&str>,
) -> Result<Vec<JobRecord>> {
    let (sql, binds): (String, Vec<String>) = if let Some(bid) = batch_id {
        (
            format!(
                "SELECT {JOB_SELECT_COLS} FROM jobs WHERE batch_id = ?1 ORDER BY created_at ASC, sample_index ASC, id ASC"
            ),
            vec![bid.to_string()],
        )
    } else {
        (
            format!(
                "SELECT {JOB_SELECT_COLS} FROM jobs ORDER BY created_at ASC, sample_index ASC, id ASC"
            ),
            Vec::new(),
        )
    };
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), row_to_job)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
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
        tx.execute(
            "INSERT INTO jobs (
                id, batch_id, slot_id, profile_path, backend, sample_index, seed,
                status, depends_on_json, estimated_anlas, created_at, updated_at,
                batch_size, stage, parent_candidate_id, params_override_json, auto_stage
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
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
                if job.auto_stage { 1i64 } else { 0i64 },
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
            params_override,
            auto_stage: job.auto_stage,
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
        by_agent: bool,
    ) -> Result<Vec<JobRecord>> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        let mut mutated = false;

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
                mutated = true;
            }
        }

        if !jobs.is_empty() {
            tx.execute(
                "INSERT INTO schema_meta (key, value) VALUES ('queue_paused', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            )?;
            mutated = true;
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

    pub fn claim_next_queued_job(&mut self) -> Result<Option<JobRecord>> {
        self.claim_next_queued_job_filtered(None, None)
    }

    pub fn claim_next_queued_job_for_backend(
        &mut self,
        backend: &str,
    ) -> Result<Option<JobRecord>> {
        self.claim_next_queued_job_filtered(Some(backend), None)
    }

    pub fn claim_next_queued_job_for_backend_as(
        &mut self,
        backend: &str,
        worker_id: &str,
    ) -> Result<Option<JobRecord>> {
        self.claim_next_queued_job_filtered(Some(backend), Some(worker_id))
    }

    fn claim_next_queued_job_filtered(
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
            let sql = format!(
                "SELECT {JOB_SELECT_COLS}
                 FROM jobs
                 WHERE status = 'queued' AND backend = ?1
                 ORDER BY CASE WHEN remote_job_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                          created_at ASC, sample_index ASC, id ASC
                 LIMIT 1"
            );
            tx.query_row(&sql, params![be], row_to_job).optional()?
        } else {
            let sql = format!(
                "SELECT {JOB_SELECT_COLS}
                 FROM jobs
                 WHERE status = 'queued'
                 ORDER BY CASE WHEN remote_job_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                          created_at ASC, sample_index ASC, id ASC
                 LIMIT 1"
            );
            tx.query_row(&sql, [], row_to_job).optional()?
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

    pub fn mark_job_submitting(&mut self, job_id: &str) -> Result<()> {
        self.mark_job_submitting_inner(job_id, None)
    }

    pub fn mark_job_submitting_as(&mut self, job_id: &str, worker_id: &str) -> Result<()> {
        self.mark_job_submitting_inner(job_id, Some(worker_id))
    }

    fn mark_job_submitting_inner(&mut self, job_id: &str, worker_id: Option<&str>) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let updated = tx.execute(
            "UPDATE jobs SET status = 'submitting', updated_at = ?1
             WHERE id = ?2 AND status = 'queued'",
            params![now, job_id],
        )?;
        if updated == 0 {
            return Err(UibeniError::Database(format!(
                "job '{job_id}' could not transition queued -> submitting"
            )));
        }
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_job_running(&mut self, job_id: &str, remote_job_id: Option<&str>) -> Result<()> {
        self.mark_job_running_inner(job_id, remote_job_id, None)
    }

    pub fn mark_job_running_as(
        &mut self,
        job_id: &str,
        remote_job_id: Option<&str>,
        worker_id: &str,
    ) -> Result<()> {
        self.mark_job_running_inner(job_id, remote_job_id, Some(worker_id))
    }

    fn mark_job_running_inner(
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
             WHERE id = ?3 AND backend = 'comfyui' AND status = 'uncertain'",
            params![remote_job_id, now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn mark_comfy_job_reattached_running_as(
        &mut self,
        job_id: &str,
        remote_job_id: &str,
        worker_id: &str,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        ensure_worker_lease_in_tx(&tx, worker_id, now)?;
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

    pub fn mark_novelai_job_sending(&mut self, job_id: &str) -> Result<()> {
        self.mark_novelai_job_sending_inner(job_id, None)
    }

    pub fn mark_novelai_job_sending_as(&mut self, job_id: &str, worker_id: &str) -> Result<()> {
        self.mark_novelai_job_sending_inner(job_id, Some(worker_id))
    }

    fn mark_novelai_job_sending_inner(
        &mut self,
        job_id: &str,
        worker_id: Option<&str>,
    ) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self.write_tx()?;
        if let Some(wid) = worker_id {
            ensure_worker_lease_in_tx(&tx, wid, now)?;
        }
        let updated = tx.execute(
            "UPDATE jobs SET status = 'running', updated_at = ?1
             WHERE id = ?2 AND status = 'queued'",
            params![now, job_id],
        )?;
        if updated == 0 {
            let current_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM jobs WHERE id = ?1",
                    params![job_id],
                    |row| row.get(0),
                )
                .optional()?;
            if matches!(current_status.as_deref(), Some("cancelled" | "cancelling")) {
                return Err(UibeniError::Backend {
                    backend: "novelai",
                    code: "NOVELAI_CANCELLED".to_string(),
                    message: "job cancelled before send".to_string(),
                    uncertain: false,
                });
            }
            return Err(UibeniError::Database(format!(
                "job '{job_id}' could not transition queued -> running"
            )));
        }
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn requeue_running_job_for_retry(&mut self, job_id: &str) -> Result<bool> {
        self.requeue_running_job_for_retry_inner(job_id, None)
    }

    pub fn requeue_running_job_for_retry_as(
        &mut self,
        job_id: &str,
        worker_id: &str,
    ) -> Result<bool> {
        self.requeue_running_job_for_retry_inner(job_id, Some(worker_id))
    }

    fn requeue_running_job_for_retry_inner(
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
        let tx = self.write_tx()?;
        let job_meta: Option<(String, bool, String)> = tx
            .query_row(
                "SELECT slot_id, auto_stage, status FROM jobs WHERE id = ?1",
                params![job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? != 0,
                        row.get::<_, String>(2)?,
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
        if let Some((slot_id, auto_stage, prev_status)) = job_meta {
            if auto_stage && prev_status != "cancelling" && candidates.len() == 1 {
                let current = get_selection_in_tx(&tx, &slot_id)?;
                if current.state.can_agent_update() {
                    tx.execute(
                        "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
                         VALUES (?1, 'staged', ?2, NULL, 'agent', ?3)
                         ON CONFLICT(slot_id) DO UPDATE SET
                           state = 'staged',
                           candidate_id = excluded.candidate_id,
                           updated_by = 'agent',
                           updated_at = excluded.updated_at",
                        params![slot_id, first.id, now],
                    )?;
                    let _ = reconcile_waiting_and_queued_in_tx(&tx, now)?;
                }
            }
        }
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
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
        if updated > 0 {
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
        let updated = tx.execute(
            "UPDATE jobs
             SET status = 'cancelling',
                 error_code = 'CANCEL_DRAINING',
                 error_message = 'cancel requested after send; preserving in-flight result',
                 updated_at = ?1
             WHERE id = ?2
               AND status IN ('submitting', 'running')",
            params![now, job_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn cancel_pending_and_list_running(
        &mut self,
        batch_id: Option<&str>,
        slot_ids: Option<&[String]>,
    ) -> Result<(usize, Vec<JobRecord>, Vec<String>)> {
        let now = now_epoch_ms();
        let slot_filter: Option<BTreeSet<&str>> =
            slot_ids.map(|ids| ids.iter().map(String::as_str).collect());
        let tx = self.write_tx()?;

        let jobs = list_jobs_in_tx(&tx, batch_id)?;
        let mut cancelled = 0usize;
        let mut running_to_cancel = Vec::new();
        let mut remote_prompts_to_cancel = Vec::new();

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
                    if job.backend == "comfyui" {
                        if let Some(pid) = job.remote_job_id {
                            remote_prompts_to_cancel.push(pid);
                        }
                    }
                    cancelled += 1;
                }
                JobStatus::Running | JobStatus::Submitting => {
                    running_to_cancel.push(job);
                }
                _ => {}
            }
        }
        if cancelled > 0 {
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
                JobStatus::Cancelling => counts.cancelling = n,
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
             WHERE status IN ('queued', 'waiting_anchor', 'submitting', 'running', 'cancelling', 'uncertain')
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
        let sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs WHERE id = ?1");
        let job = self
            .conn
            .query_row(&sql, params![job_id], row_to_job)
            .optional()?;
        Ok(job)
    }
}
