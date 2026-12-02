use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::OnceLock};

const DANBOORU_CSV: &str = include_str!("../data/danbooru_tags.csv");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DanbooruTag {
    pub id: u64,
    pub name: String,
    pub category: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagValidation {
    pub tag: String,
    pub status: String,
    pub count: Option<u64>,
    pub category: Option<String>,
    pub suggestions: Vec<String>,
}

struct TagEntry {
    id: u64,
    name: &'static str,
    category: &'static str,
    count: u64,
}

impl TagEntry {
    fn to_dto(&self) -> DanbooruTag {
        DanbooruTag {
            id: self.id,
            name: self.name.to_string(),
            category: self.category.to_string(),
            count: self.count,
        }
    }
}

struct TagIndex {
    list: Vec<TagEntry>,
    by_name: HashMap<&'static str, usize>,
    by_alnum: HashMap<String, Vec<usize>>,
}

fn normalize_alnum(s: &str) -> String {
    s.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

fn category_name(id: u8) -> &'static str {
    match id {
        0 => "general",
        1 => "artist",
        3 => "copyright",
        4 => "character",
        5 => "meta",
        9 => "rating",
        _ => "other",
    }
}

fn index() -> &'static TagIndex {
    static INDEX: OnceLock<TagIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut list = Vec::with_capacity(6600);
        for (i, line) in DANBOORU_CSV.lines().enumerate() {
            if i == 0 || line.trim().is_empty() {
                continue;
            }
            let mut parts = line.split(',');
            let (Some(p0), Some(p1), Some(p2), Some(p3)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(id) = p0.trim().parse::<u64>() else {
                continue;
            };
            let name = p1.trim();
            let cat_id = p2.trim().parse::<u8>().unwrap_or(0);
            let count = p3.trim().parse::<u64>().unwrap_or(0);
            list.push(TagEntry {
                id,
                name,
                category: category_name(cat_id),
                count,
            });
        }
        list.sort_by_key(|a| std::cmp::Reverse(a.count));
        let mut by_name = HashMap::with_capacity(list.len());
        let mut by_alnum: HashMap<String, Vec<usize>> = HashMap::with_capacity(list.len());
        for (idx, tag) in list.iter().enumerate() {
            by_name.insert(tag.name, idx);
            let alnum = normalize_alnum(tag.name);
            if !alnum.is_empty() {
                by_alnum.entry(alnum).or_default().push(idx);
            }
        }
        TagIndex {
            list,
            by_name,
            by_alnum,
        }
    })
}

pub fn search_tags(query: &str, category: Option<&str>, limit: usize) -> Vec<DanbooruTag> {
    let q = query.trim().to_ascii_lowercase().replace(' ', "_");
    let cap = limit.clamp(1, 100);
    let idx = index();

    let cat_matches = |tag: &TagEntry| -> bool {
        match category {
            Some(cat) if !cat.is_empty() => tag.category.eq_ignore_ascii_case(cat),
            _ => true,
        }
    };

    let mut prefix_hits: Vec<usize> = Vec::with_capacity(cap);
    let mut contains_hits: Vec<usize> = Vec::new();

    for (pos, tag) in idx.list.iter().enumerate() {
        if !cat_matches(tag) {
            continue;
        }
        if q.is_empty() || tag.name.starts_with(&q) {
            prefix_hits.push(pos);
            if prefix_hits.len() >= cap {
                break;
            }
        } else if contains_hits.len() < cap && tag.name.contains(&q) {
            contains_hits.push(pos);
        }
    }

    let mut result_indices: Vec<usize> = Vec::with_capacity(cap);
    result_indices.extend(prefix_hits);
    let rem = cap.saturating_sub(result_indices.len());
    result_indices.extend(contains_hits.into_iter().take(rem));

    if result_indices.len() < cap && !q.is_empty() {
        let q_alnum = normalize_alnum(&q);
        if !q_alnum.is_empty() {
            if let Some(exact_positions) = idx.by_alnum.get(&q_alnum) {
                for &pos in exact_positions {
                    if cat_matches(&idx.list[pos]) && !result_indices.contains(&pos) {
                        result_indices.push(pos);
                        if result_indices.len() >= cap {
                            break;
                        }
                    }
                }
            }
            if result_indices.len() < cap {
                let mut alnum_prefix: Vec<usize> = Vec::new();
                let mut alnum_contains: Vec<usize> = Vec::new();
                for (key, positions) in &idx.by_alnum {
                    if key == &q_alnum {
                        continue;
                    }
                    if key.starts_with(&q_alnum) {
                        for &pos in positions {
                            if cat_matches(&idx.list[pos]) {
                                alnum_prefix.push(pos);
                            }
                        }
                    } else if key.contains(&q_alnum) {
                        for &pos in positions {
                            if cat_matches(&idx.list[pos]) {
                                alnum_contains.push(pos);
                            }
                        }
                    }
                }
                alnum_prefix.sort_unstable();
                alnum_contains.sort_unstable();
                for pos in alnum_prefix.into_iter().chain(alnum_contains) {
                    if !result_indices.contains(&pos) {
                        result_indices.push(pos);
                        if result_indices.len() >= cap {
                            break;
                        }
                    }
                }
            }
        }
    }

    result_indices
        .into_iter()
        .map(|pos| idx.list[pos].to_dto())
        .collect()
}

pub fn lint_tag_candidate(raw: &str) -> Option<(&'static str, Vec<String>)> {
    let mut s = raw.trim();
    if s.is_empty() || s.contains('.') || s.contains("{{") || s.contains('@') {
        return None;
    }
    if let Some(open) = s.find("::") {
        let prefix = s[..open].trim();
        if !prefix.is_empty() && prefix.parse::<f64>().is_ok() {
            s = s[open + 2..].trim();
            if let Some(stripped) = s.strip_suffix("::") {
                s = stripped.trim();
            }
        }
    }
    s = s
        .trim_matches(|c: char| matches!(c, '(' | ')' | '{' | '}' | '[' | ']'))
        .trim();
    if s.is_empty() || s.len() > 40 || s.split_whitespace().count() > 4 {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("artist:")
        || lower.starts_with("character:")
        || lower.starts_with("copyright:")
        || lower.starts_with("score_")
        || (lower.starts_with("year ")
            && lower[5..].trim().chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    if matches!(
        lower.as_str(),
        "masterpiece"
            | "best quality"
            | "amazing quality"
            | "worst quality"
            | "low quality"
            | "bad quality"
            | "very aesthetic"
            | "aesthetic"
            | "very displeasing"
            | "displeasing"
            | "absurdres"
            | "highres"
            | "lowres"
            | "newest"
            | "general"
            | "sensitive"
            | "nsfw"
            | "explicit"
            | "low complexity"
            | "medium complexity"
            | "high complexity"
            | "very high complexity"
            | "ultra complexity"
            | "no humans"
            | "girl"
            | "boy"
    ) {
        return None;
    }

    let idx = index();
    let norm = lower.replace(' ', "_");
    if idx.by_name.contains_key(norm.as_str()) {
        return None;
    }

    let q_alnum = normalize_alnum(&norm);
    if !q_alnum.is_empty() {
        if let Some(positions) = idx.by_alnum.get(&q_alnum) {
            let mut suggestions = Vec::new();
            for &pos in positions {
                let name = idx.list[pos].name.to_string();
                if !suggestions.contains(&name) {
                    suggestions.push(name);
                    if suggestions.len() >= 5 {
                        break;
                    }
                }
            }
            if !suggestions.is_empty() {
                return Some(("DANBOORU_TAG_FORMAT", suggestions));
            }
        }
    }

    if s.contains('_') {
        let mut suggestions = Vec::new();
        for hit in search_tags(&norm, None, 5) {
            if !suggestions.contains(&hit.name) {
                suggestions.push(hit.name);
            }
        }
        return Some(("UNKNOWN_DANBOORU_TAG", suggestions));
    }

    None
}

pub fn validate_tags(tags: &[String]) -> Vec<TagValidation> {
    let idx = index();
    tags.iter()
        .map(|raw| {
            let norm = raw.trim().to_ascii_lowercase().replace(' ', "_");
            if let Some(&pos) = idx.by_name.get(norm.as_str()) {
                let found = &idx.list[pos];
                TagValidation {
                    tag: raw.clone(),
                    status: "valid".into(),
                    count: Some(found.count),
                    category: Some(found.category.to_string()),
                    suggestions: Vec::new(),
                }
            } else {
                let mut suggestions: Vec<String> = Vec::with_capacity(5);
                let q_alnum = normalize_alnum(&norm);
                if !q_alnum.is_empty() {
                    if let Some(positions) = idx.by_alnum.get(&q_alnum) {
                        for &pos in positions {
                            let name = idx.list[pos].name.to_string();
                            if !suggestions.contains(&name) {
                                suggestions.push(name);
                                if suggestions.len() >= 5 {
                                    break;
                                }
                            }
                        }
                    }
                }
                if suggestions.len() < 5 {
                    for hit in search_tags(&norm, None, 5) {
                        if !suggestions.contains(&hit.name) {
                            suggestions.push(hit.name);
                            if suggestions.len() >= 5 {
                                break;
                            }
                        }
                    }
                }
                TagValidation {
                    tag: raw.clone(),
                    status: "unknown".into(),
                    count: None,
                    category: None,
                    suggestions,
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_and_validates_danbooru_tags() {
        let hits = search_tags("long hair", Some("general"), 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].name, "long_hair");

        let checked = validate_tags(&["long hair".into(), "nonexistent_tag_xyz".into()]);
        assert_eq!(checked.len(), 2);
        assert_eq!(checked[0].status, "valid");
        assert_eq!(checked[1].status, "unknown");
    }

    #[test]
    fn fuzzy_alnum_lookup_resolves_stripped_parentheses_and_hyphens() {
        let paren_hits = search_tags("star_symbol", Some("general"), 5);
        assert!(!paren_hits.is_empty());
        assert_eq!(paren_hits[0].name, "star_(symbol)");

        let paren_prefix = search_tags("pokemon_crea", Some("general"), 5);
        assert!(paren_prefix.iter().any(|t| t.name == "pokemon_(creature)"));

        let hyphen_hits = search_tags("two_tone_hair", Some("general"), 5);
        assert!(!hyphen_hits.is_empty());
        assert_eq!(hyphen_hits[0].name, "two-tone_hair");

        let cat_filtered = search_tags("star_symbol", Some("rating"), 5);
        assert!(cat_filtered.is_empty());

        let validated = validate_tags(&[
            "star_symbol".into(),
            "vision_genshin_impact".into(),
            "two_tone_hair".into(),
            "t_shirt".into(),
            "v_shaped_eyebrows".into(),
        ]);
        assert_eq!(validated[0].status, "unknown");
        assert_eq!(validated[0].suggestions.first().map(String::as_str), Some("star_(symbol)"));
        assert_eq!(
            validated[1].suggestions.first().map(String::as_str),
            Some("vision_(genshin_impact)")
        );
        assert_eq!(validated[2].suggestions.first().map(String::as_str), Some("two-tone_hair"));
        assert_eq!(validated[3].suggestions.first().map(String::as_str), Some("t-shirt"));
        assert_eq!(
            validated[4].suggestions.first().map(String::as_str),
            Some("v-shaped_eyebrows")
        );
        for item in &validated {
            assert!(item.suggestions.len() <= 5);
        }

        let fmt_hit = lint_tag_candidate("v_shaped_eyebrows").unwrap();
        assert_eq!(fmt_hit.0, "DANBOORU_TAG_FORMAT");
        assert_eq!(fmt_hit.1.first().map(String::as_str), Some("v-shaped_eyebrows"));

        let unknown_hit = lint_tag_candidate("totally_unknown_booru_tag").unwrap();
        assert_eq!(unknown_hit.0, "UNKNOWN_DANBOORU_TAG");

        assert!(lint_tag_candidate("long hair").is_none());
        assert!(lint_tag_candidate("0.65::artist:yoneyama mai ::").is_none());
        assert!(lint_tag_candidate("Warm sunlit apartment living room.").is_none());
        assert!(lint_tag_candidate("delicate colored lineart").is_none());
    }
}
