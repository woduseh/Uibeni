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
use serde_json::Value;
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

struct Ledger {
    dir: PathBuf,
    rows: BTreeMap<String, ExportLedgerEntry>,
}

#[derive(Default)]
pub(crate) struct Ledgers {
    // Distinct manifest entries can refer to the same canonical export directory.
    key_by_dir: BTreeMap<String, String>,
    by_key: BTreeMap<String, Ledger>,
}

impl Ledgers {
    pub fn new(ws: &Path, manifest: &StudioManifest) -> Self {
        let mut out = Self::default();
        for (_, target) in manifest.all_targets() {
            let dir = resolve_target_dir(ws, &target.dir);
            let key = normalize_target_ledger_key(&dir);
            out.key_by_dir.insert(target.dir.clone(), key.clone());
            out.by_key.entry(key).or_insert_with(|| Ledger {
                dir,
                rows: BTreeMap::new(),
            });
        }
        out
    }

    pub fn load(&mut self, store: &AtelierStore) -> Result<()> {
        for (key, ledger) in &mut self.by_key {
            ledger.rows = crate::export::index_ledger(&store.load_export_ledger(key)?);
        }
        Ok(())
    }
}

pub(crate) struct ChangeIndex<'a> {
    manifest: &'a StudioManifest,
    ledgers: &'a Ledgers,
    previously_exported: BTreeSet<&'a str>,
    candidates: BTreeMap<&'a str, &'a CandidateRecord>,
    selections: &'a BTreeMap<String, SelectionRecord>,
}

pub(super) fn anchor_inputs(candidate: &CandidateRecord) -> &[Value] {
    candidate
        .recipe
        .as_ref()
        .and_then(|recipe| recipe.get("anchor_inputs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

impl<'a> ChangeIndex<'a> {
    pub fn new(
        manifest: &'a StudioManifest,
        ledgers: &'a Ledgers,
        selections: &'a BTreeMap<String, SelectionRecord>,
        candidates: &'a BTreeMap<String, Vec<CandidateRecord>>,
    ) -> Self {
        Self {
            manifest,
            ledgers,
            selections,
            previously_exported: ledgers
                .by_key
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
        let Some(ledger) = self
            .ledgers
            .key_by_dir
            .get(&target.dir)
            .and_then(|key| self.ledgers.by_key.get(key))
        else {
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
            for input in anchor_inputs(cand) {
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
            current = cand.parent_candidate_id.as_deref();
        }
        compared.then_some(false)
    }
}
