use crate::{
    error::Result,
    export::{
        compute_export_input_hash, normalize_target_ledger_key, output_ledger_key,
        resolve_target_dir,
    },
    manifest::ExportTarget,
    planner::ResolvedSlot,
    store::{AtelierStore, CandidateRecord, ExportLedgerEntry, SelectionRecord},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PublishState {
    Unpublished,
    Current,
    Changed,
    Unknown,
}

#[derive(Default)]
pub(crate) struct Ledger {
    dir: std::path::PathBuf,
    rows: BTreeMap<String, ExportLedgerEntry>,
}

pub(crate) fn load_ledger(
    ws: &Path,
    target: Option<&ExportTarget>,
    store: Option<&AtelierStore>,
) -> Result<Ledger> {
    let Some(target) = target else {
        return Ok(Ledger::default());
    };
    let dir = resolve_target_dir(ws, &target.uifumi_bot_dir);
    let rows = if let Some(store) = store {
        crate::export::index_ledger(&store.load_export_ledger(&normalize_target_ledger_key(&dir))?)
    } else {
        BTreeMap::new()
    };
    Ok(Ledger { dir, rows })
}

pub(crate) struct ChangeIndex<'a> {
    target: Option<&'a ExportTarget>,
    ledger: &'a Ledger,
    previously_exported: BTreeSet<&'a str>,
    candidates: BTreeMap<&'a str, &'a CandidateRecord>,
    selections: &'a BTreeMap<String, SelectionRecord>,
}

impl<'a> ChangeIndex<'a> {
    pub fn new(
        target: Option<&'a ExportTarget>,
        ledger: &'a Ledger,
        selections: &'a BTreeMap<String, SelectionRecord>,
        candidates: &'a BTreeMap<String, Vec<CandidateRecord>>,
    ) -> Self {
        Self {
            target,
            ledger,
            selections,
            previously_exported: ledger
                .rows
                .values()
                .map(|row| row.slot_id.as_str())
                .collect(),
            candidates: candidates
                .values()
                .flatten()
                .map(|c| (c.id.as_str(), c))
                .collect(),
        }
    }

    pub fn publish_state(&self, slot: &ResolvedSlot) -> Result<PublishState> {
        let Some(target) = self.target else {
            return Ok(PublishState::Unknown);
        };
        let Some(row) = self
            .ledger
            .rows
            .get(&output_ledger_key(&slot.output_rel_path))
        else {
            return Ok(if self.previously_exported.contains(slot.id.as_str()) {
                PublishState::Changed
            } else if self.ledger.dir.join(&slot.output_rel_path).is_file() {
                PublishState::Unknown
            } else {
                PublishState::Unpublished
            });
        };
        let selection = self.selections.get(&slot.id);
        let Some(cid) = selection.and_then(|s| s.state.candidate_id()) else {
            return Ok(PublishState::Changed);
        };
        let Some(cand) = self.candidates.get(cid) else {
            return Ok(PublishState::Unknown);
        };
        let current_hash = compute_export_input_hash(
            &cand.sha256,
            selection.and_then(|s| s.crop.as_ref()),
            slot.max_dimension.or(target.max_dimension),
            &slot.output_rel_path,
            slot.export_format.as_ref().unwrap_or(&target.format),
        )?;
        Ok(
            if row.slot_id == slot.id && row.candidate_id == cid && row.input_hash == current_hash {
                PublishState::Current
            } else {
                PublishState::Changed
            },
        )
    }

    pub fn anchor_changed(&self, slot_id: &str) -> Option<bool> {
        let mut current = self.selections.get(slot_id)?.state.candidate_id();
        let mut seen = BTreeSet::new();
        let mut compared = false;
        while let Some(cand) = current.and_then(|id| self.candidates.get(id)) {
            if !seen.insert(&cand.id) {
                break;
            }
            if let Some(inputs) = cand
                .recipe
                .as_ref()
                .and_then(|r| r.get("anchor_inputs"))
                .and_then(|v| v.as_array())
            {
                for input in inputs {
                    let id = input.get("slot_id")?.as_str()?;
                    let sha = input.get("sha256")?.as_str()?;
                    let winner = self
                        .selections
                        .get(id)
                        .and_then(|s| s.state.candidate_id())
                        .and_then(|cid| self.candidates.get(cid));
                    if !winner.is_some_and(|w| w.sha256 == sha) {
                        return Some(true);
                    }
                    compared = true;
                }
            }
            current = cand.parent_candidate_id.as_deref();
        }
        compared.then_some(false)
    }
}
