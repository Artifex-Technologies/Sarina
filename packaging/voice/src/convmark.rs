//! The conversation marker: `conv-ID.session` in `$XDG_RUNTIME_DIR/labyrinth-sarina`, which Heimdall reads (names and
//! times only) so its advisories do not load the model while someone is talking to Sarina (docs/CONTRACTS.md, "The
//! spoken-question programs"). A conversation's marker holds the id of its session once the first turn has made one, and
//! is empty before that: it is made before the first question is passed on, so the first answer is covered too. A
//! question asked without a conversation gets a marker of its own for as long as it runs (`conv-once-...`), removed when
//! the program ends.
//!
//! Not in the Python script, which wrote the marker only after the first answer, followed a link under its name and wrote
//! none for a question without a conversation. Nothing here follows a link, waits on a named pipe or writes a file that is
//! not this account's own regular file; a marker that is something else is left exactly as it is.

use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// The flags a name is opened with before it is known to be a regular file: a link is not followed, a named pipe is not
/// waited on, and a terminal does not become this program's own.
const NOT_A_FILE_SAFE: libc::c_int = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY;

/// What is under a marker's name.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// Nothing.
    Missing,
    /// This account's own regular file, and what it holds (as the Python read it: undecodable bytes replaced, newlines
    /// made "\n").
    Mine(String),
    /// Something else (a link, a folder, a pipe, another account's file) or a file that cannot be read: not a marker this
    /// program may use or write.
    NotMine,
}

/// Opens `path` with `flags` (and NOT_A_FILE_SAFE), and keeps it only when it is this account's own regular file.
fn open_own(path: &str, flags: libc::c_int) -> io::Result<Option<fs::File>> {
    let c = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let fd = unsafe { libc::open(c.as_ptr(), flags | NOT_A_FILE_SAFE | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let f = unsafe { fs::File::from_raw_fd(fd) };
    let m = f.metadata()?;
    Ok((m.file_type().is_file() && m.uid() == unsafe { libc::geteuid() }).then_some(f))
}

/// The most a marker or a last turn's file may hold: more is not this program's (a session id is a few dozen bytes, a
/// spoken turn a few hundred).
pub const MOST: u64 = 64 * 1024;

/// What is under the name `path` (a last turn's file); a file of more than MOST bytes is NotMine.
pub fn read(path: &str) -> Found {
    read_own(path, false)
}

/// What is under the marker's name `path`, and when it is this account's own, its time made now through the descriptor
/// that was checked (never by name), so a conversation taken up again after a long pause counts as open again before
/// the question is passed on. The content is not touched.
pub fn read_and_touch(path: &str) -> Found {
    read_own(path, true)
}

fn read_own(path: &str, touch: bool) -> Found {
    match open_own(path, libc::O_RDONLY) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Found::Missing,
        Ok(Some(f)) => {
            let mut b = Vec::new();
            match (&f).take(MOST + 1).read_to_end(&mut b) {
                Ok(n) if n as u64 <= MOST => {
                    if touch {
                        // both times now (a null list): allowed on a descriptor of the file's owner, even one opened to read
                        unsafe { libc::futimens(std::os::fd::AsRawFd::as_raw_fd(&f), std::ptr::null()) };
                    }
                    Found::Mine(crate::py::universal_newlines(crate::py::decode_replace(&b)))
                }
                _ => Found::NotMine,
            }
        }
        _ => Found::NotMine,
    }
}

/// Makes an empty marker at `path` (mode 0666 less the umask, as the Python wrote it: the folder is this account's alone);
/// false when anything is there already or it cannot be made.
pub fn create(path: &str) -> bool {
    fs::OpenOptions::new().write(true).create_new(true).mode(0o666).custom_flags(libc::O_NOFOLLOW).open(path).is_ok()
}

/// Writes the session's id into the marker at `path`, which must still be this account's own regular file: one that was
/// removed meanwhile (the conversation ended while the answer was written) is not made again.
pub fn note_session(path: &str, sid: &str) {
    if let Ok(Some(mut f)) = open_own(path, libc::O_WRONLY) {
        if f.set_len(0).is_ok() {
            let _ = f.write_all(sid.as_bytes());
        }
    }
}

/// The marker of a question asked without a conversation: there while the program runs, removed when this is dropped.
#[derive(Debug)]
pub struct Once {
    path: String,
}

impl Once {
    /// Makes `conv-once-PID-NANOS.session` in `dir` (made, 0700, when missing); None when that cannot be done (no runtime
    /// folder, or something already under the name: then nothing is written or removed).
    pub fn start(dir: &str) -> Option<Once> {
        crate::py::makedirs(dir, 0o700).ok()?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let path = crate::py::join(dir, &format!("conv-once-{}-{}.session", std::process::id(), nanos));
        create(&path).then_some(Once { path })
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
