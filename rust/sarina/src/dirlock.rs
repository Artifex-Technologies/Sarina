//! One writer at a time in a folder whose files several programs rewrite (not in Go, which had no lock): the vault's
//! Daily/ (`sarina daily-report`, the check-up, a vault write), its Talks/ (the spoken-question program appends,
//! `sarina vault-tidy` rewrites) and the folder of the memory review queue. The lock is an exclusive `flock` on the
//! folder itself, so nothing is left in a folder the owner browses and syncs, and a file replaced by a rename (a new
//! inode) is still covered. The programs in packaging/voice take the same lock (docs/VAULT.md).
//!
//! It must never be the reason a write fails or waits for ever: a folder that cannot be opened or locked (a file system
//! without `flock`) gives an error the caller may pass over, the write then being as safe as it was before there was a
//! lock; and whoever holds it only reads and writes files of that folder (the review queue's approval, which asks the
//! memory gate, is the longest).

use crate::goerr;
use crate::gopath;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

/// The lock, held until it is dropped (closing the folder releases it).
#[derive(Debug)]
pub struct DirLock {
    _dir: std::fs::File,
}

/// Waits for the exclusive lock on the folder `dir`.
pub fn exclusive(dir: &[u8]) -> Result<DirLock, String> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(gopath::os_path(dir))
        .map_err(|e| goerr::path("open", dir, &e))?;
    loop {
        // SAFETY: flock on a descriptor this function owns
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(DirLock { _dir: f });
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(goerr::path("flock", dir, &e));
        }
    }
}
