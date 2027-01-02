//! Not in Go (SAR-172): the app host's workspace. By default (decided 2026-12-11) Sarina works in `~/Documents/Sarina`,
//! a folder of her own that a grant for the rest of a task may cover, not in the home folder, where no grant is ever
//! offered (`cards::Scope`: shell start files, SSH keys, autostart entries and Sarina's own settings live there), so
//! every write would be asked. The folder is made when missing (0700) and used only when it and `~/Documents` are real
//! folders (never followed through a link) of this account that no other account may write to. When they are not, the
//! host works in the home folder instead, where every write is asked, and says why in one line.
//!
//! Never: follow a link at `~/Documents` or `~/Documents/Sarina`, make a folder anywhere else, or change the mode of a
//! folder that is already there.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;

use crate::gopath;
use crate::gotext;

/// The default workspace below the home folder.
pub const DEFAULT: [&str; 2] = ["Documents", "Sarina"];

/// Where the host works.
#[derive(Clone, Debug, PartialEq)]
pub enum Chosen {
    /// the default workspace, made or checked
    Default(String),
    /// the default workspace could not be used (`why`): the home folder
    Home { home: String, default: String, why: String },
    /// a folder named with `--cwd` (any other than the default)
    Given(String),
}

impl Chosen {
    pub fn path(&self) -> &str {
        match self {
            Chosen::Default(p) | Chosen::Given(p) | Chosen::Home { home: p, .. } => p,
        }
    }
}

/// `home`/Documents/Sarina, cleaned; "" when `home` is not absolute.
pub fn default_path(home: &str) -> String {
    if !gopath::is_abs(home.as_bytes()) {
        return String::new();
    }
    gotext::lossy(&gopath::join(&[home.as_bytes(), DEFAULT[0].as_bytes(), DEFAULT[1].as_bytes()]))
}

/// The workspace for `--cwd` (`flag`, "" when not given) and the account's `home`: the default workspace when the flag
/// is empty or names it (the unit names it, `%h/Documents/Sarina`), else the folder the flag names, which must exist.
/// An error is a usage error (a named folder that is not there, no home folder).
pub fn choose(flag: &str, home: &str) -> Result<Chosen, String> {
    let home = crate::testguard::checked_home(home);
    let flag = gotext::trim_space(flag);
    let named = if flag == "~" || flag.starts_with("~/") { format!("{home}{}", &flag[1..]) } else { flag.to_owned() };
    let default = default_path(home);
    let is_default = named.is_empty() || (!default.is_empty() && gopath::abs(named.as_bytes()).ok().as_deref() == Some(default.as_bytes()));
    if !is_default {
        return super::state::abs_dir(&named).map(Chosen::Given).map_err(|e| e.msg);
    }
    if default.is_empty() {
        return Err("there's no workspace, because HOME isn't set to an absolute path".into());
    }
    match prepare(home) {
        Ok(p) => Ok(Chosen::Default(p)),
        Err(why) => {
            let home = super::state::abs_dir(home).map_err(|e| e.msg)?;
            Ok(Chosen::Home { home, default, why })
        }
    }
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// `home`/Documents/Sarina made where missing (each 0700, whatever the umask) and checked, opened one step at a time
/// below the home folder without following a link; its path, links in the home folder's own path resolved.
pub fn prepare(home: &str) -> Result<String, String> {
    let home = crate::testguard::checked_home(home);
    let c = CString::new(home).map_err(|_| "your home folder can't be used as a path".to_owned())?;
    // SAFETY: a NUL-terminated path; the descriptor is owned by the File below.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!("couldn't open your home folder {home}: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: fd was just opened and is owned here.
    let mut dir = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut shown = home.trim_end_matches('/').to_owned();
    for name in DEFAULT {
        shown = format!("{shown}/{name}");
        dir = step(&dir, name, &shown)?;
    }
    let path = default_path(home);
    Ok(gopath::eval_symlinks(path.as_bytes()).map(|r| gotext::lossy(&r)).unwrap_or(path))
}

/// The folder `name` in `parent`, made (0700) when missing, opened without following a link and checked: a folder,
/// this account's, not writable by the group or others.
fn step(parent: &std::fs::File, name: &str, shown: &str) -> Result<std::fs::File, String> {
    let c = CString::new(name).map_err(|_| format!("{shown} can't be used as a path"))?;
    // mkdirat never follows a link at the name (it is EEXIST), and its mode is only ever narrowed by the umask
    // SAFETY: a descriptor of an open folder and a NUL-terminated name.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o700) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EEXIST) {
            return Err(format!("couldn't create {shown}: {e}"));
        }
    }
    // SAFETY: as above; O_NOFOLLOW refuses a link at the name, O_DIRECTORY anything that is not a folder.
    let fd =
        unsafe { libc::openat(parent.as_raw_fd(), c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        // what is there, for the reason (the refusal itself is the open's)
        // SAFETY: a zeroed stat is a valid value for fstatat to fill in; the descriptor and name as above.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let kind = match unsafe { libc::fstatat(parent.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } {
            0 => st.st_mode & libc::S_IFMT,
            _ => 0,
        };
        return Err(match kind {
            libc::S_IFLNK => format!("{shown} is a symbolic link"),
            0 | libc::S_IFDIR => format!("couldn't open {shown}: {e}"),
            _ => format!("{shown} isn't a folder"),
        });
    }
    // SAFETY: fd was just opened and is owned here.
    let f = unsafe { std::fs::File::from_raw_fd(fd) };
    let m = f.metadata().map_err(|e| format!("couldn't read {shown}: {e}"))?;
    if m.uid() != euid() {
        return Err(format!("{shown} belongs to another account"));
    }
    if m.mode() & 0o022 != 0 {
        return Err(format!("{shown} can be changed by other accounts (mode {:o})", m.mode() & 0o7777));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// A made-up home of the test's own, removed when dropped.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Home {
            let h = std::env::temp_dir().join(format!("sarina-app-workspace-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&h);
            std::fs::create_dir_all(&h).unwrap();
            Home(h.canonicalize().unwrap())
        }
        fn s(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
        fn ws(&self) -> PathBuf {
            self.0.join("Documents/Sarina")
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(p: &std::path::Path) -> u32 {
        std::fs::symlink_metadata(p).unwrap().mode() & 0o7777
    }

    /// ~/Documents and ~/Documents/Sarina are made, each 0700, and the workspace is the new folder (under umask 0:
    /// tests/app_host.rs, the binary).
    #[test]
    fn the_folder_is_made_0700_when_missing() {
        let h = Home::new("made");
        let got = choose("", &h.s());
        assert_eq!(got, Ok(Chosen::Default(h.ws().to_string_lossy().into_owned())));
        assert_eq!((mode(&h.0.join("Documents")), mode(&h.ws())), (0o700, 0o700));
    }

    /// A folder that is already there and good is used as it is (its mode untouched); named with `--cwd`, as the unit
    /// does (`%h/Documents/Sarina`, or with `~`), it is the default too.
    #[test]
    fn an_existing_good_folder_is_used() {
        let h = Home::new("good");
        std::fs::create_dir_all(h.ws()).unwrap();
        std::fs::set_permissions(h.ws(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(h.ws().join("notes.txt"), "kept").unwrap();
        let want = Chosen::Default(h.ws().to_string_lossy().into_owned());
        for flag in
            [String::new(), h.ws().to_string_lossy().into_owned(), "~/Documents/Sarina".into(), format!("{}/Documents/./Sarina/", h.s())]
        {
            assert_eq!(choose(&flag, &h.s()), Ok(want.clone()), "{flag}");
        }
        assert_eq!(mode(&h.ws()), 0o755);
        assert_eq!(std::fs::read_to_string(h.ws().join("notes.txt")).unwrap(), "kept");
    }

    /// A link at ~/Documents/Sarina, or at ~/Documents, is refused and left alone (nothing made through it): the home
    /// folder instead, with the reason.
    #[test]
    fn a_link_is_refused() {
        let h = Home::new("link");
        std::fs::create_dir_all(h.0.join("Documents")).unwrap();
        std::fs::create_dir_all(h.0.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(h.0.join("elsewhere"), h.ws()).unwrap();
        let got = choose("", &h.s()).unwrap();
        let Chosen::Home { home, why, .. } = &got else { panic!("{got:?}") };
        assert_eq!(home, &h.s());
        assert!(why.contains("Documents/Sarina is a symbolic link"), "{why}");
        // a dangling link: nothing is made at its target
        std::fs::remove_file(h.ws()).unwrap();
        std::os::unix::fs::symlink(h.0.join("nowhere"), h.ws()).unwrap();
        assert!(matches!(choose("", &h.s()).unwrap(), Chosen::Home { .. }));
        assert!(!h.0.join("nowhere").exists());
        // a link at ~/Documents
        std::fs::remove_file(h.ws()).unwrap();
        std::fs::remove_dir(h.0.join("Documents")).unwrap();
        std::os::unix::fs::symlink(h.0.join("elsewhere"), h.0.join("Documents")).unwrap();
        let got = choose("", &h.s()).unwrap();
        let Chosen::Home { why, .. } = &got else { panic!("{got:?}") };
        assert!(why.ends_with("/Documents is a symbolic link"), "{why}");
        assert!(!h.0.join("elsewhere/Sarina").exists(), "a folder was made through the link");
    }

    /// A file where the folder should be, and a folder the group or others may write to, are refused.
    #[test]
    fn not_a_folder_or_open_to_others_is_refused() {
        let h = Home::new("open");
        std::fs::create_dir_all(h.0.join("Documents")).unwrap();
        std::fs::write(h.ws(), "a file").unwrap();
        assert!(matches!(choose("", &h.s()).unwrap(), Chosen::Home { .. }));
        std::fs::remove_file(h.ws()).unwrap();
        for m in [0o775, 0o757, 0o777] {
            std::fs::create_dir_all(h.ws()).unwrap();
            std::fs::set_permissions(h.ws(), std::fs::Permissions::from_mode(m)).unwrap();
            let got = choose("", &h.s()).unwrap();
            let Chosen::Home { why, .. } = &got else { panic!("{m:o}: {got:?}") };
            assert!(why.contains("can be changed by other accounts"), "{why}");
        }
    }

    /// Any other folder named with `--cwd` is used as named (it must exist; nothing is made), the home folder too.
    #[test]
    fn another_folder_is_used_as_named() {
        let h = Home::new("given");
        assert_eq!(choose(&h.s(), &h.s()), Ok(Chosen::Given(h.s())));
        assert_eq!(choose("~", &h.s()), Ok(Chosen::Given(h.s())));
        assert!(choose(&h.0.join("missing").to_string_lossy(), &h.s()).unwrap_err().contains("doesn't exist"));
        assert!(!h.0.join("Documents").exists(), "the default was made for another --cwd");
        assert!(choose("", "relative/home").is_err());
    }
}
