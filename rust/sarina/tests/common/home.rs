//! The made-up home every test runs under: each integration test brings it in through `mod common;` (`tests/home_guard.rs`
//! checks that), and the crate's unit tests through `src/lib.rs`. Before `main`, while the test binary has one thread, it makes a folder of its own under the
//! temporary folder, points HOME and the XDG folders (DATA, CONFIG, STATE, CACHE, RUNTIME) at folders inside it, and
//! removes the variables that could name the owner's own Sarina files ([`DROPPED`]). So a test that resolves a home in
//! the process (a memory runtime with an empty `memory_home`, a command's default home) and every program a test starts
//! without clearing its environment see only made-up folders. A test that clears a program's environment gives it a
//! made-up HOME itself: [`env`], or a folder of the test's own. The folder goes when the binary exits.
//!
//! Why before `main` and not in a test: the environment belongs to the whole process and the harness runs tests on many
//! threads, so a test that set a variable would race every other test reading one. A function in `.init_array` runs in
//! the loader before `main`, before the harness starts a thread, and the variables never change after it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The variables pointed at the made-up folders, and each one's folder under [`top`].
pub const FOLDERS: [(&str, &str); 6] = [
    ("HOME", "home"),
    ("XDG_DATA_HOME", "xdg/data"),
    ("XDG_CONFIG_HOME", "xdg/config"),
    ("XDG_STATE_HOME", "xdg/state"),
    ("XDG_CACHE_HOME", "xdg/cache"),
    ("XDG_RUNTIME_DIR", "run"),
];

/// The variables that can name the owner's own Sarina files or folders: none of them is passed on to a test.
pub const DROPPED: [&str; 9] = [
    "SARINA_VAULT",
    "SARINA_SESSION_DIR",
    "SARINA_SESSION_DIRS",
    "SARINA_AGENTS_DIR",
    "SARINA_COUNCIL_FILE",
    "SARINA_MCP_FILE",
    "SARINA_POLICY_FILE",
    "SARINA_SKILLS_DIR",
    "SARINA_ADDONS_DIR",
];

static TOP: OnceLock<PathBuf> = OnceLock::new();

/// The made-up folders' top folder (links followed).
pub fn top() -> &'static Path {
    TOP.get().expect("the made-up home is made before main")
}

/// The made-up environment ([`FOLDERS`]), for a program started with a cleared environment.
pub fn env() -> Vec<(&'static str, PathBuf)> {
    FOLDERS.iter().map(|(var, rel)| (*var, top().join(rel))).collect()
}

extern "C" fn make_up() {
    use std::os::unix::fs::DirBuilderExt;
    let name = std::env::current_exe().ok().and_then(|p| Some(p.file_stem()?.to_string_lossy().into_owned())).unwrap_or_default();
    let top = std::env::temp_dir().join(format!("sarina-test-home-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let made = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&top).and_then(|()| top.canonicalize());
    let top = match made {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tests/common/home.rs: no made-up home at {}: {e}", top.display());
            std::process::abort();
        }
    };
    for (var, rel) in FOLDERS {
        let dir = top.join(rel);
        if let Err(e) = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir) {
            eprintln!("tests/common/home.rs: no made-up {var} at {}: {e}", dir.display());
            std::process::abort();
        }
        std::env::set_var(var, &dir);
    }
    for var in DROPPED {
        std::env::remove_var(var);
    }
    let _ = TOP.set(top);
    // SAFETY: remove is an extern "C" fn taking nothing, as atexit wants.
    unsafe { libc::atexit(remove) };
}

extern "C" fn remove() {
    if let Some(top) = TOP.get() {
        let _ = std::fs::remove_dir_all(top);
    }
}

#[used]
#[link_section = ".init_array"]
static MAKE_UP: extern "C" fn() = make_up;
