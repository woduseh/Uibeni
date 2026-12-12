use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    profile::ImageBindingRef,
    store::{AtelierStore, JobRecord},
};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

pub(super) struct ImageInput {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: Vec<u8>,
    anchor_candidate: Option<String>,
}

pub(super) struct JobInputs<'a> {
    store: &'a AtelierStore,
    job: &'a JobRecord,
    images: Vec<(ImageBindingRef, ImageInput)>,
}

impl<'a> JobInputs<'a> {
    pub fn new(store: &'a AtelierStore, job: &'a JobRecord) -> Self {
        Self {
            store,
            job,
            images: Vec::new(),
        }
    }

    pub fn verify(
        &mut self,
        estimated_anlas: u32,
        compute_hash: impl FnOnce(&mut Self) -> Result<String>,
    ) -> Result<()> {
        if estimated_anlas > self.job.estimated_anlas {
            return Err(UibeniError::Backend {
                backend: "worker",
                code: "JOB_BUDGET_CHANGED".into(),
                message: format!(
                    "estimate increased from {} to {} Anlas since enqueue; review and enqueue again",
                    self.job.estimated_anlas, estimated_anlas
                ),
                uncertain: false,
            });
        }
        if let Some(expected) = &self.job.input_hash {
            if compute_hash(self)? != *expected {
                return Err(UibeniError::Backend {
                    backend: "worker",
                    code: "JOB_INPUT_CHANGED".into(),
                    message: "generation inputs changed since enqueue; review and enqueue again"
                        .into(),
                    uncertain: false,
                });
            }
        }
        Ok(())
    }

    pub fn static_sha256(&mut self, rel: &str) -> Result<String> {
        Ok(self
            .image(&ImageBindingRef::ImageFile(rel.to_owned()))?
            .sha256
            .clone())
    }

    // Keep the bytes used to verify the job so later file edits cannot change this request.
    pub fn image(&mut self, source: &ImageBindingRef) -> Result<&ImageInput> {
        if let Some(i) = self.images.iter().position(|(key, _)| key == source) {
            return Ok(&self.images[i].1);
        }
        let (path, expected_sha, anchor_candidate) = match source {
            ImageBindingRef::ImageFile(rel) => (self.store.workspace_dir().join(rel), None, None),
            ImageBindingRef::WinnerSlot(slot_id) => {
                let (cand, path) = self.store.resolve_winner_file(slot_id)?.ok_or_else(|| {
                    UibeniError::Backend {
                        backend: "worker",
                        code: "ANCHOR_NOT_READY".into(),
                        message: format!("anchor slot '{slot_id}' has no selected winner yet"),
                        uncertain: false,
                    }
                })?;
                (path, Some(cand.sha256), Some(cand.id))
            }
            ImageBindingRef::ParentCandidate => {
                let parent_id = self.job.parent_candidate_id.as_deref().ok_or_else(|| {
                    UibeniError::Binding(format!(
                        "job '{}' uses @candidate binding but has no parent_candidate_id",
                        self.job.id
                    ))
                })?;
                let cand = self.store.get_candidate(parent_id)?.ok_or_else(|| {
                    UibeniError::NotFound(format!("parent candidate '{parent_id}' not found"))
                })?;
                (
                    self.store.runtime_dir().join(cand.file_rel_path),
                    Some(cand.sha256),
                    None,
                )
            }
        };
        let bytes = fs::read(&path).map_err(|err| {
            UibeniError::Binding(format!("could not read image '{}': {err}", path.display()))
        })?;
        let sha256 = sha256_hex(&bytes);
        if expected_sha.is_some_and(|expected| expected != sha256) {
            return Err(UibeniError::Backend {
                backend: "worker",
                code: "JOB_INPUT_CHANGED".into(),
                message: format!(
                    "candidate file '{}' differs from its recorded hash",
                    path.display()
                ),
                uncertain: false,
            });
        }
        let idx = self.images.len();
        self.images.push((
            source.clone(),
            ImageInput {
                path,
                sha256,
                bytes,
                anchor_candidate,
            },
        ));
        Ok(&self.images[idx].1)
    }

    pub fn into_anchors(self) -> Vec<Value> {
        self.images.into_iter().filter_map(|(source, image)| {
            if let ImageBindingRef::WinnerSlot(slot_id) = source {
                Some(json!({"slot_id": slot_id, "candidate_id": image.anchor_candidate, "sha256": image.sha256}))
            } else {
                None
            }
        }).collect()
    }
}
