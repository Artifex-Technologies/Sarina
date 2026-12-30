//! Not in Go (SAR-267): a note as a person changed it in a window on this machine (the app host's `note_save`). The text is
//! written as it came, with nothing added; what stands on the disk must still be what the person began with; and a vault
//! that is a git repository keeps both, the text before (when it was in no commit yet) and the one after.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use sha2::{Digest, Sha256};

use super::write::{protected, run_quiet, Gate};
use super::{Vault, MAX_NOTE_BYTES};
use crate::gopath::{self, os_path};
use crate::gotext::{self, lossy};

/// Why a changed note was not saved.
#[derive(Debug, PartialEq)]
pub enum NotSaved {
    /// the file is not the one the person began with
    Changed,
    /// it may not be changed this way, or not to this text
    Refused(String),
    Failed(String),
}

/// What a note's bytes are told apart by.
pub fn version(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

impl Vault {
    /// The file of the note `path` with every link followed; None when that leads out of the vault or nowhere.
    pub fn note_file(&self, path: &str) -> Option<Vec<u8>> {
        let led = gopath::eval_symlinks(&gopath::join(&[self.root.as_bytes(), path.as_bytes()])).ok()?;
        let rel = gopath::rel(self.root.as_bytes(), &led).ok()?;
        (rel != b".." && !rel.starts_with(b"../")).then_some(led)
    }

    /// Whether the note `path`, whose file is `led`, is one Sarina may never change, by either of its names.
    pub fn is_protected(&self, path: &str, led: &[u8]) -> bool {
        // (a name that cannot be told is not taken for a free one)
        protected(path) || gopath::rel(self.root.as_bytes(), led).map_or(true, |real| protected(&lossy(&real)))
    }

    /// Puts `text` in the place of the note `path`, whose bytes had the version `was`.
    pub fn save_edit(&self, gate: Gate, path: &str, was: &str, text: &str) -> Result<(), NotSaved> {
        let refused = |why: &str| Err(NotSaved::Refused(why.into()));
        let failed = |e: std::io::Error| NotSaved::Failed(crate::goerr::text(&e));
        let Some(led) = self.note_file(path) else { return Err(NotSaved::Changed) };
        let real = lossy(&gopath::rel(self.root.as_bytes(), &led).map_err(NotSaved::Failed)?);
        if real.split('/').any(|part| part.starts_with('.')) {
            return refused("the note is in a hidden folder");
        }
        if self.is_protected(path, &led) {
            return refused("this note is protected: Sarina's programs never change it");
        }
        if gotext::trim_space(text).is_empty() {
            return refused("the note would be empty");
        }
        if text.len() as u64 > MAX_NOTE_BYTES {
            return refused("the note is too long");
        }
        if let Some(why) = gate(text) {
            return Err(NotSaved::Refused(why));
        }
        crate::testguard::allow(&led).map_err(NotSaved::Failed)?;
        // from looking at the file to its new copy in its place nobody else writes in this folder (crate::dirlock)
        let _lock = crate::dirlock::exclusive(&gopath::dir(&led)).map_err(NotSaved::Failed)?;
        let Ok(old) = crate::session::readfile::read_regular(&led, MAX_NOTE_BYTES) else { return Err(NotSaved::Changed) };
        if version(&old) != was {
            return Err(NotSaved::Changed);
        }
        if std::str::from_utf8(&old).map_or(true, |t| gate(t).is_some()) {
            return refused("what was shown is not all that stands in the file");
        }
        if old == text.as_bytes() {
            return Ok(());
        }
        self.keep(&real, &format!("{real} before it was changed in the window"));
        let mode = std::fs::metadata(os_path(&led)).map_err(failed)?.permissions().mode() & 0o777;
        let tmp = [&led[..], b".tmp"].concat();
        let _ = std::fs::remove_file(os_path(&tmp));
        let written = (|| {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(os_path(&tmp))?;
            f.write_all(text.as_bytes())?;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            f.sync_all()?;
            std::fs::rename(os_path(&tmp), os_path(&led))
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(os_path(&tmp));
            return Err(failed(e));
        }
        self.keep(&real, &format!("{real} changed in the window"));
        Ok(())
    }

    /// The one file `real` committed as it is now, in a vault that is a git repository; what else changed there, or
    /// waits to be committed, is left as it is.
    fn keep(&self, real: &str, message: &str) {
        if std::fs::metadata(os_path(&gopath::join(&[self.root.as_bytes(), b".git"]))).is_err() {
            return;
        }
        let Ok(git) = crate::tools::exec::look_path_go("git") else { return };
        let base =
            ["-C", self.root.as_str(), "--literal-pathspecs", "-c", "user.name=Sarina's window", "-c", "user.email=sarina@localhost"];
        if run_quiet(&git, &[&base[..], &["add", "--", real]].concat()) {
            run_quiet(&git, &[&base[..], &["commit", "-q", "-m", message, "--only", "--", real]].concat());
        }
    }
}

#[cfg(test)]
#[path = "edit_tests.rs"]
mod tests;
