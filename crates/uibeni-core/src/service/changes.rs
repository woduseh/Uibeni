use crate::{
    error::Result,
    export::{
        compute_export_input_hash, normalize_target_ledger_key, output_ledger_key,
        resolve_target_dir,
    },
    manifest::StudioManifest,
    planner::ResolvedSlot,
    store::{AtelierStore, CandidateRecord, ExportLedgerEntry, SelectionRecord},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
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
    dir: PathBuf,
    rows: BTreeMap<String, ExportLedgerEntry>,
}

pub(crate) fn load_ledgers(
    ws: &Path,
    manifest: &StudioManifest,
    store: Option<&AtelierStore>,
) -> Result<BTreeMap<String, Ledger>> {
    let mut out = BTreeMap::new();
    for (_, target) in manifest.all_targets() {
        let dir = resolve_target_dir(ws, &target.dir);
        let key = normalize_target_ledger_key(&dir);
        if out.contains_key(&key) {
            continue;
        }
        let rows = if let Some(store) = store {
            crate::export::index_ledger(&store.load_export_ledger(&key)?)
        } else {
            BTreeMap::new()
        };
        out.insert(key, Ledger { dir, rows });
    }
    Ok(out)
}

pub(crate) struct ChangeIndex<'a> {
    ws: &'a Path,
    manifest: &'a StudioManifest,
    ledgers: &'a BTreeMap<String, Ledger>,
    previously_exported: BTreeSet<&'a str>,
    candidates: BTreeMap<&'a str, &'a CandidateRecord>,
    selections: &'a BTreeMap<String, SelectionRecord>,
}

impl<'a> ChangeIndex<'a> {
    pub fn new(
        ws: &'a Path,
        manifest: &'a StudioManifest,
        ledgers: &'a BTreeMap<String, Ledger>,
        selections: &'a BTreeMap<String, SelectionRecord>,
        candidates: &'a BTreeMap<String, Vec<CandidateRecord>>,
    ) -> Self {
        Self {
            ws,
            manifest,
            ledgers,
            selections,
            previously_exported: ledgers
                .values()
                .flat_map(|l| l.rows.values().map(|row| row.slot_id.as_str()))
                .collect(),
            candidates: candidates
                .values()
                .flatten()
                .map(|c| (c.id.as_str(), c))
                .collect(),
        }
    }

    pub fn publish_state(&self, slot: &ResolvedSlot) -> Result<Option<PublishState>> {
        if !slot.export {
            return Ok(None);
        }
        let Some((_, target)) = self.manifest.resolve_target(slot.target.as_deref()) else {
            return Ok(Some(PublishState::Unknown));
        };
        let dir = resolve_target_dir(self.ws, &target.dir);
        let key = normalize_target_ledger_key(&dir);
        let Some(ledger) = self.ledgers.get(&key) else {
            return Ok(Some(PublishState::Unknown));
        };
        let Some(row) = ledger.rows.get(&output_ledger_key(&slot.output_rel_path)) else {
            return Ok(Some(
                if self.previously_exported.contains(slot.id.as_str()) {
                    PublishState::Changed
                } else if ledger.dir.join(&slot.output_rel_path).is_file() {
                    PublishState::Unknown
                } else {
                    PublishState::Unpublished
                },
            ));
        };
        let selection = self.selections.get(&slot.id);
        let Some(cid) = selection.and_then(|s| s.state.candidate_id()) else {
            return Ok(Some(PublishState::Changed));
        };
        let Some(cand) = self.candidates.get(cid) else {
            return Ok(Some(PublishState::Unknown));
        };
        let current_hash = compute_export_input_hash(
            &cand.sha256,
            selection.and_then(|s| s.crop.as_ref()),
            slot.max_dimension.or(target.max_dimension),
            &slot.output_rel_path,
            slot.export_format.as_ref().unwrap_or(&target.format),
        )?;
        Ok(Some(
            if row.slot_id == slot.id && row.candidate_id == cid && row.input_hash == current_hash {
                PublishState::Current
            } else {
                PublishState::Changed
            },
        ))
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
