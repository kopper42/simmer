//! The sample recipes (`samples/` in the source tree, docs/BACKUP.md "Sample recipes"): twelve
//! recipes, their tag and category definitions and a few pictures, embedded in the binary by
//! build.rs and taken in through the ordinary Import, like a folder on the server.
//!
//! The files are written into a fresh temporary directory inside the data directory, staged
//! from there ([`crate::backup::Pending::stage_tree`]; the source is the binary itself, so
//! `IMPORT_ROOTS` does not apply), previewed or applied as one import, and the directory and
//! the staged upload are removed again, also when something fails. Every match the import
//! finds is kept as it is ("keep mine" for certain and probable matches), so a recipe of the
//! collection is never replaced or duplicated, and a second run adds nothing.

use std::path::Path;

use super::backup::{ImportReport, ImportRequest, ImportRights};
use super::AppService;
use crate::backup::{Choice, Choices, Origin};
use crate::error::{AppError, AppResult};
use crate::models::BulkOptions;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/samples.rs"));
}

/// The embedded files: (path inside `samples/`, bytes).
pub fn files() -> &'static [(&'static str, &'static [u8])] {
    generated::SAMPLES
}

/// How many recipes the set has.
pub fn recipe_count() -> usize {
    files().iter().filter(|(p, _)| p.ends_with(".cook")).count()
}

/// What the import reports as the place the recipes came from.
const PLACE: &str = "Simmer's sample recipes";

/// Write the embedded files below `dir`.
fn materialise(dir: &Path) -> std::io::Result<()> {
    for (rel, bytes) in files() {
        // the names come from the source tree; refuse anything that is not a plain relative path
        if rel.split('/').any(|c| c.is_empty() || c == "." || c == ".." || c.starts_with('.')) {
            return Err(std::io::Error::other(format!("unexpected sample file name {rel:?}")));
        }
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, bytes)?;
    }
    Ok(())
}

impl AppService {
    /// Preview (`dry_run`) or apply the import of the sample recipes for this caller. New
    /// recipes are added; a recipe the collection has already (by the import's duplicate
    /// rules) is left alone. Definitions are taken with `rights.modify`, as in every import.
    pub async fn import_samples(&self, rights: ImportRights, dry_run: bool) -> AppResult<ImportReport> {
        let rights = ImportRights { modify: rights.modify, accounts: false, admin: false };
        let data_dir = self.cfg.data_dir.clone();
        let staging = self.import_staging();
        let limits = self.import_limits();
        let principal = self.caller.principal.clone();
        // removed when it goes out of scope, on every path out of this function
        let tmp = tokio::task::spawn_blocking(move || -> AppResult<tempfile::TempDir> {
            std::fs::create_dir_all(&data_dir)?;
            let tmp = tempfile::Builder::new().prefix(".samples-").tempdir_in(&data_dir)?;
            materialise(tmp.path()).map_err(|e| AppError::Internal(format!("writing the sample recipes: {e}")))?;
            Ok(tmp)
        })
        .await
        .map_err(|e| AppError::Internal(format!("writing the sample recipes: {e}")))??;
        let staged = {
            let staging = staging.clone();
            let dir = tmp.path().to_path_buf();
            tokio::task::spawn_blocking(move || {
                staging.sweep();
                staging.check_room(0)?;
                let pending = staging.begin()?;
                let origin = Origin { path: Some(PLACE.into()), ..Default::default() };
                pending.stage_tree(&dir, PLACE, "samples", origin, &principal, &limits)
            })
            .await
            .map_err(|e| AppError::Internal(format!("reading the sample recipes: {e}")))?
        };
        let staged = match staged {
            Ok(s) => s,
            Err(e) => {
                drop(tmp);
                return Err(e);
            }
        };
        let req = ImportRequest { choices: Choices { on_certain: Some(Choice::KeepMine), on_probable: Some(Choice::KeepMine), ..Default::default() }, accounts: false };
        let opts = if dry_run { BulkOptions { preview: true, ..Default::default() } } else { BulkOptions::latest() };
        let res = self.backup_import(&staged.id, req, rights, opts).await;
        staging.remove_async(&staged.id).await;
        // the temporary directory is removed on the blocking pool too
        let _ = crate::blocking::unbounded(move || drop(tmp)).await;
        match &res {
            Ok(r) if !r.preview => tracing::info!(caller = %self.caller.principal, added = r.summary.added, kept = r.summary.kept, skipped = r.summary.skipped, failed = r.summary.failed, "sample recipes imported"),
            Ok(_) => {}
            Err(e) => tracing::warn!(caller = %self.caller.principal, error = %e, dry_run, "the sample recipes could not be imported"),
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_is_embedded_without_its_readme() {
        assert_eq!(recipe_count(), 12);
        assert!(files().iter().any(|(p, _)| *p == crate::taxonomy::DEFINITIONS_PATH));
        assert!(files().iter().all(|(p, _)| !p.ends_with(".md")));
        assert!(files().iter().filter(|(p, _)| p.starts_with("images/")).all(|(p, _)| crate::images::PicturePath::parse(p).is_some()));
    }

    #[test]
    fn they_are_written_as_files() {
        let dir = tempfile::tempdir().unwrap();
        materialise(dir.path()).unwrap();
        for (rel, bytes) in files() {
            assert_eq!(std::fs::read(dir.path().join(rel)).unwrap(), *bytes);
        }
    }
}
