use super::{sha256_hex, write_atomic, Result, UibeniError};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(UibeniError::Export(format!(
            "cannot read '{}': {err}",
            path.display()
        ))),
    }
}

pub(super) fn file_hash(path: &Path) -> Result<Option<String>> {
    Ok(read_optional(path)?.as_deref().map(sha256_hex))
}

pub(super) struct FileChange {
    pub path: PathBuf,
    pub expected_hash: Option<String>,
    pub contents: Option<Vec<u8>>,
}

impl FileChange {
    // Reuse the buffer slot for undo, retaining just one side of each change.
    fn apply(&mut self) -> Result<()> {
        let previous = read_optional(&self.path)?;
        if previous.as_deref().map(sha256_hex) != self.expected_hash {
            return Err(UibeniError::Export(format!(
                "file changed during export: '{}'",
                self.path.display()
            )));
        }
        match &self.contents {
            Some(bytes) => write_atomic(&self.path, bytes)?,
            None => fs::remove_file(&self.path)?,
        }
        self.expected_hash = self.contents.as_deref().map(sha256_hex);
        self.contents = previous;
        Ok(())
    }
}

pub(super) fn publish(
    mut changes: Vec<FileChange>,
    commit_ledger: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut applied = 0;
    let result = changes
        .iter_mut()
        .try_for_each(|file| {
            file.apply()?;
            applied += 1;
            Ok(())
        })
        .and_then(|()| commit_ledger());
    if let Err(err) = result {
        let mut rollback_errors = Vec::new();
        for file in changes[..applied].iter_mut().rev() {
            if let Err(restore_err) = file.apply() {
                rollback_errors.push(format!("{} ({restore_err})", file.path.display()));
            }
        }
        if !rollback_errors.is_empty() {
            return Err(UibeniError::Export(format!(
                "{err}. Could not restore {}",
                rollback_errors.join(", ")
            )));
        }
        return Err(err);
    }
    Ok(())
}
