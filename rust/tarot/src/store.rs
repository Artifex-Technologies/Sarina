//! Go: `stateDir` and `loadJSON`/`saveJSON` (reading.go), `configDir` (methods.go), `dataDir` (journal.go) and
//! `windowBinary` (view.go), in one place: the three folders the tarot program keeps its files in, and how a file is read
//! and written there. Folders are made with mode 0700 and files with 0600; a file is written beside itself and renamed, so
//! a reader never sees half of one.
//!
//! The Go program took the folders from the environment wherever it needed them; here they are read once into a [`Store`]
//! that every tool is handed, so a test names its own made-up folders and nothing reads the environment behind its back.
//! It must never fall back to a relative path: without a home folder there is no store.

use sarina::gojson::{self, Value};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The window program's name: only the file of this name beside the server's own executable is ever started.
pub const WINDOW_PROGRAM: &str = "sarina-tarot-window";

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
    pub window: Window,
}

/// A folder from an XDG variable: only an absolute path counts (the XDG rule), with the program's own folder under it.
fn xdg(get: &dyn Fn(&str) -> String, var: &str) -> Option<PathBuf> {
    let v = get(var);
    Path::new(&v).is_absolute().then(|| Path::new(&v).join("sarina-tarot"))
}

impl Store {
    /// The store the environment names: `SARINA_TAROT_STATE`, `SARINA_TAROT_DATA` and `SARINA_TAROT_CONFIG` as they are,
    /// else `sarina-tarot` under `XDG_STATE_HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, else under `~/.local/state`,
    /// `~/.local/share` and `~/.config`.
    pub fn from_env() -> Result<Store, String> {
        let get = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
        let program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(WINDOW_PROGRAM)));
        Store::from_lookup(&get, program)
    }

    /// [`Store::from_env`] with the environment and the window program given.
    pub fn from_lookup(get: &dyn Fn(&str) -> String, program: Option<PathBuf>) -> Result<Store, String> {
        let home = get("HOME");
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
            window: Window {
                program,
                display: !get("WAYLAND_DISPLAY").is_empty() || !get("DISPLAY").is_empty(),
                auto: get("SARINA_TAROT_NO_WINDOW").is_empty(),
            },
        })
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
pub fn write_private(path: &Path, body: &[u8]) -> Result<(), String> {
    let fail = |what: &str, e: std::io::Error| format!("{what} {}: {e}", path.display());
    let dir = path.parent().ok_or_else(|| format!("{} has no folder", path.display()))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| fail("mkdir for", e))?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = dir.join(name);
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| fail("write", e))?;
    f.write_all(body).map_err(|e| fail("write", e))?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| fail("rename to", e))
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
        let store = Store { state: root.join("state"), data: root.join("data"), config: root.join("config"), window: Window::default() };
        Scratch { store, root }
    }

    /// The folder the three made-up folders are in.
    pub fn root(&self) -> &Path {
        &self.root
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
        assert!(!t.store.state.join("reading.json.tmp").exists());
        // a file that is not JSON reads as nothing
        std::fs::write(&path, b"{not json").unwrap();
        assert!(t.store.read_state("reading.json").is_none() && t.store.read_state("missing.json").is_none());
        // a folder that cannot be made is an error, not a panic
        std::fs::write(t.root().join("file"), b"x").unwrap();
        assert!(write_private(&t.root().join("file").join("below").join("x.json"), b"{}").is_err());
    }
}
