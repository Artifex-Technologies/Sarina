//! A folder that these programs write into, opened once and held: every file in it is then reached through the open
//! folder, never through its name again, so what was checked is what is written to. It is a folder of the vault (Talks,
//! Daily, Jokes, Entities, Security: [`open`]) or the programs' own in the run-time folder ([`in_runtime`]).
//!
//! For the vault the rule is the core's (rust/sarina/src/daily `folder`, vault `note_dir`): a folder of the vault's own is
//! used, and so is a link that stays inside the vault; a link that leads out of the vault, or nowhere, is refused, and
//! nothing is made or written where it points. Not in the Python scripts, which made and wrote the folder wherever a link
//! led.
//!
//! Nothing here follows a link under the name of a file it writes: a line is added to a regular file only, and a note is
//! replaced through a new file renamed over its name.

use crate::{convmark, py};
use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// A folder, open.
pub struct Folder {
    dir: fs::File,
}

/// How long [`Folder::lock`] waits: the core's own wait (dirlock::WAIT), many times what the slowest holder takes.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The flags a name is opened with before it is known to be a regular file: a link is not followed, a named pipe is
/// not waited on, and a terminal does not become this program's own.
const NOT_A_FILE_SAFE: libc::c_int = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY;

fn name_c(name: &str) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// 0 or an error, as the C library's calls answer.
fn done(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// openat(2) below an open folder; the descriptor is closed when a program is started.
fn open_at(dir: &fs::File, name: &str, flags: libc::c_int, mode: libc::mode_t) -> io::Result<fs::File> {
    let c = name_c(name)?;
    loop {
        // SAFETY: a NUL-ended name and a descriptor this module owns; the new descriptor is owned by the File
        let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags | libc::O_CLOEXEC, mode as libc::c_uint) };
        if fd >= 0 {
            // SAFETY: openat just returned it and nothing else holds it
            return Ok(unsafe { fs::File::from_raw_fd(fd) });
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Where an open folder is, its links resolved, as the kernel names it.
fn place(dir: &fs::File) -> io::Result<std::path::PathBuf> {
    fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

/// The vault's folder `name`, made when missing (as os.makedirs made it: 0o777 less the umask) and opened. `Ok(None)`
/// when it is a link that leads out of the vault or nowhere; an error when it cannot be made or opened for another
/// reason (a file in its place, no permission). The vault itself is taken as the operator named it, links and all.
pub fn open(vault: &str, name: &str) -> io::Result<Option<Folder>> {
    let root = fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY).open(vault)?;
    let c = name_c(name)?;
    // mkdirat makes nothing through a link, one that leads nowhere either: the name is then taken
    // SAFETY: a NUL-ended name and a descriptor this function owns
    let made = done(unsafe { libc::mkdirat(root.as_raw_fd(), c.as_ptr(), 0o777) });
    // SAFETY: as above; the buffer is the size the call fills
    let named = unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        done(libc::fstatat(root.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)).map(|()| st)
    };
    let is_link = matches!(&named, Ok(st) if st.st_mode & libc::S_IFMT == libc::S_IFLNK);
    let dir = match open_at(&root, name, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
        Ok(d) => d,
        // a link that leads nowhere, or round in a circle
        Err(_) if is_link => return Ok(None),
        Err(e) => {
            return Err(match made {
                Err(m) if m.kind() != io::ErrorKind::AlreadyExists => m,
                _ => e,
            })
        }
    };
    // the folder that was opened is the one the vault holds under this name, no link between them
    let own = match (&named, dir.metadata()) {
        (Ok(st), Ok(got)) => !is_link && st.st_dev == got.dev() && st.st_ino == got.ino(),
        _ => false,
    };
    if own {
        return Ok(Some(Folder { dir }));
    }
    // reached through a link (or the name changed hands meanwhile): where the open folder really is decides
    match (place(&root), place(&dir)) {
        (Ok(r), Ok(d)) if d.starts_with(&r) => Ok(Some(Folder { dir })),
        _ => Ok(None),
    }
}

/// `labyrinth-sarina` in the run-time folder `runtime`, where the programs keep what lasts a session, opened by the rule of
/// a question's marker ([`convmark::folder`]). None: nothing is kept.
pub fn in_runtime(runtime: &str) -> Option<Folder> {
    convmark::folder(runtime).map(|fd| Folder { dir: fs::File::from(fd) })
}

impl Folder {
    /// The one-writer lock of the folder, which several programs rewrite files in: an exclusive flock on the folder
    /// itself, the lock the core takes around its own writes there (rust/sarina/src/dirlock.rs, docs/VAULT.md). Held
    /// until the folder is dropped. False when it cannot be locked, or is still held by another after the wait (a
    /// writer that was stopped while it held it): the write then goes on without, so a spoken answer never hangs on it.
    pub fn lock(&self) -> bool {
        self.lock_within(LOCK_WAIT)
    }

    fn lock_within(&self, wait: std::time::Duration) -> bool {
        let start = std::time::Instant::now();
        let mut pause = std::time::Duration::from_micros(200);
        loop {
            // SAFETY: flock on a descriptor this folder owns
            if unsafe { libc::flock(self.dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return true;
            }
            match io::Error::last_os_error().kind() {
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock if start.elapsed() < wait => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(std::time::Duration::from_millis(20));
                }
                _ => return false,
            }
        }
    }

    /// The text of a file in the folder, as the core reads the day's note: a regular file only, and a byte that is not
    /// UTF-8 read as U+FFFD (universal newlines, as text mode reads it). Not the Python's, which ended the program on
    /// such a byte: a note somebody saved in another encoding costs a character, not the check-up. A link under the
    /// name is not followed (what it points at would be copied into the vault with the next write) and a named pipe is
    /// not waited on: an error, as a missing file is (NotFound).
    pub fn read_text(&self, name: &str) -> io::Result<String> {
        Ok(py::universal_newlines(py::decode_replace(&self.read(name)?)))
    }

    /// The bytes of a file in the folder, by the same rule.
    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut b = Vec::new();
        let mut f = open_at(&self.dir, name, libc::O_RDONLY | NOT_A_FILE_SAFE, 0)?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        f.read_to_end(&mut b)?;
        Ok(b)
    }

    /// Removes a name from the folder: a link itself, never what it leads to.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let c = name_c(name)?;
        // SAFETY: a NUL-ended name and the folder's own descriptor
        done(unsafe { libc::unlinkat(self.dir.as_raw_fd(), c.as_ptr(), 0) })
    }

    /// open(name, "a").write(text) on a file in the folder, `head` first when the file is new. Only a regular file is
    /// added to: a link under the name is not followed, and one that leads nowhere is not made.
    pub fn append_text(&self, name: &str, text: &str, head: &str) -> io::Result<()> {
        let (mut f, new) = self.open_append(name)?;
        if new {
            f.write_all(format!("{head}{text}").as_bytes())
        } else {
            f.write_all(text.as_bytes())
        }
    }

    /// open(name, "a"), then what `text` makes of the file's size then (0 for a new one) written to it: the same rule
    /// for what is added to as [`Folder::append_text`].
    pub fn append_sized(&self, name: &str, text: impl FnOnce(u64) -> String) -> io::Result<()> {
        let (mut f, _) = self.open_append(name)?;
        let size = f.metadata()?.len();
        f.write_all(text(size).as_bytes())
    }

    /// A regular file of the folder opened to add to, made when missing (as open(name, "a") makes it), and whether it
    /// was made by this call.
    fn open_append(&self, name: &str) -> io::Result<(fs::File, bool)> {
        let add = libc::O_WRONLY | libc::O_APPEND | NOT_A_FILE_SAFE;
        let (f, new) = match open_at(&self.dir, name, add, 0) {
            Ok(f) => (f, false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => match open_at(&self.dir, name, add | libc::O_CREAT | libc::O_EXCL, 0o666) {
                Ok(f) => (f, true),
                // another writer made it meanwhile
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (open_at(&self.dir, name, add, 0)?, false),
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e),
        };
        if !f.metadata()?.is_file() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        Ok((f, new))
    }

    /// A file in the folder written anew through `tmp` (a name in the same folder, made anew) renamed over it, so that
    /// a reader that takes no lock never finds the file empty or half written. A regular file keeps the mode it had; a
    /// link under the name is replaced by a file with a new file's mode, not the mode of what it pointed at.
    pub fn replace_text(&self, name: &str, tmp: &str, text: &str) -> io::Result<()> {
        let (name_c, tmp_c) = (name_c(name)?, name_c(tmp)?);
        let fd = self.dir.as_raw_fd();
        let _ = self.remove(tmp);
        // SAFETY (below): NUL-ended names and the folder's own descriptor
        let written = (|| {
            let mut f = open_at(&self.dir, tmp, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW, 0o666)?;
            f.write_all(text.as_bytes())?;
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(fd, name_c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } == 0
                && st.st_mode & libc::S_IFMT == libc::S_IFREG
            {
                done(unsafe { libc::fchmod(f.as_raw_fd(), st.st_mode & 0o7777) })?;
            }
            drop(f);
            done(unsafe { libc::renameat(fd, tmp_c.as_ptr(), fd, name_c.as_ptr()) })
        })();
        if written.is_err() {
            let _ = self.remove(tmp);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// A made-up vault under the temporary folder.
    fn vault(name: &str) -> String {
        let d = std::env::temp_dir().join(format!("sarina-voice-vaultdir-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.to_str().unwrap().to_string()
    }

    fn folder(vault: &str) -> Folder {
        open(vault, "Daily").expect("no error").expect("a folder of the vault's own")
    }

    #[test]
    fn the_folder_lock_is_held_by_one_at_a_time() {
        let v = vault("lock");
        let held = folder(&v);
        assert!(held.lock(), "the first lock");
        let got = Arc::new(AtomicBool::new(false));
        let (v2, got2) = (v.clone(), got.clone());
        let other = std::thread::spawn(move || {
            let second = folder(&v2);
            assert!(second.lock(), "the second lock");
            got2.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!got.load(Ordering::SeqCst), "two writers held the folder's lock at once");
        drop(held);
        other.join().unwrap();
        assert!(got.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&v);
    }

    #[test]
    fn a_folder_lock_that_is_never_let_go_is_not_waited_on_for_ever() {
        let v = vault("lock-held");
        let held = folder(&v);
        assert!(held.lock());
        let second = folder(&v);
        let start = std::time::Instant::now();
        assert!(!second.lock_within(std::time::Duration::from_millis(150)), "two held the folder at once");
        assert!(start.elapsed() >= std::time::Duration::from_millis(150), "gave up before the wait was over");
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "waited {:?}", start.elapsed());
        drop(held);
        assert!(second.lock_within(std::time::Duration::ZERO));
        let _ = fs::remove_dir_all(&v);
    }

    #[test]
    fn a_text_is_replaced_through_a_new_file_and_never_through_a_link() {
        let v = vault("replace");
        let d = folder(&v);
        let at = |name: &str| format!("{v}/Daily/{name}");
        let (path, tmp, other) = (at("note.md"), at(".daily-1.tmp"), format!("{v}/elsewhere"));
        // a new file; then a file that keeps its mode, with a link planted under the copy's name
        d.replace_text("note.md", ".daily-1.tmp", "one\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        fs::write(&other, "someone else's").unwrap();
        std::os::unix::fs::symlink(&other, &tmp).unwrap();
        d.replace_text("note.md", ".daily-1.tmp", "two\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two\n");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_to_string(&other).unwrap(), "someone else's");
        assert!(fs::symlink_metadata(&tmp).is_err(), "the copy was left behind");
        // a note that is a link is replaced by a file of its own, the link's target left as it was
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        d.replace_text("note.md", ".daily-1.tmp", "three\n").unwrap();
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_file());
        assert_eq!(fs::read_to_string(&other).unwrap(), "someone else's");
        let _ = fs::remove_dir_all(&v);
    }

    #[test]
    fn a_file_in_the_folders_place_is_an_error_and_a_missing_vault_too() {
        let v = vault("in-the-way");
        fs::write(format!("{v}/Daily"), "a file").unwrap();
        assert!(open(&v, "Daily").is_err());
        assert_eq!(fs::read_to_string(format!("{v}/Daily")).unwrap(), "a file");
        assert!(open(&format!("{v}/not-there"), "Daily").is_err());
        assert!(open(&v, "Dai\0ly").is_err());
        let _ = fs::remove_dir_all(&v);
    }

    #[test]
    fn a_line_is_not_added_to_what_is_not_a_regular_file() {
        let v = vault("append");
        let d = folder(&v);
        fs::create_dir(format!("{v}/Daily/folder.md")).unwrap();
        assert!(d.append_text("folder.md", "- a line\n", "").is_err());
        // a named pipe nobody reads is not waited on
        let pipe = CString::new(format!("{v}/Daily/pipe.md")).unwrap();
        // SAFETY: a NUL-ended name
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(d.append_text("pipe.md", "- a line\n", "").is_err());
        // nor is one that somebody reads written into, or read as the note
        let mut reader = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(format!("{v}/Daily/pipe.md")).unwrap();
        assert!(d.append_text("pipe.md", "- a line\n", "").is_err());
        let mut got = Vec::new();
        let _ = reader.read_to_end(&mut got);
        assert!(got.is_empty(), "written into the pipe: {got:?}");
        assert!(d.read_text("pipe.md").is_err());
        assert!(d.read_text("folder.md").is_err());
        assert_eq!(d.read_text("not-there.md").map_err(|e| e.kind()).unwrap_err(), io::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&v);
    }
}
