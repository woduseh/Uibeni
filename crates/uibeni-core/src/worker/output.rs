use crate::{
    comfyui::{sha256_hex, ComfyImageOutput},
    error::{Result, UibeniError},
    imgops::{ensure_thumbnail_and_metrics_from_bytes, ensure_thumbnail_and_metrics_from_image},
    manifest::validate_identifier,
    novelai::NovelAiImageOutput,
    store::{now_epoch_ms, AtelierStore, CandidateRecord, JobRecord},
    write_atomic,
};
use image::DynamicImage;
use rayon::prelude::*;
use serde_json::{json, Value};
use std::path::Path;

struct OutputImage<'a> {
    bytes: &'a [u8],
    ext: &'a str,
    width: u32,
    height: u32,
    decoded: Option<&'a DynamicImage>,
    seed: u64,
    meta: Value,
    recipe: Option<Value>,
}

fn persist_original(
    runtime: &Path,
    job: &JobRecord,
    image: OutputImage<'_>,
    created_at: i64,
) -> Result<CandidateRecord> {
    // A result can outlive a failed database transaction. Its filename retains the job ID.
    validate_identifier(&job.id)?;
    let candidate_id = format!(
        "cand_{}_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12],
        job.id
    );
    let file_rel_path = format!("candidates/{}/{candidate_id}.{}", job.slot_id, image.ext);
    write_atomic(&runtime.join(&file_rel_path), image.bytes).map_err(|err| {
        UibeniError::Backend {
            backend: "worker",
            code: "RESULT_WRITE_FAILED".into(),
            message: format!("image received but could not write .uibeni/{file_rel_path}: {err}"),
            uncertain: true,
        }
    })?;
    let sha = sha256_hex(image.bytes);
    let (dhash, sharpness) = if let Some(decoded) = image.decoded {
        match ensure_thumbnail_and_metrics_from_image(runtime, &sha, decoded) {
            Ok((_, dh, sh)) => (Some(dh), Some(sh)),
            Err(_) => (None, None),
        }
    } else {
        match ensure_thumbnail_and_metrics_from_bytes(runtime, &sha, image.bytes) {
            Ok((_, dh, sh)) => (Some(dh), Some(sh)),
            Err(_) => (None, None),
        }
    };
    Ok(CandidateRecord {
        id: candidate_id,
        slot_id: job.slot_id.clone(),
        job_id: Some(job.id.clone()),
        backend: job.backend.clone(),
        profile_path: job.profile_path.clone(),
        file_rel_path,
        sha256: sha,
        width: image.width,
        height: image.height,
        seed: image.seed,
        rejected: false,
        meta: image.meta,
        created_at,
        dhash,
        sharpness,
        stage: job.stage.clone(),
        parent_candidate_id: job.parent_candidate_id.clone(),
        generation_hop: 0,
        recipe: image.recipe,
    })
}

fn register_outputs(
    store: &mut AtelierStore,
    job: &JobRecord,
    records: &[CandidateRecord],
    from_uncertain: bool,
) -> Result<()> {
    let result = if from_uncertain {
        store.recover_job_with_candidates(&job.id, records)
    } else {
        store.complete_job_with_candidates(&job.id, records)
    };
    result.map_err(|err| {
        let paths = records
            .iter()
            .map(|r| r.file_rel_path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        UibeniError::Backend {
            backend: "worker",
            code: "RESULT_UNREGISTERED".into(),
            message: format!(
                "saved original(s) under .uibeni: {paths}; registration failed: {err}"
            ),
            uncertain: true,
        }
    })
}

pub(super) fn save_novelai_output(
    store: &mut AtelierStore,
    job: &JobRecord,
    output: &NovelAiImageOutput,
    meta: Value,
    recipe: Value,
) -> Result<()> {
    let image = OutputImage {
        bytes: &output.bytes,
        ext: &output.ext,
        width: output.width,
        height: output.height,
        decoded: Some(&output.decoded),
        seed: job.seed,
        meta,
        recipe: Some(recipe),
    };
    let record = persist_original(&store.runtime_dir(), job, image, now_epoch_ms())?;
    register_outputs(store, job, &[record], false)
}

pub(crate) fn save_comfy_outputs_and_complete(
    store: &mut AtelierStore,
    job: &JobRecord,
    images: &[ComfyImageOutput],
    workflow_rel_path: Option<&str>,
    prompt_id: &str,
    recipe: Option<&Value>,
    from_uncertain: bool,
) -> Result<()> {
    let rt_dir = store.runtime_dir();
    let base_ts = now_epoch_ms();
    let process_one = |(idx, img): (usize, &ComfyImageOutput)| -> Result<CandidateRecord> {
        let seed = job.seed.saturating_add(idx as u64);
        let mut meta = json!({
            "backend": "comfyui",
            "prompt_id": prompt_id,
            "remote_filename": img.filename,
            "seed": seed,
            "batch_index": idx,
            "batch_size": images.len(),
            "stage": job.stage,
            "parent_candidate_id": job.parent_candidate_id,
        });
        if let Some(wf) = workflow_rel_path {
            meta["workflow"] = Value::String(wf.to_string());
        }
        if from_uncertain {
            meta["recovered"] = Value::Bool(true);
        }
        let mut recipe = recipe.cloned();
        if let Some(Value::Object(obj)) = &mut recipe {
            obj.insert("seed".into(), json!(seed));
            obj.insert("batch_index".into(), json!(idx));
        }
        let image = OutputImage {
            bytes: &img.bytes,
            ext: &img.ext,
            width: img.width,
            height: img.height,
            decoded: img.decoded.as_ref(),
            seed,
            meta,
            recipe,
        };
        persist_original(&rt_dir, job, image, base_ts + idx as i64)
    };
    let results: Vec<_> = if images.len() > 1 {
        images.par_iter().enumerate().map(process_one).collect()
    } else {
        images.iter().enumerate().map(process_one).collect()
    };
    let records = results.into_iter().collect::<Result<Vec<_>>>()?;
    register_outputs(store, job, &records, from_uncertain)
}
