use super::{
    parse_image_binding_ref,
    prompt::{
        extract_and_apply_inline_negatives, lint_prompt_pair, render_slot_template,
        PromptLintWarning,
    },
    ImageBindingRef, NovelAiProfile, ResolvedNovelAiCharacter, ResolvedNovelAiImg2Img,
    ResolvedNovelAiRef, ResolvedNovelAiSpec, NOVELAI_FREE_MAX_PIXELS, NOVELAI_FREE_MAX_STEPS,
    NOVELAI_MAX_CHARACTERS, NOVELAI_MEDIUM_EFFORT_MODEL, NOVELAI_REFERENCE_ANLAS,
    NOVELAI_V45_MAX_REF_STRENGTH, NOVELAI_V5_MAX_CHARACTERS, NOVELAI_V5_MAX_REF_STRENGTH,
    NOVELAI_VARIETY_BASE_SIGMA, NOVELAI_VARIETY_SIGMA_1MP,
};
use crate::{
    error::{Result, UibeniError},
    planner::ResolvedSlot,
    store::JobParamsOverride,
};

pub fn novelai_major_version(model: &str) -> Option<u32> {
    let rest = model.trim().strip_prefix("nai-diffusion-")?;
    let major_part = rest.split('-').next().unwrap_or("");
    major_part.parse::<u32>().ok()
}

pub fn novelai_max_characters(model: &str) -> usize {
    if novelai_major_version(model).is_some_and(|major| major >= 5) {
        NOVELAI_V5_MAX_CHARACTERS
    } else {
        NOVELAI_MAX_CHARACTERS
    }
}

pub fn novelai_is_v5_precise_reference_model(model: &str) -> bool {
    novelai_major_version(model.trim()).is_some_and(|major| major >= 5)
}

pub fn novelai_supports_precise_reference(model: &str) -> bool {
    let trimmed = model.trim();
    trimmed.starts_with("nai-diffusion-4-5") || novelai_is_v5_precise_reference_model(trimmed)
}

pub fn novelai_is_medium_effort(model: &str, effort: Option<&str>) -> bool {
    let trimmed = model.trim();
    trimmed == NOVELAI_MEDIUM_EFFORT_MODEL
        || trimmed.ends_with("-medium")
        || trimmed.ends_with("-medium-effort")
        || (novelai_major_version(trimmed).is_some_and(|major| major >= 5)
            && effort == Some("medium"))
}

pub fn novelai_effective_model(model: &str, effort: Option<&str>) -> String {
    let trimmed = model.trim();
    if effort == Some("medium")
        && novelai_major_version(trimmed).is_some_and(|major| major >= 5)
        && !trimmed.ends_with("-medium")
        && !trimmed.ends_with("-medium-effort")
    {
        format!("{trimmed}-medium")
    } else {
        trimmed.to_string()
    }
}

pub fn novelai_variety_sigma(width: u32, height: u32) -> f64 {
    let area = (u64::from(width) * u64::from(height)).max(64 * 64);
    if area == 1024 * 1024 {
        return NOVELAI_VARIETY_SIGMA_1MP;
    }
    let raw = NOVELAI_VARIETY_BASE_SIGMA * ((area as f64) / (832.0 * 1216.0)).sqrt();
    (raw * 1e12).round() / 1e12
}

pub fn resolve_novelai_reference_caption(
    model: &str,
    raw_description: &str,
    prefer_same_outfit: Option<bool>,
) -> Result<String> {
    let trimmed = raw_description.trim();
    if trimmed.is_empty() {
        return Err(UibeniError::Profile(
            "reference description cannot be empty".to_string(),
        ));
    }
    if novelai_is_v5_precise_reference_model(model) {
        let mapped = match trimmed {
            "outfit" | "costume" => "costume",
            "character" => {
                if prefer_same_outfit == Some(true) {
                    "character_mainoutfit"
                } else {
                    "character"
                }
            }
            "character&style" => {
                if prefer_same_outfit == Some(false) {
                    "character&style_anyoutfit"
                } else {
                    "character&style"
                }
            }
            other => other,
        };
        return Ok(mapped.to_string());
    }
    if matches!(
        trimmed,
        "outfit" | "costume" | "character_mainoutfit" | "character&style_anyoutfit"
    ) {
        return Err(UibeniError::Profile(format!(
            "V5 Precise Reference type '{trimmed}' requires NovelAI V5 Full or Curated, got '{model}'"
        )));
    }
    if prefer_same_outfit.is_some() {
        return Err(UibeniError::Profile(format!(
            "prefer_same_outfit requires NovelAI V5 Full or Curated, got '{model}'"
        )));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_novelai_profile(nai: &NovelAiProfile) -> Result<()> {
    if nai.model.trim().is_empty()
        || !nai.model.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
    {
        return Err(UibeniError::Profile(format!(
            "invalid NovelAI model '{}'",
            nai.model
        )));
    }
    if !(64..=4096).contains(&nai.width) || !nai.width.is_multiple_of(64) {
        return Err(UibeniError::Profile(format!(
            "NovelAI width must be 64..=4096 and a multiple of 64, got {}",
            nai.width
        )));
    }
    if !(64..=4096).contains(&nai.height) || !nai.height.is_multiple_of(64) {
        return Err(UibeniError::Profile(format!(
            "NovelAI height must be 64..=4096 and a multiple of 64, got {}",
            nai.height
        )));
    }
    if !(1..=150).contains(&nai.steps) {
        return Err(UibeniError::Profile(format!(
            "NovelAI steps must be 1..=150, got {}",
            nai.steps
        )));
    }
    if !nai.scale.is_finite() || !(0.0..=30.0).contains(&nai.scale) {
        return Err(UibeniError::Profile(format!(
            "NovelAI scale must be 0.0..=30.0, got {}",
            nai.scale
        )));
    }
    if nai.sampler.trim().is_empty()
        || nai.sampler.len() > 64
        || !nai
            .sampler
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(UibeniError::Profile(format!(
            "invalid NovelAI sampler '{}'",
            nai.sampler
        )));
    }
    if !nai.cfg_rescale.is_finite() || !(0.0..=1.0).contains(&nai.cfg_rescale) {
        return Err(UibeniError::Profile(format!(
            "NovelAI cfg_rescale must be 0.0..=1.0, got {}",
            nai.cfg_rescale
        )));
    }
    if nai.uc_preset > 10 {
        return Err(UibeniError::Profile(format!(
            "NovelAI uc_preset must be 0..=10, got {}",
            nai.uc_preset
        )));
    }
    if let Some(ref effort) = nai.effort {
        let eff = effort.trim();
        if eff.is_empty()
            || eff.len() > 32
            || !eff
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(UibeniError::Profile(format!(
                "invalid NovelAI effort '{}'",
                effort
            )));
        }
        if eff == "medium" && !novelai_major_version(&nai.model).is_some_and(|major| major >= 5) {
            return Err(UibeniError::Profile(format!(
                "NovelAI effort 'medium' requires a NovelAI V5+ model, got '{}'",
                nai.model
            )));
        }
    }
    if nai.jitter_max_ms < nai.jitter_min_ms {
        return Err(UibeniError::Profile(format!(
            "jitter_max_ms ({}) must be >= jitter_min_ms ({})",
            nai.jitter_max_ms, nai.jitter_min_ms
        )));
    }
    let max_characters = novelai_max_characters(&nai.model);
    if nai.characters.len() > max_characters {
        return Err(UibeniError::Profile(format!(
            "NovelAI model '{}' supports at most {max_characters} character prompts, got {}",
            nai.model,
            nai.characters.len()
        )));
    }
    let max_ref_strength = if novelai_is_v5_precise_reference_model(&nai.model) {
        NOVELAI_V5_MAX_REF_STRENGTH
    } else {
        NOVELAI_V45_MAX_REF_STRENGTH
    };
    for r in &nai.reference_images {
        if !r.strength.is_finite() || !(0.0..=max_ref_strength).contains(&r.strength) {
            return Err(UibeniError::Profile(format!(
                "reference strength must be 0.0..={max_ref_strength:.1}, got {}",
                r.strength
            )));
        }
        if !r.secondary_strength.is_finite() || !(0.0..=1.0).contains(&r.secondary_strength) {
            return Err(UibeniError::Profile(format!(
                "reference secondary_strength must be 0.0..=1.0, got {}",
                r.secondary_strength
            )));
        }
        if !r.information_extracted.is_finite() || !(0.0..=1.0).contains(&r.information_extracted) {
            return Err(UibeniError::Profile(format!(
                "reference information_extracted must be 0.0..=1.0, got {}",
                r.information_extracted
            )));
        }
        resolve_novelai_reference_caption(&nai.model, &r.description, r.prefer_same_outfit)?;
        if let Some(ref crop) = r.crop {
            crop.validate().map_err(|_| {
                UibeniError::Profile(format!(
                    "invalid reference crop rect {:?} (expected normalized x, y, w, h in 0..=1 with x+w<=1, y+h<=1)",
                    crop
                ))
            })?;
        }
    }
    if let Some(i2i) = &nai.img2img {
        if !i2i.strength.is_finite() || !(0.01..=0.99).contains(&i2i.strength) {
            return Err(UibeniError::Profile(format!(
                "img2img strength must be 0.01..=0.99, got {}",
                i2i.strength
            )));
        }
        if !i2i.noise.is_finite() || !(0.0..=0.99).contains(&i2i.noise) {
            return Err(UibeniError::Profile(format!(
                "img2img noise must be 0.0..=0.99, got {}",
                i2i.noise
            )));
        }
    }
    Ok(())
}

pub fn estimate_novelai_anlas(
    model: &str,
    width: u32,
    height: u32,
    steps: u32,
    active_references: usize,
) -> Result<u32> {
    if active_references > 0 && !novelai_supports_precise_reference(model) {
        return Err(UibeniError::Profile(format!(
            "Precise Reference (director_reference_images) requires NovelAI V4.5 (Full/Curated) or V5+ (Full/Curated/Medium), got '{model}'"
        )));
    }
    let pixels = u64::from(width) * u64::from(height);
    let base_anlas = if steps <= NOVELAI_FREE_MAX_STEPS && pixels <= NOVELAI_FREE_MAX_PIXELS {
        0
    } else {
        let ratio = (pixels as f64 / NOVELAI_FREE_MAX_PIXELS as f64)
            * (steps as f64 / NOVELAI_FREE_MAX_STEPS as f64);
        (ratio * 20.0).ceil().max(1.0) as u32
    };
    let ref_anlas = (active_references as u32).saturating_mul(NOVELAI_REFERENCE_ANLAS);
    Ok(base_anlas.saturating_add(ref_anlas))
}

pub fn resolve_novelai_spec(
    nai: &NovelAiProfile,
    slot: &ResolvedSlot,
) -> Result<ResolvedNovelAiSpec> {
    let (base_caption, negative_prompt) = extract_and_apply_inline_negatives(
        &render_slot_template(&nai.base_caption, slot)?,
        &render_slot_template(&nai.negative_prompt, slot)?,
    );

    let mut characters = Vec::with_capacity(nai.characters.len());
    for ch in &nai.characters {
        let rendered_prompt = render_slot_template(&ch.prompt, slot)?;
        let is_optional = ch.optional.unwrap_or_else(|| ch.prompt.contains("{{"));
        if rendered_prompt.trim().is_empty() && is_optional {
            continue;
        }
        let rendered_neg = render_slot_template(&ch.negative_prompt, slot)?;
        let (clean_prompt, clean_neg) =
            extract_and_apply_inline_negatives(&rendered_prompt, &rendered_neg);
        if clean_prompt.trim().is_empty() && is_optional {
            continue;
        }
        characters.push(ResolvedNovelAiCharacter {
            prompt: clean_prompt,
            negative_prompt: clean_neg,
            position: ch.position.clone(),
        });
    }

    let mut references = Vec::new();
    for spec in &nai.reference_images {
        let rendered = render_slot_template(&spec.source, slot)?;
        let trimmed = rendered.trim();
        let is_optional = spec.optional.unwrap_or_else(|| spec.source.contains("{{"));
        if trimmed.is_empty() {
            if is_optional {
                continue;
            }
            return Err(UibeniError::Binding(format!(
                "required NovelAI reference '{}' resolved to empty for slot '{}'",
                spec.source, slot.id
            )));
        }
        let parsed = parse_image_binding_ref(trimmed)?;
        if matches!(&parsed, ImageBindingRef::WinnerSlot(target) if target == &slot.id) {
            continue;
        }
        let is_v5_ref = novelai_is_v5_precise_reference_model(&nai.model);
        let caption = resolve_novelai_reference_caption(
            &nai.model,
            &spec.description,
            spec.prefer_same_outfit,
        )?;
        references.push(ResolvedNovelAiRef {
            source: parsed,
            strength: spec.strength,
            secondary_strength: if is_v5_ref {
                0.0
            } else {
                spec.secondary_strength
            },
            information_extracted: if is_v5_ref {
                1.0
            } else {
                spec.information_extracted
            },
            description: caption,
            crop: spec.crop.clone(),
        });
    }

    let img2img = if let Some(i2i) = &nai.img2img {
        let rendered = render_slot_template(&i2i.source, slot)?;
        let trimmed = rendered.trim();
        if trimmed.is_empty() {
            if i2i.optional {
                None
            } else {
                return Err(UibeniError::Binding(format!(
                    "required img2img source '{}' resolved to empty for slot '{}'",
                    i2i.source, slot.id
                )));
            }
        } else {
            let parsed = parse_image_binding_ref(trimmed)?;
            if matches!(&parsed, ImageBindingRef::WinnerSlot(target) if target == &slot.id) {
                if i2i.optional {
                    None
                } else {
                    return Err(UibeniError::Binding(format!(
                        "img2img source cannot reference self slot '{}'",
                        slot.id
                    )));
                }
            } else {
                Some(ResolvedNovelAiImg2Img {
                    source: parsed,
                    strength: i2i.strength,
                    noise: i2i.noise,
                })
            }
        }
    } else {
        None
    };

    let effective_model = novelai_effective_model(&nai.model, nai.effort.as_deref());
    let effective_steps = if novelai_is_medium_effort(&nai.model, nai.effort.as_deref()) {
        14
    } else {
        nai.steps
    };
    let estimated_anlas = estimate_novelai_anlas(
        &effective_model,
        nai.width,
        nai.height,
        effective_steps,
        references.len(),
    )?;

    Ok(ResolvedNovelAiSpec {
        model: nai.model.clone(),
        width: nai.width,
        height: nai.height,
        steps: nai.steps,
        scale: nai.scale,
        sampler: nai.sampler.clone(),
        noise_schedule: nai.noise_schedule.clone(),
        cfg_rescale: nai.cfg_rescale,
        quality_toggle: nai.quality_toggle,
        uc_preset: nai.uc_preset,
        variety_plus: nai.variety_plus,
        effort: nai.effort.clone(),
        timeout_ms: nai.timeout_ms,
        jitter_min_ms: nai.jitter_min_ms,
        jitter_max_ms: nai.jitter_max_ms,
        base_caption,
        negative_prompt,
        characters,
        references,
        img2img,
        extra_params: nai.extra_params.clone(),
        estimated_anlas,
    })
}

pub fn apply_novelai_params_override(
    spec: &mut ResolvedNovelAiSpec,
    ov: &JobParamsOverride,
) -> Result<()> {
    if let Some(w) = ov.width {
        if !(64..=4096).contains(&w) || !w.is_multiple_of(64) {
            return Err(UibeniError::Profile(format!(
                "NovelAI width override must be 64..=4096 and a multiple of 64, got {w}"
            )));
        }
        spec.width = w;
    }
    if let Some(h) = ov.height {
        if !(64..=4096).contains(&h) || !h.is_multiple_of(64) {
            return Err(UibeniError::Profile(format!(
                "NovelAI height override must be 64..=4096 and a multiple of 64, got {h}"
            )));
        }
        spec.height = h;
    }
    if let Some(steps) = ov.steps {
        spec.steps = steps.clamp(1, 150);
    }
    if let Some(scale) = ov.scale.or(ov.cfg) {
        spec.scale = scale.clamp(0.0, 30.0);
    }
    if let Some(cfg_rescale) = ov.cfg_rescale {
        spec.cfg_rescale = cfg_rescale.clamp(0.0, 1.0);
    }
    if let Some(ref sampler) = ov.sampler {
        let trimmed = sampler.trim();
        if !trimmed.is_empty() {
            spec.sampler = trimmed.to_string();
        }
    }
    if let Some(ref ns) = ov.noise_schedule {
        let trimmed = ns.trim();
        if !trimmed.is_empty() {
            spec.noise_schedule = trimmed.to_string();
        }
    }
    if let Some(vp) = ov.variety_plus {
        spec.variety_plus = vp;
    }
    if let Some(ref model) = ov.model {
        let trimmed = model.trim();
        if !trimmed.is_empty() {
            spec.model = trimmed.to_string();
        }
    }
    let max_characters = novelai_max_characters(&spec.model);
    if spec.characters.len() > max_characters {
        return Err(UibeniError::Profile(format!(
            "NovelAI model '{}' supports at most {max_characters} character prompts, got {}",
            spec.model,
            spec.characters.len()
        )));
    }
    if let Some(ref effort) = ov.effort {
        let trimmed = effort.trim();
        if !trimmed.is_empty() {
            if trimmed == "medium"
                && !novelai_major_version(&spec.model).is_some_and(|major| major >= 5)
            {
                return Err(UibeniError::Profile(format!(
                    "NovelAI effort 'medium' requires a NovelAI V5+ model, got '{}'",
                    spec.model
                )));
            }
            spec.effort = Some(trimmed.to_string());
        }
    }
    if let Some(strength) = ov.strength.or(ov.denoise) {
        if let Some(ref mut i2i) = spec.img2img {
            i2i.strength = strength.clamp(0.01, 0.99);
        }
    }
    if let Some(noise) = ov.noise {
        if let Some(ref mut i2i) = spec.img2img {
            i2i.noise = noise.clamp(0.0, 0.99);
        }
    }
    for (k, v) in &ov.extra_params {
        if v.is_null() {
            spec.extra_params.remove(k);
        } else {
            spec.extra_params.insert(k.clone(), v.clone());
        }
    }
    let effective_model = novelai_effective_model(&spec.model, spec.effort.as_deref());
    let effective_steps = if novelai_is_medium_effort(&spec.model, spec.effort.as_deref()) {
        14
    } else {
        spec.steps
    };
    spec.estimated_anlas = estimate_novelai_anlas(
        &effective_model,
        spec.width,
        spec.height,
        effective_steps,
        spec.references.len(),
    )?;
    Ok(())
}

pub fn lint_novelai_spec(slot_id: &str, spec: &ResolvedNovelAiSpec) -> Vec<PromptLintWarning> {
    let mut out = lint_prompt_pair(
        slot_id,
        "base_caption",
        &spec.base_caption,
        &spec.negative_prompt,
    );
    for (idx, ch) in spec.characters.iter().enumerate() {
        out.extend(lint_prompt_pair(
            slot_id,
            &format!("characters[{idx}]"),
            &ch.prompt,
            &ch.negative_prompt,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn v5_precise_reference_model_supports_v5_medium_and_v6_plus() {
        assert!(novelai_is_v5_precise_reference_model(
            "nai-diffusion-5-full"
        ));
        assert!(novelai_is_v5_precise_reference_model(
            "nai-diffusion-5-curated"
        ));
        assert!(novelai_is_v5_precise_reference_model(
            NOVELAI_MEDIUM_EFFORT_MODEL
        ));
        assert!(novelai_supports_precise_reference(
            NOVELAI_MEDIUM_EFFORT_MODEL
        ));
        assert!(novelai_is_v5_precise_reference_model(
            "nai-diffusion-5-inpainting"
        ));
        assert!(novelai_is_v5_precise_reference_model(
            "nai-diffusion-6-full"
        ));
        assert_eq!(
            novelai_effective_model(NOVELAI_MEDIUM_EFFORT_MODEL, Some("medium")),
            NOVELAI_MEDIUM_EFFORT_MODEL
        );
        assert!(!novelai_is_v5_precise_reference_model(
            "nai-diffusion-4-5-full"
        ));
        assert!(!novelai_is_v5_precise_reference_model("nai-diffusion-3"));
        assert!(novelai_supports_precise_reference("nai-diffusion-4-5-full"));
        assert!(novelai_supports_precise_reference("nai-diffusion-6-full"));
    }

    #[test]
    fn novelai_max_characters_allows_22_on_v5_and_6_on_v4() {
        assert_eq!(novelai_max_characters("nai-diffusion-4-5-full"), 6);
        assert_eq!(novelai_max_characters("nai-diffusion-5-full"), 22);
        assert_eq!(novelai_max_characters(NOVELAI_MEDIUM_EFFORT_MODEL), 22);
        assert_eq!(novelai_max_characters("nai-diffusion-6-full"), 22);

        let chars_8 = (0..8)
            .map(|i| format!("  - prompt: \"char_{i}\"\n"))
            .collect::<String>();
        let v5_yaml = format!(
            "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: \"group\"\ncharacters:\n{chars_8}"
        );
        assert!(crate::profile::parse_profile_str(&v5_yaml).is_ok());

        let v45_yaml = format!(
            "backend: novelai\nmodel: nai-diffusion-4-5-full\nbase_caption: \"group\"\ncharacters:\n{chars_8}"
        );
        assert!(crate::profile::parse_profile_str(&v45_yaml).is_err());

        let chars_23 = (0..23)
            .map(|i| format!("  - prompt: \"char_{i}\"\n"))
            .collect::<String>();
        let v5_too_many = format!(
            "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: \"group\"\ncharacters:\n{chars_23}"
        );
        assert!(crate::profile::parse_profile_str(&v5_too_many).is_err());
    }

    #[test]
    fn params_override_applies_model_and_effort_with_validation() {
        let mut spec = ResolvedNovelAiSpec {
            model: "nai-diffusion-5-full".to_string(),
            effort: None,
            width: 832,
            height: 1216,
            steps: 28,
            scale: 5.0,
            cfg_rescale: 0.0,
            sampler: "k_euler_ancestral".to_string(),
            noise_schedule: "karras".to_string(),
            variety_plus: false,
            quality_toggle: true,
            uc_preset: 0,
            timeout_ms: 90_000,
            jitter_min_ms: 2_000,
            jitter_max_ms: 4_000,
            base_caption: "1girl".to_string(),
            negative_prompt: String::new(),
            characters: Vec::new(),
            references: Vec::new(),
            img2img: None,
            extra_params: BTreeMap::new(),
            estimated_anlas: 0,
        };
        apply_novelai_params_override(
            &mut spec,
            &JobParamsOverride {
                model: Some("nai-diffusion-6-full".to_string()),
                effort: Some("medium".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(spec.model, "nai-diffusion-6-full");
        assert_eq!(spec.effort.as_deref(), Some("medium"));

        let err = apply_novelai_params_override(
            &mut spec,
            &JobParamsOverride {
                model: Some("nai-diffusion-4-5-full".to_string()),
                effort: Some("medium".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("V5+"));
    }
}
