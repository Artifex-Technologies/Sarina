//! Go: `go/testguard`. Keeps an eval run out of the owner's own notes. Under SARINA_TEST=1 (the eval runner sets it for every
//! case) the places Sarina keeps things between conversations (the vault and its Daily note, Talks and Jokes, mood history,
//! reflections, remembered facts) refuse a write outside the test's own folders: SARINA_TEST_ROOT (colon-separated; the
//! runner's work folder) and the system's temporary folder. A case that writes there works as before; a case that would
//! have written into the real vault gets an error instead, and the owner's notes stay as they were.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use crate::gopath;

pub const ENV: &str = "SARINA_TEST";
pub const ROOT_ENV: &str = "SARINA_TEST_ROOT";

fn getenv(name: &str) -> Vec<u8> {
    std::env::var_os(name).map(OsString::into_vec).unwrap_or_default()
}

/// An eval run.
pub fn active() -> bool {
    getenv(ENV) == b"1"
}

/// Go's `os.TempDir` on Linux: $TMPDIR, else /tmp.
pub fn temp_dir() -> Vec<u8> {
    let t = getenv("TMPDIR");
    if t.is_empty() {
        b"/tmp".to_vec()
    } else {
        t
    }
}

/// Ok when not under test, or when path lies inside a test root; otherwise an error naming the refusal.
pub fn allow(path: &[u8]) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
    if in_test_folders(path) {
        return Ok(());
    }
    Err(format!("not written: this is a test run ({ENV}=1), and {} is outside the test's folders", crate::gotext::lossy(path)))
}

/// Whether path lies in the temporary folder or a folder of SARINA_TEST_ROOT.
fn in_test_folders(path: &[u8]) -> bool {
    let p = resolve(path);
    let mut roots = vec![temp_dir()];
    roots.extend(getenv(ROOT_ENV).split(|&c| c == b':').filter(|r| !r.is_empty()).map(<[u8]>::to_vec));
    roots.iter().map(|r| resolve(r)).any(|r| p == r || p.len() > r.len() && p.starts_with(&r) && p[r.len()] == b'/')
}

/// Whether the program that starts the owner's apps may be run: in an eval run or a build for tests only a stand-in in the
/// test's own folders, so a test never starts a real app.
pub fn may_run(program: &str) -> bool {
    !(active() || cfg!(any(test, feature = "testhook"))) || in_test_folders(program.as_bytes())
}

/// Makes path absolute and follows links in the part that exists (a link must not lead a test out of its folder).
pub fn resolve(path: &[u8]) -> Vec<u8> {
    let p = match gopath::abs(path) {
        Ok(p) => p,
        Err(_) => return gopath::clean(path),
    };
    let mut rest: Vec<Vec<u8>> = Vec::new();
    let mut q = p.clone();
    loop {
        if let Ok(r) = gopath::eval_symlinks(&q) {
            let mut parts: Vec<&[u8]> = vec![&r];
            parts.extend(rest.iter().map(Vec::as_slice));
            return gopath::join(&parts);
        }
        let d = gopath::dir(&q);
        if q == d {
            return p;
        }
        rest.insert(0, gopath::base(&q));
        q = d;
    }
}

// ---- the real home ------------------------------------------------------------------------------------------------------
//
// A build for tests (the crate's own unit tests, and the `testhook` feature the integration tests and the differentials
// are built with) refuses to resolve Sarina's places from the account's real home: every resolver of a path under the home
// (memory, sessions and their notes, the vault, `~/.sarina`, the XDG folders and the runtime folder) hands the home or the
// folder it found to one of the functions below, which panic naming the rule instead of letting a test read or write the
// owner's real Sarina. "The real home" is the account's passwd entry (getpwuid_r of the real uid), never $HOME, which a
// test sets. In every other build the functions are the identity and compile away: no check, no message, no change.

/// $HOME as Go's `os.UserHomeDir` reads it ("" when it is unset or not UTF-8), through [`checked_home`].
#[inline(always)]
pub fn home() -> String {
    checked_home(std::env::var("HOME").unwrap_or_default())
}

/// $HOME's bytes ("" when it is unset), through [`checked_home`].
#[inline(always)]
pub fn home_bytes() -> Vec<u8> {
    checked_home(getenv("HOME"))
}

/// A home folder about to be used for Sarina's own files, wherever it came from (a flag, an option, an injected
/// environment, $HOME). In a build for tests it panics when the folder is the account's real home.
#[inline(always)]
pub fn checked_home<T: AsRef<[u8]>>(home: T) -> T {
    #[cfg(any(test, feature = "testhook"))]
    real::refuse_home(home.as_ref());
    home
}

/// A folder of Sarina's found without the home (an XDG folder, $XDG_RUNTIME_DIR, the vault, a session folder); `what`
/// names where it came from. In a build for tests it panics when the folder lies in the account's real home (outside the
/// temporary folder, SARINA_TEST_ROOT and the source tree the build came from), in its runtime folder (/run/user/UID), or in
/// the voice path's /var/lib/sarina, unless /var/lib is a tmpfs as in the made-up view the differentials run in.
#[inline(always)]
pub fn checked_dir<T: AsRef<[u8]>>(what: &str, dir: T) -> T {
    #[cfg(any(test, feature = "testhook"))]
    real::refuse_dir(what, dir.as_ref());
    #[cfg(not(any(test, feature = "testhook")))]
    let _ = what;
    dir
}

#[cfg(any(test, feature = "testhook"))]
pub use real::{real_home, RULE};

#[cfg(any(test, feature = "testhook"))]
mod real {
    use std::sync::OnceLock;

    use crate::gotext::lossy;

    /// The rule a refusal names.
    pub const RULE: &str = "tests never touch the real Sarina: give the test a made-up HOME";

    /// The account's real home: the passwd entry of the real uid, links followed; None when there is none.
    pub fn real_home() -> Option<&'static [u8]> {
        static HOME: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        HOME.get_or_init(passwd_home).as_deref()
    }

    fn passwd_home() -> Option<Vec<u8>> {
        let mut size = 4096usize;
        while size <= 1 << 20 {
            let mut buf = vec![0 as libc::c_char; size];
            // SAFETY: a zeroed passwd is a valid value for getpwuid_r to fill in.
            let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut found: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: getuid has no preconditions; getpwuid_r writes into pwd and buf (of the length given) only.
            let rc = unsafe { libc::getpwuid_r(libc::getuid(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut found) };
            if rc == libc::ERANGE {
                size *= 4;
                continue;
            }
            if rc != 0 || found.is_null() || pwd.pw_dir.is_null() {
                return None;
            }
            // SAFETY: pw_dir points into buf, NUL-terminated, while buf lives.
            let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }.to_bytes().to_vec();
            return (!dir.is_empty()).then(|| super::resolve(&dir));
        }
        None
    }

    /// Whether /var/lib/sarina would be the computer's own: the differentials give each case an empty tmpfs over /var/lib
    /// (parity/cli-differential.py), and no computer keeps its state in one.
    fn real_var_lib() -> bool {
        // SAFETY: a zeroed statfs is a valid value to fill in, and the path is NUL-terminated.
        let tmpfs = unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            libc::statfs(c"/var/lib".as_ptr(), &mut s) == 0 && s.f_type == libc::TMPFS_MAGIC
        };
        !tmpfs
    }

    fn within(p: &[u8], root: &[u8]) -> bool {
        p == root || root == b"/" || p.len() > root.len() && p.starts_with(root) && p[root.len()] == b'/'
    }

    pub fn refuse_home(home: &[u8]) {
        let Some(real) = real_home() else { return };
        if !home.is_empty() && super::resolve(home) == real {
            panic!("{RULE} (HOME is {}, the account's real home)", lossy(home));
        }
    }

    /// The folders a test may keep its things in, even inside the real home.
    fn test_folders() -> Vec<Vec<u8>> {
        let mut v = vec![super::temp_dir()];
        v.extend(super::getenv(super::ROOT_ENV).split(|&c| c == b':').filter(|r| !r.is_empty()).map(<[u8]>::to_vec));
        // the source tree this build came from (two folders above rust/sarina): its target folder and the tests' folders
        v.push(crate::gopath::dir(&crate::gopath::dir(env!("CARGO_MANIFEST_DIR").as_bytes())));
        v.into_iter().map(|d| super::resolve(&d)).collect()
    }

    pub fn refuse_dir(what: &str, dir: &[u8]) {
        if dir.is_empty() {
            return;
        }
        let p = super::resolve(dir);
        // SAFETY: getuid has no preconditions.
        let run = format!("/run/user/{}", unsafe { libc::getuid() });
        let real_place =
            within(&p, run.as_bytes()) || real_home().is_some_and(|h| within(&p, h) && !test_folders().iter().any(|t| within(&p, t)));
        if within(&p, b"/var/lib/sarina") && real_var_lib() {
            panic!("{RULE}, and a session folder where it would use {} ({what})", lossy(dir));
        }
        if real_place {
            panic!("{RULE} ({what} is {}, a real folder of this account)", lossy(dir));
        }
    }
}
