use super::{
    bump_studio_rev_in_tx, get_candidate_in_tx, get_selection_in_tx, insert_candidate_in_tx,
    jobs::{enqueue_batch_in_tx, reconcile_waiting_and_queued_in_tx},
    list_active_candidates_in_tx, now_epoch_ms, resolve_badge_from_active, row_to_candidate,
    row_to_selection, AtelierStore, CandidateRecord, CropRect, ReviewDecisionTxInput,
    ReviewDecisionTxOutput, SelectionRecord, CANDIDATE_SELECT_COLS,
};
use crate::{
    error::{Result, UibeniError},
    manifest::SelectionState,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

impl AtelierStore {
    pub fn apply_review_decision(
        &mut self,
        input: &ReviewDecisionTxInput,
    ) -> Result<ReviewDecisionTxOutput> {
        let now = now_epoch_ms();
        let actor = if input.by_agent { "agent" } else { "user" };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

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

        let (promoted_waiting_jobs, demoted_queued_jobs) =
            reconcile_waiting_and_queued_in_tx(&tx, now)?;

        if rejected_count > 0
            || staged_count > 0
            || cropped_count > 0
            || promoted_waiting_jobs > 0
            || demoted_queued_jobs > 0
            || !reroll_inserted.is_empty()
        {
            bump_studio_rev_in_tx(&tx)?;
        }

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

    pub fn insert_candidate_standalone(&mut self, candidate: &CandidateRecord) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_candidate_in_tx(&tx, candidate)?;
        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_candidates_and_stage_batch(
        &mut self,
        items: &[(CandidateRecord, bool)],
    ) -> Result<(Vec<(String, SelectionState)>, usize)> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        for (cand, auto_stage) in items {
            if *auto_stage {
                let current = get_selection_in_tx(&tx, &cand.slot_id)?;
                if !current.state.can_agent_update() {
                    return Err(UibeniError::SlotLocked(cand.slot_id.clone()));
                }
            }
        }

        let mut results = Vec::with_capacity(items.len());
        let mut any_staged = false;
        for (cand, auto_stage) in items {
            insert_candidate_in_tx(&tx, cand)?;
            if *auto_stage {
                tx.execute(
                    "INSERT INTO selections (slot_id, state, candidate_id, crop_json, updated_by, updated_at)
                     VALUES (?1, 'staged', ?2, NULL, 'agent', ?3)
                     ON CONFLICT(slot_id) DO UPDATE SET
                       state = 'staged',
                       candidate_id = excluded.candidate_id,
                       updated_by = 'agent',
                       updated_at = excluded.updated_at",
                    params![cand.slot_id, cand.id, now],
                )?;
                any_staged = true;
            }
            let active_cands = list_active_candidates_in_tx(&tx, &cand.slot_id)?;
            let badge_num = active_cands
                .iter()
                .position(|c| c.id == cand.id)
                .map(|idx| idx + 1)
                .unwrap_or(active_cands.len());
            let sel = get_selection_in_tx(&tx, &cand.slot_id)?;
            results.push((format!("#{badge_num}"), sel.state));
        }

        let promoted = if any_staged {
            reconcile_waiting_and_queued_in_tx(&tx, now)?.0
        } else {
            0
        };
        if !items.is_empty() {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok((results, promoted))
    }

    pub fn update_candidate_metrics(&mut self, updates: &[(String, u64, f32)]) -> Result<usize> {
        if updates.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = 0usize;
        for (cid, dhash, sharpness) in updates {
            changed += tx.execute(
                "UPDATE candidates SET dhash = ?1, sharpness = ?2 WHERE id = ?3",
                params![*dhash as i64, f64::from(*sharpness), cid],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn list_all_candidates(
        &self,
        include_rejected: bool,
    ) -> Result<BTreeMap<String, Vec<CandidateRecord>>> {
        let sql = if include_rejected {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 ORDER BY slot_id ASC, created_at ASC, id ASC"
            )
        } else {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 WHERE rejected = 0
                 ORDER BY slot_id ASC, created_at ASC, id ASC"
            )
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_candidate)?;
        let mut by_slot: BTreeMap<String, Vec<CandidateRecord>> = BTreeMap::new();
        for row in rows {
            let cand = row?;
            by_slot.entry(cand.slot_id.clone()).or_default().push(cand);
        }
        Ok(by_slot)
    }

    pub fn list_candidates_for_slots(
        &self,
        slot_ids: &[String],
        include_rejected: bool,
    ) -> Result<BTreeMap<String, Vec<CandidateRecord>>> {
        if slot_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut unique: Vec<&str> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for sid in slot_ids {
            if seen.insert(sid.as_str()) {
                unique.push(sid.as_str());
            }
        }
        let placeholders = vec!["?"; unique.len()].join(", ");
        let sql = if include_rejected {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 WHERE slot_id IN ({placeholders})
                 ORDER BY slot_id ASC, created_at ASC, id ASC"
            )
        } else {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 WHERE slot_id IN ({placeholders}) AND rejected = 0
                 ORDER BY slot_id ASC, created_at ASC, id ASC"
            )
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(unique.iter()), row_to_candidate)?;
        let mut by_slot: BTreeMap<String, Vec<CandidateRecord>> = BTreeMap::new();
        for row in rows {
            let cand = row?;
            by_slot.entry(cand.slot_id.clone()).or_default().push(cand);
        }
        Ok(by_slot)
    }

    pub fn get_candidates_by_ids(
        &self,
        ids: &[String],
    ) -> Result<BTreeMap<String, CandidateRecord>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut map = BTreeMap::new();
        for chunk in ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT {CANDIDATE_SELECT_COLS} FROM candidates WHERE id IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), row_to_candidate)?;
            for row in rows {
                let cand = row?;
                map.insert(cand.id.clone(), cand);
            }
        }
        Ok(map)
    }

    pub fn list_rejected_candidates(&self, slot_id: &str) -> Result<Vec<CandidateRecord>> {
        let sql = format!(
            "SELECT {CANDIDATE_SELECT_COLS}
             FROM candidates
             WHERE slot_id = ?1 AND rejected = 1
             ORDER BY created_at DESC, id ASC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![slot_id], row_to_candidate)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn rejected_counts_by_slot(&self) -> Result<BTreeMap<String, usize>> {
        let mut stmt = self
            .conn
            .prepare("SELECT slot_id, COUNT(*) FROM candidates WHERE rejected = 1 GROUP BY slot_id")?;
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

    pub fn list_candidates(
        &self,
        slot_id: &str,
        include_rejected: bool,
    ) -> Result<Vec<CandidateRecord>> {
        let sql = if include_rejected {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 WHERE slot_id = ?1
                 ORDER BY created_at ASC, id ASC"
            )
        } else {
            format!(
                "SELECT {CANDIDATE_SELECT_COLS}
                 FROM candidates
                 WHERE slot_id = ?1 AND rejected = 0
                 ORDER BY created_at ASC, id ASC"
            )
        };
        let mut stmt = self.conn.prepare(&sql)?;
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
        let sql = format!("SELECT {CANDIDATE_SELECT_COLS} FROM candidates WHERE id = ?1");
        let rec = self
            .conn
            .query_row(&sql, params![candidate_id], row_to_candidate)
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
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_selection_in_tx(&tx, slot_id)?;
        if !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        let cand = get_candidate_in_tx(&tx, candidate_id)?.ok_or_else(|| {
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
        let (promoted, _) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        bump_studio_rev_in_tx(&tx)?;
        let updated = get_selection_in_tx(&tx, slot_id)?;
        tx.commit()?;
        Ok((updated, promoted))
    }

    pub fn lock_pick(&mut self, slot_id: &str, candidate_id: &str) -> Result<(SelectionRecord, usize)> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let cand = get_candidate_in_tx(&tx, candidate_id)?.ok_or_else(|| {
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
        let (promoted, _) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        bump_studio_rev_in_tx(&tx)?;
        let updated = get_selection_in_tx(&tx, slot_id)?;
        tx.commit()?;
        Ok((updated, promoted))
    }

    pub fn lock_all_staged(&mut self) -> Result<(Vec<SelectionRecord>, usize)> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let staged_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT slot_id FROM selections WHERE state = 'staged' AND candidate_id IS NOT NULL ORDER BY slot_id ASC",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row?);
            }
            ids
        };
        if staged_ids.is_empty() {
            tx.commit()?;
            return Ok((Vec::new(), 0));
        }

        tx.execute(
            "UPDATE selections
             SET state = 'locked', updated_by = 'user', updated_at = ?1
             WHERE state = 'staged' AND candidate_id IS NOT NULL",
            params![now],
        )?;
        let (promoted, _) = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        bump_studio_rev_in_tx(&tx)?;

        let mut updated = Vec::with_capacity(staged_ids.len());
        for slot_id in staged_ids {
            updated.push(get_selection_in_tx(&tx, &slot_id)?);
        }
        tx.commit()?;
        Ok((updated, promoted))
    }

    pub fn unlock_slot(&mut self, slot_id: &str) -> Result<SelectionRecord> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_selection_in_tx(&tx, slot_id)?;
        match current.state {
            SelectionState::Locked { candidate_id } => {
                tx.execute(
                    "UPDATE selections SET state = 'staged', candidate_id = ?1, updated_by = 'user', updated_at = ?2
                     WHERE slot_id = ?3",
                    params![candidate_id, now, slot_id],
                )?;
                bump_studio_rev_in_tx(&tx)?;
            }
            SelectionState::Empty | SelectionState::Staged { .. } => {}
        }
        let updated = get_selection_in_tx(&tx, slot_id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn clear_staged_for_reroll(&mut self, slot_id: &str) -> Result<()> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_selection_in_tx(&tx, slot_id)?;
        if !current.state.can_agent_update() {
            return Err(UibeniError::SlotLocked(slot_id.to_string()));
        }
        if matches!(current.state, SelectionState::Staged { .. }) {
            tx.execute(
                "UPDATE selections SET state = 'empty', candidate_id = NULL, updated_by = 'agent', updated_at = ?1
                 WHERE slot_id = ?2",
                params![now, slot_id],
            )?;
            let _ = reconcile_waiting_and_queued_in_tx(&tx, now)?;
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reject_candidates(
        &mut self,
        slot_id: &str,
        candidate_ids: &[String],
        by_agent: bool,
    ) -> Result<usize> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_selection_in_tx(&tx, slot_id)?;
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
            let cand = get_candidate_in_tx(&tx, cid)?
                .ok_or_else(|| UibeniError::NotFound(format!("candidate '{cid}' not found")))?;
            if cand.slot_id != slot_id {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' belongs to slot '{}', not '{slot_id}'",
                    cand.slot_id
                )));
            }
        }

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
            let _ = reconcile_waiting_and_queued_in_tx(&tx, now)?;
        }
        if rejected_count > 0 || reset_staged {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(rejected_count)
    }

    pub fn unreject_candidates(
        &mut self,
        slot_id: &str,
        candidate_ids: &[String],
        by_agent: bool,
    ) -> Result<usize> {
        let rt_dir = self.runtime_dir();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if by_agent {
            let current = get_selection_in_tx(&tx, slot_id)?;
            if !current.state.can_agent_update() {
                return Err(UibeniError::SlotLocked(slot_id.to_string()));
            }
        }

        for cid in candidate_ids {
            let cand = get_candidate_in_tx(&tx, cid)?
                .ok_or_else(|| UibeniError::NotFound(format!("candidate '{cid}' not found")))?;
            if cand.slot_id != slot_id {
                return Err(UibeniError::Manifest(format!(
                    "candidate '{cid}' belongs to slot '{}', not '{slot_id}'",
                    cand.slot_id
                )));
            }
            if !rt_dir.join(&cand.file_rel_path).is_file() {
                return Err(UibeniError::NotFound(format!(
                    "candidate '{cid}' image file '{}' is missing on disk and cannot be restored",
                    cand.file_rel_path
                )));
            }
        }

        let mut restored_count = 0usize;
        for cid in candidate_ids {
            restored_count += tx.execute(
                "UPDATE candidates SET rejected = 0 WHERE id = ?1 AND slot_id = ?2 AND rejected = 1",
                params![cid, slot_id],
            )?;
        }
        if restored_count > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(restored_count)
    }

    pub fn set_slot_crop(
        &mut self,
        slot_id: &str,
        crop: Option<CropRect>,
        by_agent: bool,
    ) -> Result<SelectionRecord> {
        let mut results = self.set_slot_crop_batch(&[slot_id.to_string()], crop, by_agent)?;
        Ok(results.remove(0))
    }

    pub fn set_slot_crop_batch(
        &mut self,
        slot_ids: &[String],
        crop: Option<CropRect>,
        by_agent: bool,
    ) -> Result<Vec<SelectionRecord>> {
        if let Some(ref rect) = crop {
            rect.validate()?;
        }
        if slot_ids.is_empty() {
            return Ok(Vec::new());
        }
        let crop_json = crop.as_ref().map(serde_json::to_string).transpose()?;
        let now = now_epoch_ms();
        let actor = if by_agent { "agent" } else { "user" };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut currents = Vec::with_capacity(slot_ids.len());
        for slot_id in slot_ids {
            let current = get_selection_in_tx(&tx, slot_id)?;
            if by_agent && !current.state.can_agent_update() {
                return Err(UibeniError::SlotLocked(slot_id.clone()));
            }
            currents.push((slot_id.as_str(), current));
        }

        let mut updated = Vec::with_capacity(slot_ids.len());
        for (slot_id, current) in currents {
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
            updated.push(get_selection_in_tx(&tx, slot_id)?);
        }

        bump_studio_rev_in_tx(&tx)?;
        tx.commit()?;
        Ok(updated)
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
                    c.sha256, c.width, c.height, c.seed, c.rejected, c.meta_json, c.created_at,
                    c.dhash, c.sharpness, c.stage, c.parent_candidate_id, c.generation_hop, c.recipe_json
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

    pub fn delete_unreferenced_rejected_candidates(
        &mut self,
        candidate_ids: &[String],
    ) -> Result<usize> {
        if candidate_ids.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut deleted = 0usize;
        for cid in candidate_ids {
            deleted += tx.execute(
                "DELETE FROM candidates
                 WHERE id = ?1
                   AND rejected = 1
                   AND NOT EXISTS (SELECT 1 FROM selections s WHERE s.candidate_id = candidates.id)",
                params![cid],
            )?;
        }
        if deleted > 0 {
            bump_studio_rev_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(deleted)
    }
}
