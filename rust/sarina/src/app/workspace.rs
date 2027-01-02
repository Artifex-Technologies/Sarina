//! Not in Go (SAR-172): the app host's workspace. By default (decided 2026-12-11) Sarina works in a folder of her own in
//! the documents folder, which a grant for the rest of a task may cover, not in the home folder, where no grant is ever
//! offered (`cards::Scope`: shell start files, SSH keys, autostart entries and Sarina's own settings live there), so
//! every write would be asked. Which one (SAR-218), the first that applies:
//!
//! 1. `~/Documents/Sarina`, when it is this account's folder and has anything in it: nobody's files seem gone. It wins
//!    also when the other one has something in it, unless all it holds is the scratch folder of Sarina's conversations
//!    ([`SCRATCH`]): a conversation held while the other one's disk was missing must not keep the workspace here.
//! 2. `Sarina` in the desktop's documents folder (`XDG_DOCUMENTS_DIR` in `~/.config/user-dirs.dirs`).
//! 3. `~/Documents/Sarina`, when that file names no documents folder or one that can't be used (why: one line).
//!
//! The folder is made when missing (0700) and used only when it and the documents folder are real folders (never followed
//! through a link) of this account that no other account may write to. When not even `~/Documents/Sarina` is, the host
//! works in the home folder instead, where every write is asked, and says why in one line.
//!
//! Never: follow a link on the way to the workspace (the home folder's own path may have one), make a folder outside the
//! home folder but for the documents folder and the workspace, or change the mode of a folder that is already there.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;

use crate::gopath;
use crate::gotext;

/// The workspace's name in the documents folder.
const NAME: &str = "Sarina";

/// What every conversation makes in its workspace, also one that saves no file.
const SCRATCH: &str = ".port_sessions";

/// user-dirs.dirs has a dozen lines.
const MAX_USER_DIRS: u64 = 64 << 10;

/// Where the host works.
#[derive(Clone, Debug, PartialEq)]
pub enum Chosen {
    /// the default workspace, made or checked
    Default(String),
    /// the one in the desktop's documents folder (`wanted`) could not be used (`why`): `~/Documents/Sarina`
    Documents { path: String, wanted: String, why: String },
    /// `~/Documents/Sarina` could not be used (`why`): the home folder
    Home { home: String, default: String, why: String },
    /// a folder named with `--cwd` (any other than `~/Documents/Sarina`)
    Given(String),
}

impl Chosen {
    pub fn path(&self) -> &str {
        match self {
            Chosen::Default(p) | Chosen::Given(p) | Chosen::Documents { path: p, .. } | Chosen::Home { home: p, .. } => p,
        }
    }
}

/// `home`/Documents/Sarina, cleaned; "" when `home` is not absolute.
pub fn default_path(home: &str) -> String {
    if !gopath::is_abs(home.as_bytes()) {
        return String::new();
    }
    gotext::lossy(&gopath::join(&[home.as_bytes(), b"Documents", NAME.as_bytes()]))
}

/// The workspace for `--cwd` (`flag`, "" when not given) and the account's `home`: the default one without the flag,
/// `~/Documents/Sarina` made and checked when the flag names it, else the folder it names, which must exist. An error is
/// a usage error (a named folder that is not there, no home folder).
pub fn choose(flag: &str, home: &str) -> Result<Chosen, String> {
    let home = crate::testguard::checked_home(home);
    let flag = gotext::trim_space(flag);
    let named = if flag == "~" || flag.starts_with("~/") { format!("{home}{}", &flag[1..]) } else { flag.to_owned() };
    let default = default_path(home);
    let names_default = !default.is_empty() && gopath::abs(named.as_bytes()).ok().as_deref() == Some(default.as_bytes());
    if !named.is_empty() && !names_default {
        return super::state::abs_dir(&named).map(Chosen::Given).map_err(|e| e.msg);
    }
    if default.is_empty() {
        return Err("there's no workspace, because HOME isn't set to an absolute path".into());
    }
    let mut refused = None;
    let desktops = if named.is_empty() { documents_folder(home) } else { None };
    let other = |documents: &String| format!("{}/{NAME}", documents.trim_end_matches('/'));
    if let Some(documents) = desktops.filter(|d| !in_use(&default, |name| name == SCRATCH && in_use(&other(d), |_| false))) {
        match prepare_in(home, &documents) {
            Ok(p) => return Ok(Chosen::Default(p)),
            Err(why) => refused = Some((other(&documents), why)),
        }
    }
    match (prepare(home), refused) {
        (Ok(p), None) => Ok(Chosen::Default(p)),
        (Ok(path), Some((wanted, why))) => Ok(Chosen::Documents { path, wanted, why }),
        (Err(why), refused) => {
            let home = super::state::abs_dir(home).map_err(|e| e.msg)?;
            let why = refused.map_or(why.clone(), |(_, first)| format!("{why}; {first}"));
            Ok(Chosen::Home { home, default, why })
        }
    }
}

/// Whether `folder` is one of this account's with anything in it but what `skip` names, neither it nor the folder it is
/// in a link. One that can't be listed counts: whatever it holds is not left behind in silence.
fn in_use(folder: &str, skip: impl Fn(&std::ffi::OsStr) -> bool) -> bool {
    let folder = std::path::Path::new(folder);
    let ours = |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.uid() == euid());
    let holds = |mut d: std::fs::ReadDir| d.any(|e| e.map_or(true, |e| !skip(&e.file_name())));
    folder.parent().is_some_and(ours) && ours(folder) && std::fs::read_dir(folder).map_or(true, holds)
}

/// The documents folder the desktop names, an absolute path as it is written there; None when the file is missing, names
/// none (`$HOME/` is how xdg-user-dirs says so) or names the one Sarina works in without it.
fn documents_folder(home: &str) -> Option<String> {
    let file = gopath::join(&[home.as_bytes(), b".config/user-dirs.dirs"]);
    let data = crate::session::readfile::read_regular(&file, MAX_USER_DIRS).ok()?;
    let value = data.split(|b| *b == b'\n').filter_map(|line| documents_line(std::str::from_utf8(line).ok()?)).next_back()?;
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => format!("{}{rest}", home.trim_end_matches('/')),
        None => value,
    };
    let known = [home, default_path(home).trim_end_matches("/Sarina"), "/"].map(|p| gopath::clean(p.as_bytes()));
    let clean = gopath::clean(path.as_bytes());
    let inside = clean.starts_with(format!("{}/", default_path(home)).as_bytes()) || clean == default_path(home).as_bytes();
    (!known.contains(&clean) && !inside).then_some(path)
}

/// The value of a line that sets XDG_DOCUMENTS_DIR, as xdg-user-dirs reads it: in double quotes, a backslash before a
/// character stands for the character, and it begins with `/` or `$HOME/`. Any other line is none.
fn documents_line(line: &str) -> Option<String> {
    let blank = [' ', '\t'];
    let text = line.trim_start_matches(blank).strip_prefix("XDG_DOCUMENTS_DIR")?;
    let text = text.trim_start_matches(blank).strip_prefix('=')?.trim_start_matches(blank).strip_prefix('"')?;
    let mut value = String::new();
    let mut chars = text.chars();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => value.push(chars.next()?),
            c => value.push(c),
        }
    }
    let placed = value.starts_with('/') || value == "$HOME" || value.starts_with("$HOME/");
    (placed && !value.contains(char::is_control)).then_some(value)
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// `~/Documents/Sarina`, made and checked (`prepare_in`).
pub fn prepare(home: &str) -> Result<String, String> {
    prepare_in(home, &format!("{}/Documents", home.trim_end_matches('/')))
}

/// The part of `path` below `home`, or below what a link in the home folder's own path leads to.
fn below<'a>(home: &str, path: &'a str) -> Option<&'a str> {
    let real = gopath::eval_symlinks(home.as_bytes()).map(|r| gotext::lossy(&r)).unwrap_or_default();
    for h in [home, &real].map(|h| h.trim_end_matches('/')) {
        if let Some(rest) = path.strip_prefix(h).filter(|rest| !h.is_empty() && rest.starts_with('/')) {
            return Some(rest);
        }
    }
    None
}

/// `documents`/Sarina made where missing (each folder 0700, whatever the umask) and checked, opened one step at a time
/// without following a link, from the home folder or, when it lies elsewhere, from `/`; its path, links in the home
/// folder's own path resolved.
fn prepare_in(home: &str, documents: &str) -> Result<String, String> {
    let home = crate::testguard::checked_home(home);
    let inside = below(home, documents);
    let mut names: Vec<&str> = inside.unwrap_or(documents).split('/').filter(|n| !matches!(*n, "" | ".")).collect();
    // `..`, and the folders settings and keys are in
    if names.iter().any(|n| n.starts_with('.')) {
        return Err(format!("{documents} isn't a plain path to a folder that isn't hidden"));
    }
    let outer = if inside.is_some() { 0 } else { names.len().saturating_sub(1) };
    names.push(NAME);
    let start = if inside.is_some() { home } else { "/" };
    let c = CString::new(start).map_err(|_| "your home folder can't be used as a path".to_owned())?;
    // SAFETY: a NUL-terminated path; the descriptor is owned by the File below.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!("couldn't open your home folder {home}: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: fd was just opened and is owned here.
    let mut dir = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut shown = start.trim_end_matches('/').to_owned();
    for (n, name) in names.into_iter().enumerate() {
        shown = format!("{shown}/{name}");
        dir = step(&dir, name, &shown, n < outer)?;
    }
    Ok(gopath::eval_symlinks(shown.as_bytes()).map(|r| gotext::lossy(&r)).unwrap_or(shown))
}

/// The folder `name` in `parent`, made (0700) when missing, opened without following a link and checked: a folder,
/// this account's, not writable by the group or others. An `outer` one, on the way to a documents folder outside the home
/// folder, is not made and may be root's.
fn step(parent: &std::fs::File, name: &str, shown: &str, outer: bool) -> Result<std::fs::File, String> {
    let c = CString::new(name).map_err(|_| format!("{shown} can't be used as a path"))?;
    // mkdirat never follows a link at the name (it is EEXIST), and its mode is only ever narrowed by the umask
    // SAFETY: a descriptor of an open folder and a NUL-terminated name.
    if !outer && unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o700) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EEXIST) {
            return Err(format!("couldn't create {shown}: {e}"));
        }
    }
    // SAFETY: as above; O_NOFOLLOW refuses a link at the name, O_DIRECTORY anything that is not a folder.
    // An outer folder may be one this account can pass but not list.
    let how = if outer { libc::O_PATH } else { libc::O_RDONLY };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), c.as_ptr(), how | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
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
    if m.uid() != euid() && !(outer && m.uid() == 0) {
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

    /// A folder that is already there and good is used as it is (its mode untouched); named with `--cwd`, it is
    /// made and checked the same way.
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

    impl Home {
        fn user_dirs(&self, text: &str) {
            std::fs::create_dir_all(self.0.join(".config")).unwrap();
            std::fs::write(self.0.join(".config/user-dirs.dirs"), text).unwrap();
        }
        fn folder(&self, at: &str, mode: u32) -> PathBuf {
            let p = self.0.join(at);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p
        }
    }

    /// The desktop's documents folder holds the workspace, made 0700 where missing, in the home folder or elsewhere.
    #[test]
    fn the_desktops_documents_folder_is_followed() {
        let elsewhere = Home::new("disk");
        std::fs::set_permissions(&elsewhere.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let real = elsewhere.0.join("Papers").to_string_lossy().into_owned();
        for (value, at) in
            [("$HOME/Dokumente", "Dokumente"), ("$HOME/Mine/My \\\"Papers\\\"", "Mine/My \"Papers\""), ("$HOME//Dokumente/./", "Dokumente")]
        {
            let h = Home::new("desktop");
            h.user_dirs(&format!(
                "# written by xdg-user-dirs-update\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\n XDG_DOCUMENTS_DIR = \"{value}\"\n"
            ));
            let ws = h.0.join(at).join("Sarina");
            assert_eq!(choose("", &h.s()), Ok(Chosen::Default(ws.to_string_lossy().into_owned())), "{value}");
            assert_eq!((mode(&h.0.join(at)), mode(&ws)), (0o700, 0o700), "{value}");
            assert!(!h.0.join("Documents").exists(), "{value}");
        }
        // the home folder written out, the last of two lines, and `--cwd ~/Documents/Sarina`, which means just that
        let h = Home::new("desktop-abs");
        h.user_dirs(&format!("XDG_DOCUMENTS_DIR=\"$HOME/Old\"\nXDG_DOCUMENTS_DIR=\"{}/New\"\n", h.s()));
        assert_eq!(choose("", &h.s()), Ok(Chosen::Default(h.0.join("New/Sarina").to_string_lossy().into_owned())));
        assert!(!h.0.join("Old").exists());
        assert_eq!(choose("~/Documents/Sarina", &h.s()), Ok(Chosen::Default(h.ws().to_string_lossy().into_owned())));
        // outside the home folder: below /tmp, which every account can write to, it is refused
        h.user_dirs(&format!("XDG_DOCUMENTS_DIR=\"{real}\"\n"));
        let got = choose("", &h.s()).unwrap();
        let Chosen::Documents { path, wanted, why } = &got else { panic!("{got:?}") };
        assert_eq!((path, wanted), (&h.ws().to_string_lossy().into_owned(), &format!("{real}/Sarina")));
        assert!(why.contains("can be changed by other accounts"), "{why}");
        assert!(!elsewhere.0.join("Papers").exists());
    }

    /// A folder outside the home folder is opened from `/` one step at a time: root's folders on the way are fine, the
    /// documents folder itself has to be this account's.
    #[test]
    fn a_documents_folder_outside_the_home_folder_is_checked_from_the_top() {
        let h = Home::new("outside");
        assert!(prepare_in(&h.s(), "/usr/share").unwrap_err().contains("/usr/share"));
        assert!(prepare_in(&h.s(), "/no-such-disk/Documents").unwrap_err().contains("/no-such-disk"));
        let root = std::fs::File::open("/").unwrap();
        let usr = step(&root, "usr", "/usr", true).unwrap();
        // (not /usr/share: on GitHub's computers every account may write to it)
        step(&usr, "lib", "/usr/lib", true).unwrap();
        // one that is missing is not made, also where it could be
        assert!(step(&std::fs::File::open(&h.0).unwrap(), "disk", "disk", true).is_err());
        assert!(!h.0.join("disk").exists());
    }

    /// A file that names no documents folder, a broken line and anything that is no regular file leave it at ~/Documents,
    /// without a word.
    #[test]
    fn no_documents_folder_means_documents() {
        let lines = [
            "",
            "XDG_DOCUMENTS_DIR=\"$HOME/\"",
            "XDG_DOCUMENTS_DIR=\"$HOME\"",
            "XDG_DOCUMENTS_DIR=\"$HOME/.\"",
            "XDG_DOCUMENTS_DIR=\"$HOME/Documents\"",
            "XDG_DOCUMENTS_DIR=\"$HOME/Documents/Sarina\"",
            "XDG_DOCUMENTS_DIR=\"/\"",
            "XDG_DOCUMENTS_DIR=\"Papers\"",
            "XDG_DOCUMENTS_DIR=\"$HOMEPapers\"",
            "XDG_DOCUMENTS_DIR=\"$(touch made)/Papers\"",
            "XDG_DOCUMENTS_DIR=$HOME/Papers",
            "XDG_DOCUMENTS_DIR=\"$HOME/Papers",
            "XDG_DOCUMENTS_DIR=\"$HOME/Pa\u{1b}[31mpers\"",
            "#XDG_DOCUMENTS_DIR=\"$HOME/Papers\"",
            "XDG_DOCUMENTS_DIRS=\"$HOME/Papers\"",
        ];
        for line in lines {
            let h = Home::new("none");
            h.user_dirs(line);
            assert_eq!(choose("", &h.s()), Ok(Chosen::Default(h.ws().to_string_lossy().into_owned())), "{line}");
            assert!(!h.0.join("Papers").exists(), "{line}");
        }
        // a file past any size, a folder and a pipe nobody writes to
        let h = Home::new("none-file");
        h.user_dirs(&format!("XDG_DOCUMENTS_DIR=\"$HOME/Papers\"\n{}", "#\n".repeat(64 << 10)));
        let want = Ok(Chosen::Default(h.ws().to_string_lossy().into_owned()));
        assert_eq!(choose("", &h.s()), want);
        let file = h.0.join(".config/user-dirs.dirs");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(choose("", &h.s()), want);
        std::fs::remove_dir(&file).unwrap();
        let c = CString::new(file.to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(choose("", &h.s()), want);
    }

    /// A value that leads somewhere Sarina may not work (a link, a folder open to others, a hidden one, a way back up, a
    /// file) is refused with the reason, nothing is made there, and ~/Documents/Sarina is used.
    #[test]
    fn a_documents_folder_that_cannot_be_used_falls_back_to_documents() {
        for (value, reason) in [
            ("$HOME/link", "is a symbolic link"),
            ("$HOME/link/Papers", "is a symbolic link"),
            ("$HOME/open", "can be changed by other accounts"),
            ("$HOME/file", "isn't a folder"),
            ("$HOME/.ssh", "hidden"),
            ("$HOME/.config/autostart", "hidden"),
            ("$HOME/x/../../other", "plain path"),
            ("/usr/share", "/usr/share"),
        ] {
            let h = Home::new("unusable");
            h.folder("elsewhere", 0o700);
            h.folder("open", 0o777);
            h.folder(".ssh", 0o700);
            std::fs::write(h.0.join("file"), "").unwrap();
            std::os::unix::fs::symlink(h.0.join("elsewhere"), h.0.join("link")).unwrap();
            h.user_dirs(&format!("XDG_DOCUMENTS_DIR=\"{value}\"\n"));
            let got = choose("", &h.s()).unwrap();
            let Chosen::Documents { path, why, .. } = &got else { panic!("{value}: {got:?}") };
            assert_eq!(path, &h.ws().to_string_lossy());
            assert!(why.contains(reason), "{value}: {why}");
            for at in ["elsewhere", "open", ".ssh"] {
                assert_eq!(std::fs::read_dir(h.0.join(at)).unwrap().count(), 0, "{value}: something was made in {at}");
            }
            // and the home folder when ~/Documents is no better, with both reasons
            std::fs::remove_dir_all(h.0.join("Documents")).unwrap();
            std::os::unix::fs::symlink(h.0.join("elsewhere"), h.0.join("Documents")).unwrap();
            let got = choose("", &h.s()).unwrap();
            let Chosen::Home { why, .. } = &got else { panic!("{value}: {got:?}") };
            assert!(why.contains("/Documents is a symbolic link; ") && why.contains(reason), "{value}: {why}");
        }
    }

    /// ~/Documents/Sarina with anything in it stays the workspace, whatever the desktop's documents folder holds; empty, it
    /// does not. One of these that can't be used is refused as before, not left behind in silence.
    #[test]
    fn a_workspace_with_files_in_it_stays() {
        let h = Home::new("stays");
        h.user_dirs("XDG_DOCUMENTS_DIR=\"$HOME/Dokumente\"\n");
        h.folder("Documents", 0o755);
        let old = h.folder("Documents/Sarina", 0o755);
        let new = h.0.join("Dokumente/Sarina");
        assert_eq!(choose("", &h.s()), Ok(Chosen::Default(new.to_string_lossy().into_owned())), "an empty one stayed");
        std::fs::write(new.join("new.txt"), "new").unwrap();
        std::fs::write(old.join(".hidden"), "old").unwrap();
        assert_eq!(choose("", &h.s()), Ok(Chosen::Default(old.to_string_lossy().into_owned())));
        h.folder("Documents/Sarina", 0o777);
        let got = choose("", &h.s()).unwrap();
        assert!(matches!(&got, Chosen::Home { why, .. } if why.contains("can be changed by other accounts")), "{got:?}");
        // a link there is no folder of Sarina's
        std::fs::rename(&old, h.0.join("moved")).unwrap();
        std::os::unix::fs::symlink(h.0.join("moved"), &old).unwrap();
        assert_eq!(choose("", &h.s()), Ok(Chosen::Default(new.to_string_lossy().into_owned())));
    }

    /// A conversation makes its scratch folder in the workspace. One held in ~/Documents/Sarina while the desktop's folder
    /// could not be used does not keep the workspace there once it can be, when Sarina's files are in the other one. With
    /// nothing in the other one, ~/Documents/Sarina stays, as it does with a file of its own.
    #[test]
    fn a_conversation_while_the_folder_was_away_does_not_move_the_workspace() {
        let h = Home::new("away");
        h.user_dirs("XDG_DOCUMENTS_DIR=\"$HOME/disk\"\n");
        let (old, disk) = (h.folder("Documents/Sarina", 0o700), h.folder("disk/Sarina", 0o700));
        h.folder("Documents/Sarina/.port_sessions/scratchpad/c1", 0o700);
        let chosen = |p: &PathBuf| Ok(Chosen::Default(p.to_string_lossy().into_owned()));
        assert_eq!(choose("", &h.s()), chosen(&old));
        std::fs::write(disk.join("report.txt"), "kept").unwrap();
        assert_eq!(choose("", &h.s()), chosen(&disk));
        std::fs::write(old.join("letter.txt"), "kept").unwrap();
        assert_eq!(choose("", &h.s()), chosen(&old));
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
