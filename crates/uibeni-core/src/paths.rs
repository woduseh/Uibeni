use std::{
    fs,
    path::{Path, PathBuf},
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
}
