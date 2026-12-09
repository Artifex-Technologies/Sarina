//! One writer at a time in a folder whose files several programs rewrite (not in Go, which had no lock): the vault's
//! Daily/ (`sarina daily-report`, the check-up, a vault write), its Talks/ (the spoken-question program appends,
//! `sarina vault-tidy` rewrites) and the folder of the memory review queue. The lock is an exclusive `flock` on the
//! folder itself, so nothing is left in a folder the owner browses and syncs, and a file replaced by a rename (a new
//! inode) is still covered. The programs in packaging/voice take the same lock (docs/VAULT.md).
//!
//! It must never be the reason a write fails or waits for ever: a folder that cannot be opened or locked (a file system
//! without `flock`), or that someone still holds after [`WAIT`] (a writer that was stopped while it held it), gives an
//! error the caller may pass over, the write then being as safe as it was before there was a lock; and whoever holds it
//! only reads and writes files of that folder (the review queue's approval, which asks the memory gate for at most
//! two seconds, is the longest), never while a person is asked something.

use crate::goerr;
use crate::gopath;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

/// The lock, held until it is dropped (closing the folder releases it).
#[derive(Debug)]
pub struct DirLock {
    _dir: std::fs::File,
}

/// How long a writer waits for a folder: many times what the slowest holder takes.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Waits for the exclusive lock on the folder `dir`, for at most [`WAIT`].
pub fn exclusive(dir: &[u8]) -> Result<DirLock, String> {
    exclusive_within(dir, WAIT)
}

/// [`exclusive`] with the longest wait given. The lock is asked for again and again rather than waited on in the
/// kernel, which has no wait with an end.
pub fn exclusive_within(dir: &[u8], wait: std::time::Duration) -> Result<DirLock, String> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(gopath::os_path(dir))
        .map_err(|e| goerr::path("open", dir, &e))?;
    let start = std::time::Instant::now();
    let mut pause = std::time::Duration::from_micros(200);
    loop {
        // SAFETY: flock on a descriptor this function owns
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(DirLock { _dir: f });
        }
        let e = std::io::Error::last_os_error();
        match e.kind() {
            std::io::ErrorKind::Interrupted => {}
            std::io::ErrorKind::WouldBlock if start.elapsed() < wait => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(std::time::Duration::from_millis(20));
            }
            _ => return Err(goerr::path("flock", dir, &e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_that_is_never_let_go_is_not_waited_on_for_ever() {
        let d = std::env::temp_dir().join(format!("sarina-dirlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let dir = d.to_str().unwrap().as_bytes();
        let held = exclusive(dir).expect("the first lock");
        let start = std::time::Instant::now();
        let e = exclusive_within(dir, std::time::Duration::from_millis(150)).expect_err("two held the folder at once");
        assert!(e.starts_with("flock "), "{e}");
        assert!(start.elapsed() >= std::time::Duration::from_millis(150), "gave up before the wait was over");
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "waited {:?}", start.elapsed());
        // let go, it is had at once; a folder that is not there is an error, not a wait
        drop(held);
        exclusive_within(dir, std::time::Duration::ZERO).expect("the lock once it is free");
        assert!(exclusive(&[dir, b"/not-there"].concat()).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
