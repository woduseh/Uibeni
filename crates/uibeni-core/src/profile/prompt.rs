use crate::{
    danbooru::{lint_tag_candidate, unwrap_prompt_tag_emphasis},
    error::{Result, UibeniError},
    planner::ResolvedSlot,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct PromptLintWarning {
    pub slot_id: String,
    pub scope: String,
    pub code: String,
    pub tag: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
}

pub fn render_slot_template(template: &str, slot: &ResolvedSlot) -> Result<String> {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(UibeniError::Binding(format!(
                "unclosed template placeholder in '{template}'"
            )));
        };
        let key = after[..end].trim();
        let (var_key, default_val) = match key.split_once('|') {
            Some((k, d)) => (k.trim(), d.trim()),
            None => (key, ""),
        };
        let replacement = if var_key == "slot.id" {
            slot.id.as_str()
        } else {
            slot.vars
                .get(var_key)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default_val)
        };
        output.push_str(replacement);
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    Ok(output)
}

fn ends_with_weight_number(slice: &str) -> bool {
    let trimmed = slice.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .rsplit(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | '(' | '[' | '{' | '\n'))
        .next()
        .is_some_and(|tok| !tok.is_empty() && tok.parse::<f64>().is_ok_and(f64::is_finite))
}

fn is_standalone_reweight(inner_since_delim: &str, after_colons: &str) -> bool {
    let inner_trim = inner_since_delim.trim();
    if inner_trim.is_empty() || !inner_trim.parse::<f64>().is_ok_and(f64::is_finite) {
        return false;
    }
    let after_trim = after_colons.trim_start();
    !after_trim.is_empty() && !after_trim.starts_with(',') && !after_trim.starts_with('\n')
}

fn split_prompt_raw_slices(input: &str, split_newlines: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    let mut in_weight = false;
    let mut last_inner_delim: Option<usize> = None;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            if let Some(ch) = input[i..].chars().next() {
                i += ch.len_utf8();
            }
            continue;
        }
        if b == b':' && i + 1 < bytes.len() && bytes[i + 1] == b':' {
            if !in_weight {
                if ends_with_weight_number(&input[seg_start..i]) {
                    in_weight = true;
                    last_inner_delim = None;
                }
            } else if last_inner_delim
                .is_some_and(|d| is_standalone_reweight(&input[d..i], &input[i + 2..]))
            {
                last_inner_delim = None;
            } else {
                in_weight = false;
                last_inner_delim = None;
            }
            i += 2;
            continue;
        }
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b',' if paren_depth == 0 && brace_depth == 0 => {
                if in_weight {
                    last_inner_delim = Some(i + 1);
                } else {
                    out.push(&input[seg_start..i]);
                    seg_start = i + 1;
                }
            }
            b'\n' if paren_depth == 0 && brace_depth == 0 => {
                if in_weight {
                    last_inner_delim = Some(i + 1);
                } else if split_newlines {
                    out.push(&input[seg_start..i]);
                    seg_start = i + 1;
                }
            }
            b'|' if in_weight && paren_depth == 0 && brace_depth == 0 => {
                last_inner_delim = Some(i + 1);
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&input[seg_start..]);
    out
}

pub fn split_top_level_comma_segments(input: &str) -> Vec<&str> {
    split_prompt_raw_slices(input, false)
}

pub fn split_prompt_segments(input: &str) -> Vec<String> {
    split_prompt_raw_slices(input, true)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(crate) fn clean_prompt_segment(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(after_dot) = s.strip_prefix('.') {
        if !after_dot.starts_with('.') && !after_dot.starts_with(|c: char| c.is_ascii_digit()) {
            s = after_dot.trim_start();
        }
    }
    s
}

pub fn normalize_prompt_commas(input: &str) -> String {
    let mut parts = Vec::new();
    for segment in split_top_level_comma_segments(input) {
        let trimmed = clean_prompt_segment(segment);
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    parts.join(", ")
}

pub fn merge_negative_prompts(base_neg: &str, extra_neg: &str) -> String {
    let mut neg_parts: Vec<String> = Vec::new();
    let mut seen_neg: BTreeSet<String> = BTreeSet::new();
    for raw in [base_neg, extra_neg] {
        for seg in split_top_level_comma_segments(raw) {
            let t = seg.trim();
            if !t.is_empty() && seen_neg.insert(t.to_ascii_lowercase()) {
                neg_parts.push(t.to_string());
            }
        }
    }
    neg_parts.join(", ")
}

fn parse_leading_weight_block(raw: &str) -> Option<(&str, f64, &str, bool)> {
    let trimmed = raw.trim();
    let open = trimmed.find("::")?;
    let prefix = trimmed[..open].trim();
    if prefix.is_empty() {
        return None;
    }
    let weight = prefix.parse::<f64>().ok().filter(|w| w.is_finite())?;
    let after = &trimmed[open + 2..];
    let after_trimmed = after.trim_end();
    let (inner, has_close) = match after_trimmed.strip_suffix("::") {
        Some(i) => (i.trim(), true),
        None => (after_trimmed.trim(), false),
    };
    Some((prefix, weight, inner, has_close))
}

fn split_weight_block_items(inner: &str, split_pipes: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            if let Some(ch) = inner[i..].chars().next() {
                i += ch.len_utf8();
            }
            continue;
        }
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 => {
                out.push(&inner[seg_start..i]);
                seg_start = i + 1;
            }
            b'|' if split_pipes && paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 => {
                out.push(&inner[seg_start..i]);
                seg_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&inner[seg_start..]);
    out
}

fn expand_segment_atomic_tags(raw_seg: &str) -> Vec<(String, bool)> {
    let clean = clean_prompt_segment(raw_seg);
    if clean.is_empty() {
        return Vec::new();
    }
    if let Some((_, outer_weight, inner, _)) = parse_leading_weight_block(clean) {
        let mut out = Vec::new();
        let mut active_weight = outer_weight;
        for item in split_weight_block_items(inner, true) {
            let mut t = clean_prompt_segment(item);
            if t.is_empty() {
                continue;
            }
            while let Some((_, inner_w, rest, _)) = parse_leading_weight_block(t) {
                active_weight = inner_w;
                t = clean_prompt_segment(rest);
            }
            if !t.is_empty() {
                out.push((t.to_string(), active_weight <= 0.0));
            }
        }
        return out;
    }
    vec![(clean.to_string(), false)]
}

fn normalize_subtraction_key(raw: &str) -> String {
    let unwrapped = unwrap_prompt_tag_emphasis(raw);
    unwrapped
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_ascii_lowercase()
        .replace('_', " ")
}

fn filter_positive_weight_block(seg: &str, subtracted_lower: &BTreeSet<String>) -> Option<String> {
    let (prefix, weight, inner, has_close) = parse_leading_weight_block(seg)?;
    if weight <= 0.0 || inner.contains('|') {
        return Some(seg.to_string());
    }
    let mut kept_items: Vec<String> = Vec::new();
    let mut active_weight = weight;
    let mut pending_reweight: Option<String> = None;

    for raw_item in split_weight_block_items(inner, false) {
        let item = clean_prompt_segment(raw_item);
        if item.is_empty() {
            continue;
        }
        if let Some((inner_prefix, inner_w, rest, _)) = parse_leading_weight_block(item) {
            active_weight = inner_w;
            if inner_w <= 0.0 {
                pending_reweight = None;
                kept_items.push(item.to_string());
                continue;
            }
            let clean_rest = clean_prompt_segment(rest);
            if clean_rest.is_empty() {
                pending_reweight = Some(inner_prefix.to_string());
                continue;
            }
            if subtracted_lower.contains(&normalize_subtraction_key(clean_rest)) {
                pending_reweight = Some(inner_prefix.to_string());
                continue;
            }
            pending_reweight = None;
            kept_items.push(format!("{inner_prefix}::{clean_rest}"));
            continue;
        }

        if active_weight <= 0.0 {
            kept_items.push(item.to_string());
            continue;
        }

        let kept_text = if let Some((first_clause, rest_prose)) = item.split_once(". ") {
            if subtracted_lower.contains(&normalize_subtraction_key(first_clause)) {
                let trimmed_prose = rest_prose.trim();
                if trimmed_prose.is_empty() {
                    None
                } else {
                    Some(trimmed_prose.to_string())
                }
            } else {
                Some(item.to_string())
            }
        } else if subtracted_lower.contains(&normalize_subtraction_key(item)) {
            None
        } else {
            Some(item.to_string())
        };

        if let Some(text) = kept_text {
            if let Some(reweight) = pending_reweight.take() {
                kept_items.push(format!("{reweight}::{text}"));
            } else {
                kept_items.push(text);
            }
        }
    }

    if kept_items.is_empty() {
        None
    } else if has_close {
        Some(format!("{prefix}::{} ::", kept_items.join(", ")))
    } else {
        Some(format!("{prefix}::{}", kept_items.join(", ")))
    }
}

pub fn extract_and_apply_inline_negatives(raw_pos: &str, raw_neg: &str) -> (String, String) {
    let mut raw_positives: Vec<String> = Vec::new();
    let mut subtracted_lower: BTreeSet<String> = BTreeSet::new();
    let mut added_negatives: Vec<String> = Vec::new();

    for segment in split_top_level_comma_segments(raw_pos) {
        let trimmed = clean_prompt_segment(segment);
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let rest_trimmed = rest.trim_start();
            if rest_trimmed
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            {
                let (neg_part, trailing_prose) = match rest_trimmed.split_once(". ") {
                    Some((n, prose)) => (n, Some(prose.trim())),
                    None => (rest_trimmed, None),
                };
                let clean_neg = neg_part.trim().trim_end_matches('.').trim();
                if !clean_neg.is_empty() {
                    let key = normalize_subtraction_key(clean_neg);
                    if !key.is_empty() && subtracted_lower.insert(key) {
                        added_negatives.push(clean_neg.to_string());
                    }
                }
                if let Some(prose) = trailing_prose.filter(|s| !s.is_empty()) {
                    raw_positives.push(prose.to_string());
                }
                continue;
            }
        }
        raw_positives.push(trimmed.to_string());
    }

    let kept_positives: Vec<String> = if subtracted_lower.is_empty() {
        raw_positives
    } else {
        let mut filtered = Vec::with_capacity(raw_positives.len());
        for seg in raw_positives {
            if parse_leading_weight_block(&seg).is_some() {
                if let Some(rewritten) = filter_positive_weight_block(&seg, &subtracted_lower) {
                    filtered.push(rewritten);
                }
                continue;
            }
            if let Some((first_clause, rest_prose)) = seg.split_once(". ") {
                if subtracted_lower.contains(&normalize_subtraction_key(first_clause)) {
                    let trimmed_prose = rest_prose.trim();
                    if !trimmed_prose.is_empty() {
                        filtered.push(trimmed_prose.to_string());
                    }
                    continue;
                }
            }
            if !subtracted_lower.contains(&normalize_subtraction_key(&seg)) {
                filtered.push(seg);
            }
        }
        filtered
    };

    let merged_neg = merge_negative_prompts(raw_neg, &added_negatives.join(", "));
    (kept_positives.join(", "), merged_neg)
}

fn normalized_tag_for_conflict(raw: &str) -> Option<String> {
    let head = raw.split_once(". ").map_or(raw, |(first, _)| first).trim();
    let unwrapped = unwrap_prompt_tag_emphasis(head);
    let seg = unwrapped.trim().trim_end_matches('.').trim();
    if seg.is_empty()
        || seg.contains("::")
        || seg.contains('.')
        || seg.split_whitespace().count() > 4
    {
        return None;
    }
    Some(seg.to_ascii_lowercase().replace('_', " "))
}

pub fn lint_prompt_pair(
    slot_id: &str,
    scope: &str,
    positive: &str,
    negative: &str,
) -> Vec<PromptLintWarning> {
    let mut warnings = Vec::new();
    let mut seen_keys: BTreeSet<(String, String)> = BTreeSet::new();

    let neg_norms: BTreeSet<String> = split_top_level_comma_segments(negative)
        .into_iter()
        .flat_map(expand_segment_atomic_tags)
        .filter(|(_, suppressed)| !*suppressed)
        .filter_map(|(atom, _)| normalized_tag_for_conflict(&atom))
        .collect();

    for seg in split_top_level_comma_segments(positive) {
        if let Some((prefix, _, inner, false)) = parse_leading_weight_block(seg) {
            let trimmed_seg = seg.trim();
            if !inner.contains("::")
                && seen_keys.insert((
                    "UNCLOSED_WEIGHT_BLOCK".to_string(),
                    trimmed_seg.to_ascii_lowercase(),
                ))
            {
                warnings.push(PromptLintWarning {
                    slot_id: slot_id.to_string(),
                    scope: scope.to_string(),
                    code: "UNCLOSED_WEIGHT_BLOCK".to_string(),
                    tag: trimmed_seg.to_string(),
                    message: format!(
                        "weight block '{prefix}::...' in {scope} is missing closing '::'"
                    ),
                    suggestions: vec![format!("{trimmed_seg} ::")],
                });
            }
        }
        for (atom, suppressed) in expand_segment_atomic_tags(seg) {
            let clean = atom.as_str();
            if !suppressed {
                if let Some(norm) = normalized_tag_for_conflict(clean) {
                    if neg_norms.contains(&norm)
                        && seen_keys.insert(("CONFLICTING_PROMPT_TAG".to_string(), norm.clone()))
                    {
                        warnings.push(PromptLintWarning {
                            slot_id: slot_id.to_string(),
                            scope: scope.to_string(),
                            code: "CONFLICTING_PROMPT_TAG".to_string(),
                            tag: clean.to_string(),
                            message: format!(
                                "tag '{clean}' appears in both positive and negative prompts for {scope} (consider '-{norm}' subtraction)"
                            ),
                            suggestions: vec![format!("-{norm}")],
                        });
                    }
                }
            }

            let tag_head = clean
                .split_once(". ")
                .map_or(clean, |(head, _)| head)
                .trim();
            if let Some((code, suggestions)) = lint_tag_candidate(tag_head) {
                if seen_keys.insert((code.to_string(), tag_head.to_ascii_lowercase())) {
                    let msg = if suggestions.is_empty() {
                        format!("unknown Danbooru tag '{tag_head}' in {scope}")
                    } else {
                        format!(
                            "tag '{tag_head}' in {scope} is not canonical in Danbooru (did you mean: {}?)",
                            suggestions.join(", ")
                        )
                    };
                    warnings.push(PromptLintWarning {
                        slot_id: slot_id.to_string(),
                        scope: scope.to_string(),
                        code: code.to_string(),
                        tag: tag_head.to_string(),
                        message: msg,
                        suggestions,
                    });
                }
            }
        }
    }

    warnings
}
