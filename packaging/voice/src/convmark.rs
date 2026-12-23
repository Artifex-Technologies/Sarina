//! The conversation marker: `conv-ID.session` in `$XDG_RUNTIME_DIR/labyrinth-sarina`, which Heimdall reads (names and
//! times only) so its advisories do not load the model while someone is talking to Sarina (docs/CONTRACTS.md, "The
//! spoken-question programs"). A conversation's marker holds the id of its session once the first turn has made one, and
//! is empty before that: it is made before the first question is passed on, so the first answer is covered too. A
//! question asked without a conversation gets a marker of its own for as long as it runs (`conv-once-...`), removed when
//! the program ends.
//!
//! Not in the Python script, which wrote the marker only after the first answer, followed a link under its name and wrote
//! none for a question without a conversation. Nothing here follows a link, waits on a named pipe or writes a file that is
//! not this account's own regular file; a marker that is something else is left exactly as it is. The marker of a question
//! without a conversation ([`Once`]) keeps the core's rule for the folders too (`rust/sarina/src/convmark.rs`): the
//! run-time folder and its `labyrinth-sarina` are opened without following a link (each refused when it is one, or when
//! the folder is not this account's), and that marker is made and removed through the folder's descriptor, never by a
//! path.

use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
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
        // 0666 less the umask, as `create` makes a conversation's marker: the folder is this account's alone
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        open_at(Some(&dir), &name, flags, 0o666).ok()?;
        Some(Once { dir, name })
    }
}

impl Drop for Once {
    /// The marker removed through the folder's descriptor, when it is still this account's own regular file.
    fn drop(&mut self) {
        let Ok(fd) = open_at(Some(&self.dir), &self.name, libc::O_RDONLY, 0) else { return };
        if fstat(&fd).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG && st.st_uid == euid()) {
            if let Ok(c) = CString::new(self.name.as_str()) {
                // SAFETY: a NUL-terminated name in an open folder.
                unsafe { libc::unlinkat(self.dir.as_raw_fd(), c.as_ptr(), 0) };
            }
        }
    }
}
