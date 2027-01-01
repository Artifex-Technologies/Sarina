//! Not in Go (SAR-171): the conversation marker of the core, the same marker the spoken-question program keeps
//! (`packaging/voice/src/convmark.rs`, docs/CONTRACTS.md "The spoken-question programs"): a file `conv-NAME.session` in
//! `$XDG_RUNTIME_DIR/labyrinth-sarina`, which Heimdall reads (names and times only) and holds its advisories while one
//! is less than ten minutes old, so they do not load the model while someone talks to Sarina. The app host
//! (`sarina app-host`) keeps one while a run is in progress or a window has a conversation open; the interactive
//! `sarina chat` keeps one while it runs ([`Once`]). Both are made empty and kept fresh by making their time now every
//! [`REFRESH`]; Heimdall never reads what they hold. A program that is in one saved conversation writes its session's id
//! into its marker, as the voice program does, so the app host and the console delete none that another program is in
//! ([`elsewhere`]).
//!
//! A program that goes on with a saved conversation for one turn (the service, the web console, `sarina resume ID PROMPT`)
//! keeps [`Once::turn`]'s marker meanwhile: `turn-KIND.PID-NANOS.session`, made before the conversation's file is read.
//! Heimdall does not count that name: such a turn can be asked for by a program, by Heimdall itself too, and must not
//! hold up its advisories. A new conversation has no marker: nobody can name it before its file is there, and that is
//! written when the turn is over.
//!
//! The voice crate's module is not shared: that crate depends on no part of the core, and the core on none of it. The
//! rules are the same and stricter in one place: nothing here follows a link, waits on a named pipe or writes a file that
//! is not this account's own regular file, and that holds for the folders too: the run-time folder and its
//! `labyrinth-sarina` are opened without following a link (each refused when it is one, or when the folder is not this
//! account's), and the marker is made, touched and removed through the folder's descriptor, never by a path. A marker
//! whose name holds something else is left exactly as it is.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::time::Duration;

/// The folder in the run-time folder (the voice path's and the app host's).
pub const DIR: &str = "labyrinth-sarina";
/// How often a marker kept open has its time made now: well inside Heimdall's ten minutes.
pub const REFRESH: Duration = Duration::from_secs(60);
/// How long a marker counts after its time, or that of its `.last` (Heimdall's rule).
pub const FRESH: Duration = Duration::from_secs(600);
/// What a marker holds while its program is in no saved conversation and is making none ("": it may be making one).
pub const NONE: &str = "-";
/// The most of a marker that is read: a session's id has at most 64 characters.
const MOST: u64 = 256;
/// The app host's marker. A dot cannot be in the voice program's conversation ids (letters, digits, `-`, `_`), so no
/// spoken conversation shares the name, and Yggdrasil's panel, which removes `conv-ID.session` of its own ids, never
/// removes it.
pub const HOST: &str = "conv-app.session";

/// How the name of a turn's marker begins ([`Once::turn`]); Heimdall counts only names that begin with `conv-`.
const TURN: &str = "turn-";

/// The flags a name is opened with before it is known to be a regular file: a link is not followed, a named pipe is not
/// waited on, and a terminal does not become this program's own.
const NOT_A_FILE_SAFE: libc::c_int = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC;

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn cstr(s: &str) -> Option<CString> {
    CString::new(s).ok()
}

/// The status of an open descriptor.
fn fstat(fd: &OwnedFd) -> Option<libc::stat> {
    // SAFETY: a zeroed stat is a valid value for fstat to fill in.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fd is open; st is ours.
    (unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } == 0).then_some(st)
}

/// `name` opened in the folder `at` (None: an absolute path) with `flags`; the descriptor, or the error number.
fn open_at(at: Option<&OwnedFd>, name: &str, flags: libc::c_int, mode: libc::c_uint) -> Result<OwnedFd, i32> {
    let c = cstr(name).ok_or(libc::EINVAL)?;
    let dirfd = at.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    // SAFETY: a NUL-terminated name; the descriptor is owned by the OwnedFd below.
    let fd = unsafe { libc::openat(dirfd, c.as_ptr(), flags, mode) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
    }
    // SAFETY: fd was just opened and is owned here.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A folder of this account, opened in `at` without following a link.
fn own_folder(at: Option<&OwnedFd>, name: &str) -> Option<OwnedFd> {
    let fd = open_at(at, name, libc::O_RDONLY | libc::O_DIRECTORY | NOT_A_FILE_SAFE, 0).ok()?;
    let st = fstat(&fd)?;
    (st.st_mode & libc::S_IFMT == libc::S_IFDIR && st.st_uid == euid()).then_some(fd)
}

/// The markers' folder, `RUNTIME/labyrinth-sarina` (made 0700 when missing and `make`), opened: None when `runtime` is
/// not an absolute path, or it or the folder is missing, a link, not a folder, or not this account's.
pub fn folder(runtime: &str, make: bool) -> Option<OwnedFd> {
    if !runtime.starts_with('/') {
        return None;
    }
    let rt = own_folder(None, runtime)?;
    if make {
        let c = cstr(DIR)?;
        // SAFETY: a NUL-terminated name in an open folder. An error (it is there already) is decided by the open below.
        unsafe { libc::mkdirat(rt.as_raw_fd(), c.as_ptr(), 0o700) };
    }
    own_folder(Some(&rt), DIR)
}

/// Whether `name` is a marker's name: `conv-` (as Heimdall picks them) or `turn-` at the start, `.session` at the end, one
/// name.
fn marker_name(name: &str) -> bool {
    let rest = name.strip_prefix("conv-").or_else(|| name.strip_prefix(TURN)).and_then(|r| r.strip_suffix(".session"));
    rest.is_some_and(|r| !r.is_empty() && !r.contains('/'))
}

/// Whether `name` is the marker of a turn whose program is gone: it was killed and could not remove it.
fn ended(name: &str) -> bool {
    let pid = name.strip_prefix(TURN).and_then(|r| r.split_once('.')).and_then(|(_, r)| r.split_once('-'));
    let Some(pid) = pid.and_then(|(p, _)| p.parse::<i32>().ok()).filter(|p| *p > 0) else { return false };
    // SAFETY: signal 0 is not sent; it only asks whether the process is there.
    (unsafe { libc::kill(pid, 0) }) != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// The names in the open folder `dir`; an error when it cannot be listed whole.
fn names(dir: &OwnedFd) -> std::io::Result<Vec<std::ffi::OsString>> {
    std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?.map(|e| e.map(|e| e.file_name())).collect()
}

/// What is under `name` in the folder `dir`, as far as a marker goes.
enum Under {
    Nothing,
    /// this account's own regular file, open to read
    Mine(OwnedFd),
    /// a link, a folder, a pipe, another account's file, or a name that cannot be opened
    Other,
}

fn look(dir: &OwnedFd, name: &str) -> Under {
    match open_at(Some(dir), name, libc::O_RDONLY | NOT_A_FILE_SAFE, 0) {
        Err(e) if e == libc::ENOENT => Under::Nothing,
        Err(_) => Under::Other,
        Ok(fd) => match fstat(&fd) {
            Some(st) if st.st_mode & libc::S_IFMT == libc::S_IFREG && st.st_uid == euid() => Under::Mine(fd),
            _ => Under::Other,
        },
    }
}

/// The marker `name` in `RUNTIME/labyrinth-sarina` kept: made empty (0600) when missing, its time made now (through the
/// descriptor that was checked, never by name) when it is this account's own regular file. False when there is no
/// usable folder, the name is not a marker's, or something else is under it (then nothing is written).
pub fn keep(runtime: &str, name: &str) -> bool {
    if !marker_name(name) {
        return false;
    }
    let Some(dir) = folder(runtime, true) else { return false };
    match look(&dir, name) {
        Under::Mine(fd) => {
            // both times now (a null list): allowed on a descriptor of the file's owner, even one opened to read
            // SAFETY: fd is open.
            unsafe { libc::futimens(fd.as_raw_fd(), std::ptr::null()) == 0 }
        }
        Under::Nothing => {
            let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | NOT_A_FILE_SAFE;
            open_at(Some(&dir), name, flags, 0o600).is_ok()
        }
        Under::Other => false,
    }
}

/// Writes which saved conversation its program is in into the marker `name`: the session's id, [`NONE`], or "" while it
/// may be making one. Only while that is still this account's own regular file.
pub fn note(runtime: &str, name: &str, id: &str) {
    let Some(dir) = folder(runtime, false) else { return };
    let Ok(fd) = open_at(Some(&dir), name, libc::O_WRONLY | NOT_A_FILE_SAFE, 0) else { return };
    let mut f = std::fs::File::from(fd);
    if own_time(&f).is_some() && f.set_len(0).is_ok() {
        let _ = std::io::Write::write_all(&mut f, id.as_bytes());
    }
}

/// The marker `name` removed when it is this account's own regular file; anything else under the name is left, and no
/// folder is made.
pub fn remove(runtime: &str, name: &str) {
    if !marker_name(name) {
        return;
    }
    let Some(dir) = folder(runtime, false) else { return };
    if let Under::Mine(_) = look(&dir, name) {
        if let Some(c) = cstr(name) {
            // SAFETY: a NUL-terminated name in an open folder.
            unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
        }
    }
}

/// What the other programs' markers say about one saved conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elsewhere {
    /// none of them is in it
    Free,
    /// one is in it
    InUse,
    /// one is in a conversation it does not name (a new one), or what is there cannot be read: it may be this one
    Unknown,
}

/// Whether another program is in the conversation saved as `id`, by the fresh markers in `RUNTIME/labyrinth-sarina` (all
/// but `own`, the asking program's own; a turn's counts only while its program is there). Only this account's own regular
/// files are read, never through a link: the programs keep no marker under a name that is something else, nor in a folder
/// that is a link or another account's.
pub fn elsewhere(runtime: &str, id: &str, own: Option<&str>) -> Elsewhere {
    let Some(dir) = folder(runtime, false) else { return Elsewhere::Free };
    let Ok(names) = names(&dir) else { return Elsewhere::Unknown };
    let mut out = Elsewhere::Free;
    for name in &names {
        let Some(name) = name.to_str().filter(|n| marker_name(n) && Some(*n) != own && !ended(n)) else { continue };
        let fd = match open_at(Some(&dir), name, libc::O_RDONLY | NOT_A_FILE_SAFE, 0) {
            Ok(fd) => fd,
            Err(libc::ENOENT | libc::ELOOP) => continue,
            Err(_) => {
                out = Elsewhere::Unknown;
                continue;
            }
        };
        let file = std::fs::File::from(fd);
        let Some(at) = own_time(&file) else { continue };
        let last = open_at(Some(&dir), &format!("{name}.last"), libc::O_RDONLY | NOT_A_FILE_SAFE, 0).ok();
        let at = at.max(last.and_then(|fd| own_time(&std::fs::File::from(fd))).unwrap_or(at));
        // a time ahead of the clock counts as now
        if at.elapsed().is_ok_and(|age| age >= FRESH) {
            continue;
        }
        let mut held = String::new();
        let read = std::io::Read::read_to_string(&mut std::io::Read::take(file, MOST), &mut held);
        let held = held.trim();
        if held == id {
            return Elsewhere::InUse;
        }
        if read.is_err() || (held != NONE && !crate::session::valid_id(held)) {
            out = Elsewhere::Unknown;
        }
    }
    out
}

/// When this account's own regular file last changed; None for anything else.
fn own_time(f: &std::fs::File) -> Option<std::time::SystemTime> {
    let m = f.metadata().ok()?;
    (m.is_file() && std::os::unix::fs::MetadataExt::uid(&m) == euid()).then(|| m.modified().ok()).flatten()
}

/// The marker of a program that is a conversation for as long as it runs (the interactive `sarina chat`), or for one turn
/// ([`Once::turn`]): `conv-KIND.PID-NANOS.session`, made at the start, its time made now every `refresh` by a thread of its
/// own, removed when this is dropped. Left behind only when the program is killed (SIGKILL, or a SIGTERM it does not take);
/// then it stops counting for Heimdall ten minutes after its last refresh.
#[derive(Debug)]
pub struct Once {
    runtime: String,
    name: String,
    stop: Option<Sender<()>>,
    keeper: Option<std::thread::JoinHandle<()>>,
}

impl Once {
    /// The marker made; None when it cannot be (no usable run-time folder, something already under the name: then
    /// nothing is written or removed).
    pub fn start(runtime: &str, kind: &str, refresh: Duration) -> Option<Once> {
        Once::named(runtime, &format!("conv-{kind}"), refresh)
    }

    /// The marker of a turn in the conversation saved as `id`, which it names: `turn-KIND.PID-NANOS.session`. None as for
    /// [`Once::start`]. What turns that were killed have left is removed.
    pub fn turn(runtime: &str, kind: &str, id: &str) -> Option<Once> {
        let left = folder(runtime, false).and_then(|dir| names(&dir).ok()).unwrap_or_default();
        for name in left.iter().filter_map(|n| n.to_str()).filter(|n| ended(n)) {
            remove(runtime, name);
        }
        let once = Once::named(runtime, &format!("{TURN}{kind}"), REFRESH)?;
        once.note(id);
        Some(once)
    }

    fn named(runtime: &str, prefix: &str, refresh: Duration) -> Option<Once> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let name = format!("{prefix}.{}-{nanos}.session", std::process::id());
        let dir = folder(runtime, true)?;
        if !matches!(look(&dir, &name), Under::Nothing) || !keep(runtime, &name) {
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (rt, n) = (runtime.to_owned(), name.clone());
        let keeper = std::thread::Builder::new()
            .name("conv-marker".into())
            .spawn(move || loop {
                match rx.recv_timeout(refresh) {
                    Err(RecvTimeoutError::Timeout) => {
                        keep(&rt, &n);
                    }
                    _ => return,
                }
            })
            .ok();
        Some(Once { runtime: runtime.to_owned(), name, stop: Some(tx), keeper })
    }

    /// [`note`] in this marker.
    pub fn note(&self, id: &str) {
        note(&self.runtime, &self.name, id);
    }

    /// The marker's name in the folder.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(k) = self.keeper.take() {
            let _ = k.join();
        }
        remove(&self.runtime, &self.name);
    }
}
