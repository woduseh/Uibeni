use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub fn strip_win_verbatim(raw: String) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else if let Some(unc) = raw.strip_prefix("//?/UNC/") {
        format!("//{unc}")
    } else if let Some(rest) = raw.strip_prefix("//?/") {
        rest.to_string()
    } else {
        raw
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

pub fn resolve_clean_abs_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let lexical = normalize_lexical(&absolute);
    let resolved = lexical
        .ancestors()
        .find_map(|part| {
            let ancestor = fs::canonicalize(part).ok()?;
            Some(ancestor.join(lexical.strip_prefix(part).ok()?))
        })
        .unwrap_or(lexical);
    PathBuf::from(strip_win_verbatim(resolved.to_string_lossy().to_string()))
}

pub fn path_to_clean_string(path: &Path) -> String {
    strip_win_verbatim(path.to_string_lossy().to_string())
}

pub fn clean_display_path(path: &Path) -> String {
    let resolved: PathBuf = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_to_clean_string(&resolved)
}

pub fn join_clean_path(base: &Path, rel: &str) -> String {
    let joined = base.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    path_to_clean_string(&joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_verbatim_and_unc_prefixes() {
        assert_eq!(
            strip_win_verbatim(r"\\?\C:\Users\wodus\atelier".to_string()),
            r"C:\Users\wodus\atelier"
        );
        assert_eq!(
            strip_win_verbatim(r"\\?\UNC\server\share\atelier".to_string()),
            r"\\server\share\atelier"
        );
        assert_eq!(
            strip_win_verbatim("//?/C:/Users/wodus/atelier".to_string()),
            "C:/Users/wodus/atelier"
        );
        assert_eq!(
            strip_win_verbatim("//?/UNC/server/share/atelier".to_string()),
            "//server/share/atelier"
        );
        assert_eq!(
            strip_win_verbatim("/home/user/atelier".to_string()),
            "/home/user/atelier"
        );
    }

    #[test]
    fn resolves_clean_absolute_path_without_dot_dot_or_verbatim_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("ateliers/hero");
        fs::create_dir_all(&nested).unwrap();

        let resolved = resolve_clean_abs_path(&nested.join("../../exports/native-work/images"));
        assert!(resolved.is_absolute());
        let text = path_to_clean_string(&resolved);
        assert!(!text.contains(".."), "unexpected '..' in {text}");
        assert!(!text.starts_with(r"\\?\"), "unexpected verbatim in {text}");
        assert!(
            text.ends_with(&format!(
                "exports{}native-work{}images",
                std::path::MAIN_SEPARATOR,
                std::path::MAIN_SEPARATOR
            )),
            "unexpected resolved path: {text}"
        );
    }
}
