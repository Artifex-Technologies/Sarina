//! Go: `stateDir` and `loadJSON`/`saveJSON` (reading.go), `configDir` (methods.go), `dataDir` (journal.go) and
//! `windowBinary` (view.go), in one place: the three folders the tarot program keeps its files in, and how a file is read
//! and written there. Folders are made with mode 0700 and files with 0600; a file is written beside itself and renamed, so
//! a reader never sees half of one.
//!
//! Not in Go: one writer at a time. Every spoken turn starts this program anew, and the server, the prefetch and the
//! window's `begin` can run at once; each reads a state file, changes it and writes it back. So every way in that writes
//! holds [`Store::lock`] from before its first read to after its last write (an exclusive `flock` on the state folder
//! itself, which leaves no file behind), and the file written beside the real one has a name of its writer's own, so two
//! writers never share it even when the lock could not be had.
//!
//! The Go program took the folders from the environment wherever it needed them; here they are read once into a [`Store`]
//! that every tool is handed, so a test names its own made-up folders and nothing reads the environment behind its back.
//! It must never fall back to a relative path: without a home folder there is no store.

use sarina::dirlock::{self, DirLock};
use sarina::gojson::{self, Value};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The window program's name: only the file of this name beside the server's own executable is ever started.
pub const WINDOW_PROGRAM: &str = "sarina-tarot-window";

/// How long a writer waits for another to finish: a tool call takes milliseconds, and Sarina gives one ten seconds.
pub const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether and how the tarot window may be opened.
#[derive(Clone, Debug, Default)]
pub struct Window {
    /// The window program beside this executable (None: where this executable is cannot be told).
    pub program: Option<PathBuf>,
    /// The session has a screen (`WAYLAND_DISPLAY` or `DISPLAY`).
    pub display: bool,
    /// The tools may open the window by themselves (off with `SARINA_TAROT_NO_WINDOW`).
    pub auto: bool,
}

/// Where the tarot program keeps its files.
#[derive(Clone, Debug)]
pub struct Store {
    /// reading.json, progress.json, view.json, window.pid and the live marker `active`.
    pub state: PathBuf,
    /// journal.jsonl and the card pictures (`cards/<id>.png`).
    pub data: PathBuf,
    /// settings.json.
    pub config: PathBuf,
    /// Sarina's notes, where finished readings go too (None: no vault is set up, or not by an absolute path).
    pub vault: Option<PathBuf>,
    pub window: Window,
}

/// A folder from an XDG variable: only an absolute path counts (the XDG rule), with the program's own folder under it.
fn xdg(get: &dyn Fn(&str) -> String, var: &str) -> Option<PathBuf> {
    let v = sarina::testguard::checked_dir(var, get(var));
    Path::new(&v).is_absolute().then(|| Path::new(&v).join("sarina-tarot"))
}

impl Store {
    /// The store the environment names: `SARINA_TAROT_STATE`, `SARINA_TAROT_DATA` and `SARINA_TAROT_CONFIG` as they are,
    /// else `sarina-tarot` under `XDG_STATE_HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, else under `~/.local/state`,
    /// `~/.local/share` and `~/.config`; and Sarina's vault, `SARINA_VAULT`.
    pub fn from_env() -> Result<Store, String> {
        let get = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
        let program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(WINDOW_PROGRAM)));
        Store::from_lookup(&get, program)
    }

    /// [`Store::from_env`] with the environment and the window program given.
    pub fn from_lookup(get: &dyn Fn(&str) -> String, program: Option<PathBuf>) -> Result<Store, String> {
        let home = sarina::testguard::checked_home(get("HOME"));
        let folder = |own: &str, xdg_var: &str, under_home: &[&str]| -> Result<PathBuf, String> {
            let named = get(own);
            if !named.is_empty() {
                if !Path::new(&named).is_absolute() {
                    return Err(format!("{own} must be an absolute path"));
                }
                return Ok(PathBuf::from(named));
            }
            if let Some(dir) = xdg(get, xdg_var) {
                return Ok(dir);
            }
            if !Path::new(&home).is_absolute() {
                return Err("there is no home folder to keep the tarot files in (HOME is not set)".to_owned());
            }
            let mut dir = PathBuf::from(&home);
            dir.extend(under_home);
            Ok(dir.join("sarina-tarot"))
        };
        Ok(Store {
            state: folder("SARINA_TAROT_STATE", "XDG_STATE_HOME", &[".local", "state"])?,
            data: folder("SARINA_TAROT_DATA", "XDG_DATA_HOME", &[".local", "share"])?,
            config: folder("SARINA_TAROT_CONFIG", "XDG_CONFIG_HOME", &[".config"])?,
            vault: Some(PathBuf::from(sarina::testguard::checked_dir("the vault", get(sarina::vault::tools::ENV_VAR))))
                .filter(|v| v.is_absolute()),
            window: Window {
                program,
                display: !get("WAYLAND_DISPLAY").is_empty() || !get("DISPLAY").is_empty(),
                auto: get("SARINA_TAROT_NO_WINDOW").is_empty(),
            },
        })
    }

    /// The one writer's lock, held until it is dropped: an exclusive lock on the state folder (made when it is missing).
    /// Whoever changes the tarot files takes it before reading what it is about to change: a tool call, the prefetch once
    /// it has something to do, the window's `begin`. None when the folder cannot be made or locked, or another writer
    /// still holds it after [`LOCK_WAIT`] (one that was stopped while it held it): the caller goes on without, as safe
    /// as before there was a lock, rather than not answer at all.
    pub fn lock(&self) -> Option<DirLock> {
        self.lock_within(LOCK_WAIT)
    }

    /// [`Store::lock`] with the longest wait given.
    pub fn lock_within(&self, wait: std::time::Duration) -> Option<DirLock> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.state).ok()?;
        dirlock::exclusive_within(self.state.as_os_str().as_bytes(), wait).ok()
    }

    /// A file of the state folder as JSON (None when it is missing or does not parse).
    pub fn read_state(&self, name: &str) -> Option<Value> {
        read_json(&self.state.join(name))
    }

    /// Writes a file of the state folder: compact JSON laid out as Go's `MarshalIndent(v, "", " ")`.
    pub fn write_state(&self, name: &str, compact: &str) -> Result<(), String> {
        write_private(&self.state.join(name), gojson::indent(compact, " ").as_bytes())
    }
}

/// A file as JSON (None when it is missing or does not parse).
pub fn read_json(path: &Path) -> Option<Value> {
    gojson::parse(&std::fs::read(path).ok()?).ok()
}

/// Writes a file only its owner can read, in a folder only its owner can enter: written whole beside itself, then renamed.
/// The file beside it is this writer's alone (the process and a count are in its name, and it must not be there yet), and
/// is taken away again when the write fails.
pub fn write_private(path: &Path, body: &[u8]) -> Result<(), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let fail = |what: &str, e: std::io::Error| format!("{what} {}: {e}", path.display());
    let dir = path.parent().ok_or_else(|| format!("{} has no folder", path.display()))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| fail("mkdir for", e))?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let tmp = dir.join(name);
    let create = || std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp);
    let mut f = match create() {
        // left by a process of the same number that was stopped in the middle: no one else's now
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => std::fs::remove_file(&tmp).and_then(|()| create()),
        other => other,
    }
    .map_err(|e| fail("write", e))?;
    let written = f.write_all(body).map_err(|e| fail("write", e));
    drop(f);
    let done = written.and_then(|()| std::fs::rename(&tmp, path).map_err(|e| fail("rename to", e)));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// A made-up store for tests, in a fresh folder under the system's temporary folder; the folder goes when it is dropped.
/// The window never opens by itself.
#[cfg(test)]
pub(crate) struct Scratch {
    pub store: Store,
    root: PathBuf,
}

#[cfg(test)]
impl Scratch {
    pub fn new(name: &str) -> Scratch {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("sarina-tarot-test-{}-{n}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store {
            state: root.join("state"),
            data: root.join("data"),
            config: root.join("config"),
            vault: None,
            window: Window::default(),
        };
        Scratch { store, root }
    }

    /// The folder the three made-up folders are in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every file under the made-up folders with what it holds, in path order: to show that nothing was written.
    pub fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.push((p.clone(), Vec::new()));
                    walk(&p, out);
                } else {
                    out.push((p.clone(), std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out.sort();
        out
    }
}

/// Writes a program for a test to run, through a child process. A test must never write a file and then run it: while
/// its own descriptor is open for writing, another test's thread can start a program, the child of that start holds a
/// copy of the descriptor until it runs its own program, and running the new file in that moment fails with "Text file
/// busy". Written by a child, no descriptor for writing is ever in this process.
#[cfg(test)]
pub(crate) fn write_program(path: &Path, body: &[u8]) {
    use std::process::{Command, Stdio};
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("/bin/sh");
    child.stdin.take().expect("a pipe").write_all(body).expect("the program's bytes");
    assert!(child.wait().expect("the writer").success(), "could not write {}", path.display());
}

#[cfg(test)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> String + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned()).unwrap_or_default()
    }

    #[test]
    fn the_folders_follow_the_environment() {
        let s = Store::from_lookup(&lookup(&[("HOME", "/home/someone")]), None).unwrap();
        assert_eq!(s.state, Path::new("/home/someone/.local/state/sarina-tarot"));
        assert_eq!(s.data, Path::new("/home/someone/.local/share/sarina-tarot"));
        assert_eq!(s.config, Path::new("/home/someone/.config/sarina-tarot"));
        assert!(s.window.auto && !s.window.display && s.window.program.is_none());

        let env =
            [("HOME", "/home/someone"), ("XDG_STATE_HOME", "/x/state"), ("XDG_DATA_HOME", "/x/data"), ("XDG_CONFIG_HOME", "/x/config")];
        let s = Store::from_lookup(&lookup(&env), None).unwrap();
        assert_eq!(
            (s.state, s.data, s.config),
            ("/x/state/sarina-tarot".into(), "/x/data/sarina-tarot".into(), "/x/config/sarina-tarot".into())
        );

        let env = [
            ("HOME", "/home/someone"),
            ("XDG_STATE_HOME", "/x/state"),
            ("SARINA_TAROT_STATE", "/t/s"),
            ("SARINA_TAROT_DATA", "/t/d"),
            ("SARINA_TAROT_CONFIG", "/t/c"),
            ("SARINA_TAROT_NO_WINDOW", "1"),
            ("DISPLAY", ":0"),
        ];
        let s = Store::from_lookup(&lookup(&env), Some("/usr/bin/sarina-tarot-window".into())).unwrap();
        assert_eq!((s.state, s.data, s.config), ("/t/s".into(), "/t/d".into(), "/t/c".into()));
        assert!(!s.window.auto && s.window.display);
    }

    #[test]
    fn no_relative_folder_is_ever_used() {
        // a relative XDG value is not a folder (the XDG rule): the home is used
        let s = Store::from_lookup(&lookup(&[("HOME", "/home/someone"), ("XDG_STATE_HOME", "state")]), None).unwrap();
        assert_eq!(s.state, Path::new("/home/someone/.local/state/sarina-tarot"));
        // no home and nothing else: an error, never the folder the program was started in
        assert!(Store::from_lookup(&lookup(&[]), None).is_err());
        assert!(Store::from_lookup(&lookup(&[("HOME", "relative")]), None).is_err());
        assert!(Store::from_lookup(&lookup(&[("HOME", "/h"), ("SARINA_TAROT_STATE", "../elsewhere")]), None).is_err());
    }

    #[test]
    fn files_are_private_and_replaced_whole() {
        let t = Scratch::new("private");
        t.store.write_state("reading.json", r#"{"active":true,"cards":[]}"#).unwrap();
        let path = t.store.state.join("reading.json");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\n \"active\": true,\n \"cards\": []\n}");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&t.store.state).unwrap().permissions().mode() & 0o777, 0o700);
        t.store.write_state("reading.json", r#"{"active":false}"#).unwrap();
        assert_eq!(sarina::gojson::parse(&std::fs::read(&path).unwrap()).unwrap(), t.store.read_state("reading.json").unwrap());
        let left: Vec<_> = std::fs::read_dir(&t.store.state).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["reading.json"], "the file written beside it is gone");
        // a file that is not JSON reads as nothing
        std::fs::write(&path, b"{not json").unwrap();
        assert!(t.store.read_state("reading.json").is_none() && t.store.read_state("missing.json").is_none());
        // a folder that cannot be made is an error, not a panic
        std::fs::write(t.root().join("file"), b"x").unwrap();
        assert!(write_private(&t.root().join("file").join("below").join("x.json"), b"{}").is_err());
        // a write that fails at the rename (a folder is in the way) leaves nothing beside it
        std::fs::create_dir(t.store.state.join("view.json")).unwrap();
        std::fs::write(t.store.state.join("view.json").join("x"), b"x").unwrap();
        assert!(t.store.write_state("view.json", "{}").is_err());
        let mut left: Vec<_> = std::fs::read_dir(&t.store.state).unwrap().flatten().map(|e| e.file_name()).collect();
        left.sort();
        assert_eq!(left, ["reading.json", "view.json"]);
    }

    /// Many writers of one file at once: each writes beside it under a name of its own, so every write succeeds and the
    /// file is always one writer's whole text (the Go program's one shared name lost writes to a failed rename).
    #[test]
    fn writers_at_once_never_share_the_file_beside() {
        let t = Scratch::new("writers");
        let path = t.store.state.join("view.json");
        let go = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for n in 0..8u8 {
                let (path, go) = (&path, &go);
                s.spawn(move || {
                    go.wait();
                    for _ in 0..200 {
                        write_private(path, &vec![b'a' + n; 4096]).unwrap();
                        let body = std::fs::read(path).unwrap();
                        assert!(body.len() == 4096 && body.iter().all(|b| *b == body[0]), "half of one file, half of another");
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(&t.store.state).unwrap().count(), 1);
    }

    #[test]
    fn the_lock_is_one_writers_and_is_never_waited_on_for_ever() {
        let t = Scratch::new("lock");
        assert!(!t.store.state.exists());
        let held = t.store.lock().expect("the first lock");
        assert_eq!(std::fs::metadata(&t.store.state).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::read_dir(&t.store.state).unwrap().count(), 0, "the lock leaves no file");
        let start = std::time::Instant::now();
        assert!(t.store.lock_within(std::time::Duration::from_millis(100)).is_none(), "two held it at once");
        assert!(start.elapsed() >= std::time::Duration::from_millis(100));
        drop(held);
        // had again, though not always at once: while another test's thread starts a program, the child of that start
        // holds a copy of every descriptor of this process, the lock's too, until it runs its own program
        assert!(t.store.lock_within(std::time::Duration::from_secs(5)).is_some());
        // a state folder that cannot be made: no lock, and no panic
        std::fs::write(t.root().join("file"), b"x").unwrap();
        let odd = Store { state: t.root().join("file").join("state"), ..t.store.clone() };
        assert!(odd.lock().is_none());
    }
}
