use super::{
    bump_studio_rev_in_tx, jobs::reconcile_waiting_and_queued_in_tx, now_epoch_ms, AtelierStore,
    ExportLedgerEntry, UploadCacheRecord, WorkerLeaseInfo, WorkerStreamEndpoint,
};
use crate::error::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::collections::BTreeMap;

impl AtelierStore {
    pub fn read_lease(&self) -> Result<Option<WorkerLeaseInfo>> {
        let now = now_epoch_ms();
        let row = self
            .conn
            .query_row(
                "SELECT worker_id, pid, started_at, heartbeat_at, expires_at, event_port
                 FROM worker_lease WHERE id = 1",
                [],
                |row| {
                    let expires_at: i64 = row.get(4)?;
                    let event_port: Option<i64> = row.get(5)?;
                    Ok(WorkerLeaseInfo {
                        worker_id: row.get(0)?,
                        pid: row.get::<_, i64>(1)? as u32,
                        started_at: row.get(2)?,
                        heartbeat_at: row.get(3)?,
                        expires_at,
                        active: expires_at > now,
                        event_port: event_port
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|&p| p > 0),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn read_active_stream_endpoint(&self) -> Result<Option<WorkerStreamEndpoint>> {
        let now = now_epoch_ms();
        let row = self
            .conn
            .query_row(
                "SELECT worker_id, expires_at, event_port, event_token
                 FROM worker_lease WHERE id = 1",
                [],
                |row| {
                    let worker_id: String = row.get(0)?;
                    let expires_at: i64 = row.get(1)?;
                    let port: Option<i64> = row.get(2)?;
                    let token: Option<String> = row.get(3)?;
                    Ok((worker_id, expires_at, port, token))
                },
            )
            .optional()?;
        Ok(row.and_then(|(worker_id, expires_at, port, token)| {
            if expires_at <= now {
                return None;
            }
            let port = port.and_then(|p| u16::try_from(p).ok()).filter(|&p| p > 0)?;
            let token = token.filter(|t| !t.is_empty())?;
            Some(WorkerStreamEndpoint {
                worker_id,
                port,
                token,
            })
        }))
    }

    pub fn has_active_lease(&self) -> Result<bool> {
        Ok(self.read_lease()?.map(|l| l.active).unwrap_or(false))
    }

    pub fn acquire_lease(&mut self, worker_id: &str, pid: u32, ttl_ms: i64) -> Result<(bool, usize)> {
        self.acquire_lease_with_stream(worker_id, pid, ttl_ms, None, None)
    }

    pub fn acquire_lease_with_stream(
        &mut self,
        worker_id: &str,
        pid: u32,
        ttl_ms: i64,
        event_port: Option<u16>,
        event_token: Option<&str>,
    ) -> Result<(bool, usize)> {
        let now = now_epoch_ms();
        let expires_at = now + ttl_ms.max(1_000);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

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
            "INSERT INTO worker_lease (id, worker_id, pid, started_at, heartbeat_at, expires_at, event_port, event_token)
             VALUES (1, ?1, ?2, ?3, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               worker_id = excluded.worker_id,
               pid = excluded.pid,
               started_at = excluded.started_at,
               heartbeat_at = excluded.heartbeat_at,
               expires_at = excluded.expires_at,
               event_port = excluded.event_port,
               event_token = excluded.event_token",
            params![
                worker_id,
                pid as i64,
                now,
                expires_at,
                event_port.map(i64::from),
                event_token,
            ],
        )?;
        bump_studio_rev_in_tx(&tx)?;

        tx.commit()?;
        Ok((true, fenced))
    }

    pub fn set_lease_stream_endpoint(
        &mut self,
        worker_id: &str,
        event_port: Option<u16>,
        event_token: Option<&str>,
    ) -> Result<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE worker_lease SET event_port = ?1, event_token = ?2 WHERE id = 1 AND worker_id = ?3",
            params![event_port.map(i64::from), event_token, worker_id],
        )?;
        if updated > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(updated > 0)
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

    pub fn release_lease(&mut self, worker_id: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = tx.execute(
            "DELETE FROM worker_lease WHERE id = 1 AND worker_id = ?1",
            params![worker_id],
        )?;
        if deleted > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn release_lease_if_idle(&mut self, worker_id: &str) -> Result<bool> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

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
            let (promoted, demoted) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
            if promoted > 0 || demoted > 0 {
                bump_studio_rev_in_tx(&tx)?;
            }
            let failed_unknown = tx.execute(
                "UPDATE jobs
                 SET status = 'failed',
                     error_code = 'UNSUPPORTED_BACKEND',
                     error_message = 'job backend is not handled by any active worker lane',
                     updated_at = ?1
                 WHERE status = 'queued' AND backend NOT IN ('novelai', 'comfyui')",
                params![now],
            )?;
            if failed_unknown > 0 {
                bump_studio_rev_in_tx(&tx)?;
            }
            let has_queued: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM jobs WHERE status = 'queued' AND backend IN ('novelai', 'comfyui') LIMIT 1",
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
        bump_studio_rev_in_tx(&tx)?;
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
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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

    #[cfg(test)]
    pub fn force_expire_lease_for_test(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE worker_lease SET expires_at = 1 WHERE id = 1",
            [],
        )?;
        Ok(())
    }
}
