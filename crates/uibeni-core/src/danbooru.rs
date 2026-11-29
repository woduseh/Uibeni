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
        for (idx, tag) in list.iter().enumerate() {
            by_name.insert(tag.name, idx);
        }
        TagIndex { list, by_name }
    })
}

pub fn search_tags(query: &str, category: Option<&str>, limit: usize) -> Vec<DanbooruTag> {
    let q = query.trim().to_ascii_lowercase().replace(' ', "_");
    let cap = limit.clamp(1, 100);
    let idx = index();

    let mut prefix_hits: Vec<&TagEntry> = Vec::with_capacity(cap);
    let mut contains_hits: Vec<&TagEntry> = Vec::new();

    for tag in &idx.list {
        if let Some(cat) = category {
            if !cat.is_empty() && !tag.category.eq_ignore_ascii_case(cat) {
                continue;
            }
        }
        if q.is_empty() || tag.name.starts_with(&q) {
            prefix_hits.push(tag);
            if prefix_hits.len() >= cap {
                break;
            }
        } else if contains_hits.len() < cap && tag.name.contains(&q) {
            contains_hits.push(tag);
        }
    }

    let rem = cap.saturating_sub(prefix_hits.len());
    prefix_hits
        .into_iter()
        .chain(contains_hits.into_iter().take(rem))
        .map(TagEntry::to_dto)
        .collect()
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
                let suggestions = search_tags(&norm, None, 5)
                    .into_iter()
                    .map(|t| t.name)
                    .collect();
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
}
