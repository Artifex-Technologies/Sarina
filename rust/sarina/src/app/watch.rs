//! Not in Go (SAR-138): the session folder watched (inotify), so a window's list of conversations is refreshed when a
//! session is written, renamed or removed (by a run of the host, by the voice path, by anyone), never by a timer. A burst
//! of changes is one `sessions_changed` event a quarter of a second after the first. A folder that does not exist yet
//! is watched once it does (`Watch::ensure`, after each run).
//!
//! The vault's folders are watched the same way, on the same thread, once a client asked for the notes (SAR-264): the
//! host then looks at what changed and says `notes_changed` when a note did.

use std::collections::HashSet;
use std::ffi::CString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::host::Host;

/// A watch on the session folder, and on the vault's folders.
pub struct Watch {
    fd: i32,
    dir: String,
    wd: Mutex<Option<i32>>,
    vault: Mutex<HashSet<i32>>,
}

const MASK: u32 = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM | libc::IN_CLOSE_WRITE;

impl Watch {
    /// The folder's watch begun (if it exists), its events turned into `sessions_changed` on a thread of its own. None
    /// when the kernel gives no inotify descriptor (the list is then refreshed only by asking).
    pub fn start(host: Arc<Host>, dir: &str) -> Option<Arc<Watch>> {
        // SAFETY: inotify_init1 has no preconditions; the descriptor is owned by the Watch.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let w = Arc::new(Watch { fd, dir: dir.to_owned(), wd: Mutex::new(None), vault: Mutex::default() });
        w.ensure();
        let w2 = w.clone();
        std::thread::Builder::new().name("app-watch".into()).spawn(move || w2.pump(&host)).ok()?;
        Some(w)
    }

    /// Watches the folder if it is not watched yet and exists now.
    pub fn ensure(&self) {
        let mut wd = self.wd.lock().unwrap_or_else(|p| p.into_inner());
        if wd.is_some() {
            return;
        }
        *wd = self.add(self.dir.as_bytes());
    }

    fn add(&self, dir: &[u8]) -> Option<i32> {
        let c = CString::new(dir).ok()?;
        // SAFETY: a NUL-terminated path and our own descriptor.
        let r = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK | libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW) };
        (r >= 0).then_some(r)
    }

    /// Watches these folders of the vault and no others of it; whether one is new. (One the kernel gives no watch for is
    /// looked at only when a client asks.) A folder already watched keeps its watch.
    pub fn vault_dirs(&self, dirs: &[Vec<u8>]) -> bool {
        let mut old = self.vault.lock().unwrap_or_else(|p| p.into_inner());
        let now: HashSet<i32> = dirs.iter().filter_map(|d| self.add(d)).collect();
        let sessions = *self.wd.lock().unwrap_or_else(|p| p.into_inner());
        for wd in old.difference(&now).filter(|wd| Some(**wd) != sessions) {
            // SAFETY: our own descriptor; a watch the kernel already ended is an error that changes nothing.
            unsafe { libc::inotify_rm_watch(self.fd, *wd) };
        }
        let new = !now.is_subset(&old);
        *old = now;
        new
    }

    fn pump(&self, host: &Host) {
        let mut buf = [0u8; 8192];
        loop {
            let mut pfd = libc::pollfd { fd: self.fd, events: libc::POLLIN, revents: 0 };
            // SAFETY: one pollfd, owned here.
            let n = unsafe { libc::poll(&mut pfd, 1, 1000) };
            if n <= 0 {
                if host.lock().stopping {
                    return;
                }
                continue;
            }
            std::thread::sleep(Duration::from_millis(250));
            let (mut gone, mut sessions, mut vault) = (false, false, false);
            loop {
                // SAFETY: reads into our buffer of its length from our descriptor.
                let r = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
                if r <= 0 {
                    break;
                }
                // the folder itself removed or moved: watch it again when it is back
                let mut i = 0usize;
                let r = r as usize;
                while i + std::mem::size_of::<libc::inotify_event>() <= r {
                    // SAFETY: the kernel writes whole events; read_unaligned copes with the buffer's alignment.
                    let ev: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf[i..].as_ptr().cast()) };
                    // a full queue names no folder: both may have changed
                    let all = ev.mask & libc::IN_Q_OVERFLOW != 0;
                    let of_sessions = *self.wd.lock().unwrap_or_else(|p| p.into_inner()) == Some(ev.wd);
                    sessions |= all || of_sessions;
                    let ended = ev.mask & libc::IN_IGNORED != 0;
                    let mut dirs = self.vault.lock().unwrap_or_else(|p| p.into_inner());
                    vault |= all || if ended { dirs.remove(&ev.wd) } else { dirs.contains(&ev.wd) };
                    drop(dirs);
                    if of_sessions && ev.mask & (libc::IN_IGNORED | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                        gone = true;
                    }
                    i += std::mem::size_of::<libc::inotify_event>() + ev.len as usize;
                }
            }
            if gone {
                *self.wd.lock().unwrap_or_else(|p| p.into_inner()) = None;
            }
            if sessions {
                host.emit("", "sessions_changed", Vec::new());
            }
            if vault {
                host.look_at_notes();
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: our own descriptor, closed once.
        unsafe { libc::close(self.fd) };
    }
}
