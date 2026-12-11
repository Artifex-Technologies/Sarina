//! Not in Go (SAR-138): the session folder watched (inotify), so a window's list of conversations is refreshed when a
//! session is written, renamed or removed (by a run of the host, by the voice path, by anyone), never by a timer. A burst
//! of changes is one `sessions_changed` event a quarter of a second after the first. A folder that does not exist yet
//! is watched once it does (`Watch::ensure`, after each run).

use std::ffi::CString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::host::Host;

/// A watch on one folder.
pub struct Watch {
    fd: i32,
    dir: String,
    wd: Mutex<Option<i32>>,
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
        let w = Arc::new(Watch { fd, dir: dir.to_owned(), wd: Mutex::new(None) });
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
        let Ok(c) = CString::new(self.dir.as_bytes()) else { return };
        // SAFETY: a NUL-terminated path and our own descriptor.
        let r = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK | libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW) };
        if r >= 0 {
            *wd = Some(r);
        }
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
            let mut gone = false;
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
                    if ev.mask & (libc::IN_IGNORED | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                        gone = true;
                    }
                    i += std::mem::size_of::<libc::inotify_event>() + ev.len as usize;
                }
            }
            if gone {
                *self.wd.lock().unwrap_or_else(|p| p.into_inner()) = None;
            }
            host.emit("", "sessions_changed", Vec::new());
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: our own descriptor, closed once.
        unsafe { libc::close(self.fd) };
    }
}
