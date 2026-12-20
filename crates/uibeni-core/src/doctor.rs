//! Read-only checks of the local originals, selection history and published assets.
use crate::{
    error::Result,
    export::{
        normalize_target_ledger_key, output_ledger_key, resolve_target_dir,
        validate_export_output_path, AtelierLockfile, LOCKFILE_FILENAME,
    },
    from_yaml_str,
    manifest::{load_manifest, sanitize_workspace_rel_path},
    planner::resolve_slot_plan,
    store::{runtime_dir, AtelierStore},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io,
    path::Path,
};

#[derive(Default, Debug, Serialize)]
pub struct DoctorReport {
    pub slots: usize,
    pub candidates: usize,
    pub selections: usize,
    pub verified_outputs: usize,
    pub unverified_outputs: usize,
    pub unscoped_ledger_entries: usize,
    pub unregistered_originals: Vec<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

fn file_hash(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn check_hash(path: &Path, expected: &str, errors: &mut Vec<String>) -> bool {
    match file_hash(path) {
        Ok(actual) if actual == expected => return true,
        Ok(_) => errors.push(format!("SHA-256 불일치 · {}", path.display())),
        Err(e) => errors.push(format!("파일 확인 실패 · {} ({e})", path.display())),
    }
    false
}

fn check_originals(root: &Path, known: &BTreeSet<String>, report: &mut DoctorReport) -> Result<()> {
    let dir = root.join("candidates");
    if !dir.is_dir() {
        return Ok(());
    }
    for slot in fs::read_dir(&dir)? {
        let slot = slot?;
        if !slot.file_type()?.is_dir() {
            continue;
        }
        for file in fs::read_dir(slot.path())? {
            let file = file?;
            if !file.file_type()?.is_file() {
                continue;
            }
            let path = file.path();
            let ext = path
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .expect("inside candidates directory")
                .to_string_lossy()
                .replace('\\', "/");
            if !known.contains(&rel) {
                report.unregistered_originals.push(rel);
            }
        }
    }
    report.unregistered_originals.sort();
    Ok(())
}

pub fn inspect_workspace(ws: &Path) -> Result<DoctorReport> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;
    let ids: BTreeSet<_> = plan.slots.iter().map(|s| s.id.as_str()).collect();
    let mut report = DoctorReport {
        slots: ids.len(),
        ..Default::default()
    };
    let rt = runtime_dir(ws);
    let db = crate::store::queue_db_path(ws);
    let store = if db.is_file() && db.metadata()?.len() == 0 {
        report
            .errors
            .push("queue.db가 비어 있어요. 기존 원본과 백업을 확인하세요.".into());
        None
    } else {
        AtelierStore::open_read_only(ws)?
    };
    let mut known = BTreeSet::new();
    let mut candidates = BTreeMap::new();
    let mut outputs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut target_dirs_by_key = BTreeMap::new();
    for (_, spec) in manifest.all_targets() {
        let dir = resolve_target_dir(ws, &spec.dir);
        let key = normalize_target_ledger_key(&dir);
        target_dirs_by_key.entry(key).or_insert(dir);
    }

    if let Some(store) = store.as_ref() {
        store.quick_check()?;
        report.unscoped_ledger_entries = store.unscoped_export_count()?;
        for cand in store.list_all_candidates(true)?.into_values().flatten() {
            let rel = sanitize_workspace_rel_path(&cand.file_rel_path)?;
            if !rel.starts_with("candidates/") {
                report
                    .errors
                    .push(format!("원본 경로가 잘못되었어요 · {rel}"));
                continue;
            }
            check_hash(&rt.join(&rel), &cand.sha256, &mut report.errors);
            known.insert(rel);
            candidates.insert(cand.id, (cand.slot_id, cand.sha256, cand.rejected));
        }
        report.candidates = candidates.len();
        for (slot, sel) in store.list_selections()? {
            let Some(cid) = sel.state.candidate_id() else {
                continue;
            };
            report.selections += 1;
            if !ids.contains(slot.as_str()) {
                report
                    .warnings
                    .push(format!("현재 매니페스트에 없는 선정 기록 · {slot}"));
            }
            if !matches!(candidates.get(cid), Some((owner, _, false)) if owner == &slot) {
                report.errors.push(format!(
                    "선정 기록과 후보가 일치하지 않아요 · {slot} / {cid}"
                ));
            }
        }
        for (key, dir) in &target_dirs_by_key {
            for row in store.load_export_ledger(key)?.into_values() {
                let rel = validate_export_output_path(&row.output_rel_path)?;
                let path = dir.join(&rel);
                outputs.insert((key.clone(), output_ledger_key(&rel)));
                if let Some(hash) = row.output_sha256 {
                    if check_hash(&path, &hash, &mut report.errors) {
                        report.verified_outputs += 1;
                    }
                } else {
                    report.unverified_outputs += 1;
                    if !path.is_file() {
                        report.errors.push(format!("배포 파일 누락 · {rel}"));
                    } else if path.metadata()?.len() != row.bytes as u64 {
                        report
                            .warnings
                            .push(format!("이전 배포 기록과 파일 크기가 달라요 · {rel}"));
                    }
                }
            }
        }
    }
    check_originals(&rt, &known, &mut report)?;
    let lock = ws.join(LOCKFILE_FILENAME);
    if lock.try_exists()? {
        match from_yaml_str::<AtelierLockfile>(&fs::read_to_string(&lock)?) {
            Ok(doc) => {
                if doc.version != 1 {
                    report
                        .errors
                        .push(format!("지원하지 않는 배포 기록 버전 {}", doc.version));
                }
                for (slot, item) in doc.slots {
                    if !matches!(candidates.get(&item.candidate_id), Some((owner, sha, _)) if owner == &slot && sha == &item.sha256)
                    {
                        report.warnings.push(format!(
                            "배포 시점 원본을 확인할 수 없어요 · {slot} / {}",
                            item.candidate_id
                        ));
                    }
                    let rel = validate_export_output_path(&item.output_rel_path)?;
                    if let Some((_, spec)) = manifest.resolve_target(item.target.as_deref()) {
                        let dir = resolve_target_dir(ws, &spec.dir);
                        let key = normalize_target_ledger_key(&dir);
                        if outputs.insert((key, output_ledger_key(&rel))) {
                            report.unverified_outputs += 1;
                            if !dir.join(&rel).is_file() {
                                report.warnings.push(format!(
                                    "현재 대상에서 이전 배포 파일을 찾지 못했어요 · {rel}"
                                ));
                            }
                        }
                    }
                }
            }
            Err(e) => report
                .errors
                .push(format!("{LOCKFILE_FILENAME} 해석 실패 · {e}")),
        }
    }
    Ok(report)
}
