//! The conversation marker: `conv-ID.session` in `$XDG_RUNTIME_DIR/labyrinth-sarina`, which Heimdall reads (names and
//! times only) so its advisories do not load the model while someone is talking to Sarina (docs/CONTRACTS.md, "The
//! spoken-question programs"). A conversation's marker holds the id of its session once the first turn has made one, and
//! is empty before that: it is made before the first question is passed on, so the first answer is covered too. A
//! question asked without a conversation gets a marker of its own for as long as it runs (`conv-once-...`), removed when
//! the program ends.
//!
//! Not in the Python script, which wrote the marker only after the first answer, followed a link under its name and wrote
//! none for a question without a conversation. Nothing here follows a link, waits on a named pipe or writes a file that is
//! not this account's own regular file; a marker that is something else is left exactly as it is. The core's rule for the
//! folders holds too (`rust/sarina/src/convmark.rs`): the run-time folder and its `labyrinth-sarina` are opened without
//! following a link (each refused when it is one, or when the folder is not this account's), and every marker is made,
//! read, written and removed through the folder's descriptor, never by a path.

use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// The flags a name is opened with before it is known to be a regular file: a link is not followed, a named pipe is not
/// waited on, and a terminal does not become this program's own.
const NOT_A_FILE_SAFE: libc::c_int = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY;

/// What is under a marker's name.
enum Found {
    /// Nothing.
    Missing,
    /// This account's own regular file, and what it holds (as the Python read it: undecodable bytes replaced, newlines
    /// made "\n").
    Mine(String),
    /// Something else (a link, a folder, a pipe, another account's file) or a file that cannot be read: not a marker this
    /// program may use or write.
    NotMine,
}

/// The most a marker or a last turn's file may hold: more is not this program's (a session id is a few dozen bytes, a
/// spoken turn a few hundred).
pub const MOST: u64 = 64 * 1024;

/// The folder the markers are in, in the run-time folder.
const DIR: &str = "labyrinth-sarina";

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// The status of an open descriptor.
fn fstat(fd: &OwnedFd) -> Option<libc::stat> {
    // SAFETY: a zeroed stat is a valid value for fstat to fill in.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fd is open; st is ours.
    (unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } == 0).then_some(st)
}

/// `name` opened in the folder `at` (None: an absolute path) with `flags` (and NOT_A_FILE_SAFE); the descriptor, or the
/// error number.
fn open_at(at: Option<&OwnedFd>, name: &str, flags: libc::c_int, mode: libc::c_uint) -> Result<OwnedFd, i32> {
    let c = CString::new(name).map_err(|_| libc::EINVAL)?;
    let dirfd = at.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    // SAFETY: a NUL-terminated name; the descriptor is owned by the OwnedFd below.
    let fd = unsafe { libc::openat(dirfd, c.as_ptr(), flags | NOT_A_FILE_SAFE | libc::O_CLOEXEC, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
    }
    // SAFETY: fd was just opened and is owned here.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A folder of this account, opened in `at` without following a link.
fn own_folder(at: Option<&OwnedFd>, name: &str) -> Option<OwnedFd> {
    let fd = open_at(at, name, libc::O_RDONLY | libc::O_DIRECTORY, 0).ok()?;
    let st = fstat(&fd)?;
    (st.st_mode & libc::S_IFMT == libc::S_IFDIR && st.st_uid == euid()).then_some(fd)
}

/// The programs' own folder, `RUNTIME/labyrinth-sarina` (made 0700 when missing), opened: None when `runtime` is not an
/// absolute path, or it is missing, or it or the folder is a link, not a folder, or not this account's.
pub(crate) fn folder(runtime: &str) -> Option<OwnedFd> {
    if !runtime.starts_with('/') {
        return None;
    }
    let rt = own_folder(None, runtime)?;
    let c = CString::new(DIR).ok()?;
    // SAFETY: a NUL-terminated name in an open folder. An error (it is there already) is decided by the open below.
    unsafe { libc::mkdirat(rt.as_raw_fd(), c.as_ptr(), 0o700) };
    own_folder(Some(&rt), DIR)
}

/// `name` in the folder `dir`, opened with `flags` and kept only when it is this account's own regular file.
fn open_own(dir: &OwnedFd, name: &str, flags: libc::c_int) -> Result<Option<fs::File>, i32> {
    let fd = open_at(Some(dir), name, flags, 0o600)?;
    let own = fstat(&fd).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG && st.st_uid == euid());
    Ok(own.then(|| fs::File::from(fd)))
}

/// What is under `name` in the folder `dir`; a file of more than MOST bytes is NotMine. With `touch` a file of this
/// account's own gets its time made now, through the descriptor that was checked; its content is not touched.
fn read_own(dir: &OwnedFd, name: &str, touch: bool) -> Found {
    match open_own(dir, name, libc::O_RDONLY) {
        Err(libc::ENOENT) => Found::Missing,
        Ok(Some(f)) => {
            let mut b = Vec::new();
            match (&f).take(MOST + 1).read_to_end(&mut b) {
                Ok(n) if n as u64 <= MOST => {
                    if touch {
                        // both times now (a null list): allowed on a descriptor of the file's owner, even one opened to read
                        // SAFETY: f is open; a null list is what the call takes for "now".
                        unsafe { libc::futimens(f.as_raw_fd(), std::ptr::null()) };
                    }
                    Found::Mine(crate::py::universal_newlines(crate::py::decode_replace(&b)))
                }
                _ => Found::NotMine,
            }
        }
        _ => Found::NotMine,
    }
}

/// A conversation's marker (`conv-ID.session`) and its last turn (`conv-ID.session.last`), both reached through their
/// folder's descriptor only: a folder whose name changes hands meanwhile changes nothing for this turn.
#[derive(Debug)]
pub struct Conversation {
    dir: OwnedFd,
    name: String,
}

impl Conversation {
    /// The conversation `id` in `RUNTIME/labyrinth-sarina`, and what its marker holds: its time is made now, so a
    /// conversation taken up again after a long pause counts as open again before the question is passed on, and an empty
    /// one is made when there is none (mode 0666 less the umask, as the Python wrote it: the folder is this account's
    /// alone). None when there is no usable folder, as [`folder`] says, or something else is under the marker's name: the
    /// question is then one without a conversation.
    pub fn open(runtime: &str, id: &str) -> Option<(Conversation, String)> {
        let (dir, name) = (folder(runtime)?, format!("conv-{id}.session"));
        let held = match read_own(&dir, &name, true) {
            Found::Mine(t) => t,
            Found::Missing => {
                open_at(Some(&dir), &name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o666).ok()?;
                String::new()
            }
            Found::NotMine => return None,
        };
        Some((Conversation { dir, name }, held))
    }

    /// For the tests that call the turn's parts one by one: the conversation whose marker would be the file `state`.
    #[cfg(feature = "testhook")]
    pub fn at(state: &str) -> Option<Conversation> {
        let (dir, name) = state.rsplit_once('/')?;
        Some(Conversation { dir: own_folder(None, dir)?, name: name.to_string() })
    }

    /// Writes the session's id into the marker, which must still be this account's own regular file: one that was removed
    /// meanwhile (the conversation ended while the answer was written) is not made again.
    pub fn note_session(&self, sid: &str) {
        if let Ok(Some(f)) = open_own(&self.dir, &self.name, libc::O_WRONLY) {
            write_anew(f, sid);
        }
    }

    /// The question and answer of the turn before (not the Python's: a link or a file that is not this account's own is
    /// not read).
    pub fn last_turn(&self) -> Option<(String, String)> {
        let Found::Mine(t) = read_own(&self.dir, &format!("{}.last", self.name), false) else { return None };
        let (q, ans) = t.split_once('\n').unwrap_or((&t, ""));
        (!ans.is_empty()).then(|| (q.to_string(), ans.to_string()))
    }

    /// Keeps this turn for the next (not the Python's: never through a link, never waiting on a named pipe).
    pub fn save_turn(&self, question: &str, answer: &str) {
        if let Ok(Some(f)) = open_own(&self.dir, &format!("{}.last", self.name), libc::O_WRONLY | libc::O_CREAT) {
            write_anew(f, &format!("{}\n{}", question.replace('\n', " "), answer));
        }
    }
}

fn write_anew(mut f: fs::File, text: &str) {
    if f.set_len(0).is_ok() {
        let _ = f.write_all(text.as_bytes());
    }
}

/// The marker of a question asked without a conversation: there while the program runs, removed when this is dropped.
#[derive(Debug)]
pub struct Once {
    dir: OwnedFd,
    name: String,
}

impl Once {
    /// Makes `conv-once-PID-NANOS.session` in `RUNTIME/labyrinth-sarina` (the folder made, 0700, when missing); None when
    /// that cannot be done (no usable run-time folder, as [`folder`] says, or something already under the name: then
    /// nothing is written or removed). The turn goes on without a marker then, as the core's `sarina chat` does.
    pub fn start(runtime: &str) -> Option<Once> {
        let dir = folder(runtime)?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let name = format!("conv-once-{}-{}.session", std::process::id(), nanos);
        // 0666 less the umask, as a conversation's marker is made: the folder is this account's alone
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        open_at(Some(&dir), &name, flags, 0o666).ok()?;
        Some(Once { dir, name })
    }
}

impl Drop for Once {
    /// The marker removed through the folder's descriptor, when it is still this account's own regular file.
    fn drop(&mut self) {
        if let Ok(Some(_)) = open_own(&self.dir, &self.name, libc::O_RDONLY) {
            if let Ok(c) = CString::new(self.name.as_str()) {
                // SAFETY: a NUL-terminated name in an open folder.
                unsafe { libc::unlinkat(self.dir.as_raw_fd(), c.as_ptr(), 0) };
            }
        }
    }
}
