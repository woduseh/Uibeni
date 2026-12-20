use std::{collections::HashMap, sync::OnceLock};

const DANBOORU_CSV: &str = include_str!("../data/danbooru_tags.csv");

struct TagIndex {
    list: Vec<&'static str>,
    by_name: HashMap<&'static str, usize>,
    by_alnum: HashMap<String, Vec<usize>>,
}

fn normalize_alnum(s: &str) -> String {
    s.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

fn index() -> &'static TagIndex {
    static INDEX: OnceLock<TagIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut entries: Vec<(&'static str, u64)> = Vec::with_capacity(6600);
        for (i, line) in DANBOORU_CSV.lines().enumerate() {
            if i == 0 || line.trim().is_empty() {
                continue;
            }
            let mut parts = line.split(',');
            let (Some(_id), Some(name), Some(_cat), Some(count_raw)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let count = count_raw.trim().parse::<u64>().unwrap_or(0);
            entries.push((name, count));
        }
        entries.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let mut list = Vec::with_capacity(entries.len());
        let mut by_name = HashMap::with_capacity(entries.len());
        let mut by_alnum: HashMap<String, Vec<usize>> = HashMap::with_capacity(entries.len());
        for (idx, (name, _)) in entries.into_iter().enumerate() {
            list.push(name);
            by_name.insert(name, idx);
            let alnum = normalize_alnum(name);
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

fn strip_outer_balanced_brackets(s: &str) -> Option<(&str, bool)> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let (open, close, is_paren) = match (bytes[0], bytes[bytes.len() - 1]) {
        (b'(', b')') => (b'(', b')', true),
        (b'{', b'}') => (b'{', b'}', false),
        (b'[', b']') => (b'[', b']', false),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            if let Some(ch) = s[i..].chars().next() {
                i += ch.len_utf8();
            }
            continue;
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return (i == bytes.len() - 1).then_some((s[1..bytes.len() - 1].trim(), is_paren));
            }
        }
        i += 1;
    }
    None
}

fn strip_sd_paren_weight(s: &str) -> &str {
    let Some((head, tail)) = s.rsplit_once(':') else {
        return s;
    };
    let head_trim = head.trim_end();
    let tail_trim = tail.trim();
    if !head_trim.is_empty()
        && !head_trim.ends_with(':')
        && !tail_trim.is_empty()
        && tail_trim.parse::<f64>().is_ok_and(f64::is_finite)
    {
        head_trim
    } else {
        s
    }
}

fn unescape_prompt_brackets(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if matches!(next, '(' | ')' | '[' | ']' | '{' | '}') {
                    out.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

pub(crate) fn unwrap_prompt_tag_emphasis(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let before = s;
        if let Some(open) = s.find("::") {
            let prefix = s[..open].trim();
            if !prefix.is_empty() && prefix.parse::<f64>().is_ok_and(f64::is_finite) {
                s = s[open + 2..].trim();
                if let Some(stripped) = s.strip_suffix("::") {
                    s = stripped.trim();
                }
            }
        }
        if let Some((inner, is_paren)) = strip_outer_balanced_brackets(s) {
            s = if is_paren {
                strip_sd_paren_weight(inner)
            } else {
                inner
            };
            s = s.trim();
        }
        if s == before {
            break;
        }
    }
    unescape_prompt_brackets(s)
}

/// Suggests canonical punctuation variants (e.g. `v_shaped_eyebrows` -> `v-shaped_eyebrows`,
/// `star_symbol` -> `star_(symbol)`) without nagging about valid tags absent from the small local table.
pub fn lint_tag_candidate(raw: &str) -> Option<(&'static str, Vec<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('@') {
        return None;
    }
    let unwrapped = unwrap_prompt_tag_emphasis(trimmed);
    let s = unwrapped.trim();
    if s.is_empty()
        || s.contains('.')
        || s.contains("{{")
        || s.len() > 40
        || s.split_whitespace().count() > 4
    {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("artist:")
        || lower.starts_with("character:")
        || lower.starts_with("copyright:")
        || lower.starts_with("score_")
        || (lower.starts_with("year ") && lower[5..].trim().chars().all(|c| c.is_ascii_digit()))
    {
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
                let name = idx.list[pos].to_string();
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

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_format_typos_are_suggested_without_false_positive_unknown_tag_noise() {
        let fmt_hit = lint_tag_candidate("v_shaped_eyebrows").unwrap();
        assert_eq!(fmt_hit.0, "DANBOORU_TAG_FORMAT");
        assert_eq!(
            fmt_hit.1.first().map(String::as_str),
            Some("v-shaped_eyebrows")
        );

        let paren_hit = lint_tag_candidate("star_symbol").unwrap();
        assert_eq!(paren_hit.0, "DANBOORU_TAG_FORMAT");
        assert_eq!(
            paren_hit.1.first().map(String::as_str),
            Some("star_(symbol)")
        );

        // Unlisted mid-tail tags and prose never emit noisy false-positive warnings.
        assert!(lint_tag_candidate("custom_unlisted_midtail_tag").is_none());
        assert!(lint_tag_candidate("long hair").is_none());
        assert!(lint_tag_candidate("0.65::artist:yoneyama mai ::").is_none());
        assert!(lint_tag_candidate("Warm sunlit apartment living room.").is_none());
        assert!(lint_tag_candidate("shimakaze (kancolle) (cosplay)").is_none());
        assert!(lint_tag_candidate(r"hoshino \(blue archive\)").is_none());

        for wrapped in [
            "0.65::v_shaped_eyebrows ::",
            "(v_shaped_eyebrows:1.2)",
            "{{v_shaped_eyebrows}}",
        ] {
            let hit = lint_tag_candidate(wrapped)
                .unwrap_or_else(|| panic!("expected DANBOORU_TAG_FORMAT for '{wrapped}'"));
            assert_eq!(hit.0, "DANBOORU_TAG_FORMAT");
            assert_eq!(hit.1.first().map(String::as_str), Some("v-shaped_eyebrows"));
        }
    }
}
