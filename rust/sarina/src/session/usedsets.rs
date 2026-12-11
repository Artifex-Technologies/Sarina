//! Not in Go: the tool sets a conversation used, as Sarina noted them while it ran. `resume` keeps a set on `auto` on
//! for a follow-up that does not name its subject again ("and the next one?") when the conversation already used the
//! set ([`crate::trachtenberg::auto_decisions`]). A session file is a transcript its writer chose, and it grants
//! nothing: a call it shows decides no set, or a file placed in a session folder (a cloned repository's, a copy of
//! another conversation) would open one for whatever is resumed under its name. So the sets are noted outside the file,
//! as the model calls their tools, in the account's runtime folder (`$XDG_RUNTIME_DIR`, private to the account and
//! emptied when it logs out or the machine restarts), which no workspace holds and the file tools never reach: one file
//! per session folder and id, named by a SHA-256 of the two, holding the names of the sets, one a line. No runtime
//! folder, a record that is missing, not this account's, not private or not a plain file: no set was used.
//!
//! With `SARINA_TOOLSETS=auto` ([`crate::tools::sets`]) the same record keeps the sets the conversation has loaded:
//! one `set NAME COUNT` line each (the person's messages since the set was last used), and one `at TIME` line (the Unix
//! time of the person's previous message), written whole when a turn has saved its session ([`write_kept`]). Lines of
//! the other kind are left as they are by each writer.
//!
//! It must never hold anything of the conversation (no tool name outside the sets, no text), and never be read as more
//! than a list of names compared with the sets' own, counts and a time.

use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The folder of the records under the runtime folder.
const FOLDER: &str = "sarina-used-sets";
/// A record is a few names; anything longer is not one.
const MAX_BYTES: u64 = 4096;

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// The records' folder: under an absolute `$XDG_RUNTIME_DIR` only.
fn folder(getenv: &dyn Fn(&str) -> String) -> Option<PathBuf> {
    let run = crate::testguard::checked_dir("XDG_RUNTIME_DIR", getenv("XDG_RUNTIME_DIR"));
    run.starts_with('/').then(|| Path::new(&run).join(FOLDER))
}

/// The folder is this account's and no one else's (not a link, no access for the group or others).
fn private_folder(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.uid() == euid() && m.mode() & 0o077 == 0)
}

/// The record's name: the session folder with its links followed, and the id (one a session is stored under).
fn key(session_dir: &str, id: &str) -> Option<String> {
    crate::session::check_stored_id(id).ok()?;
    if session_dir.is_empty() {
        return None;
    }
    let real = std::fs::canonicalize(session_dir).ok()?;
    let mut h = Sha256::new();
    h.update(real.as_os_str().as_encoded_bytes());
    h.update([0]);
    h.update(id.as_bytes());
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The sets noted for the session `id` of the folder `session_dir` (names such as `SARINA_CRYPTO`); empty when nothing
/// is noted or the record cannot be trusted.
pub fn read(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str) -> Vec<String> {
    read_lines(getenv, session_dir, id).into_iter().filter(|l| !l.contains(' ')).collect()
}

/// Every line of the record, or none when it cannot be trusted.
fn read_lines(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str) -> Vec<String> {
    let (Some(dir), Some(key)) = (folder(getenv), key(session_dir, id)) else { return Vec::new() };
    if !private_folder(&dir) {
        return Vec::new();
    }
    read_record(&dir.join(key)).unwrap_or_default()
}

/// The sets a conversation has loaded on `auto`, as the record keeps them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// the time of the person's previous message (Unix seconds)
    pub at: Option<i64>,
    /// each set with the person's messages since it was last used
    pub sets: Vec<(String, u32)>,
}

/// What the record of the session `id` of the folder `session_dir` keeps of the sets loaded: only the names `known`
/// accepts (the sets' own), each once, with a count; nothing when the record cannot be trusted.
pub fn read_kept(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str, known: &dyn Fn(&str) -> bool) -> Kept {
    let mut k = Kept::default();
    for line in read_lines(getenv, session_dir, id) {
        let parts: Vec<&str> = line.split(' ').collect();
        let number = |t: &str| !t.is_empty() && t.len() <= 19 && t.bytes().all(|b| b.is_ascii_digit());
        match parts[..] {
            ["at", t] if number(t) && k.at.is_none() => k.at = t.parse().ok(),
            ["set", name, n] if number(n) && known(name) && !k.sets.iter().any(|(s, _)| s == name) => {
                if let Ok(n) = n.parse() {
                    k.sets.push((name.to_owned(), n));
                }
            }
            _ => {}
        }
    }
    k
}

/// Writes what the record keeps of the sets loaded (replacing what it kept before; the names noted by [`add`] stay).
/// Best effort and silent, as [`add`].
pub fn write_kept(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str, kept: &Kept) {
    let mut lines: Vec<String> = kept.at.map(|t| format!("at {t}")).into_iter().collect();
    lines.extend(kept.sets.iter().filter(|(s, _)| !s.is_empty() && !s.contains(char::is_whitespace)).map(|(s, n)| format!("set {s} {n}")));
    let _ = rewrite(getenv, session_dir, id, &|old: Vec<String>| {
        old.into_iter().filter(|l| !l.contains(' ')).chain(lines.iter().cloned()).collect()
    });
}

fn read_record(p: &Path) -> Option<Vec<String>> {
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.uid() != euid() || m.mode() & 0o077 != 0 || m.len() > MAX_BYTES {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_BYTES).read_to_string(&mut text).ok()?;
    Some(text.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect())
}

/// Notes that the session `id` of the folder `session_dir` used `sets`, beside what was noted before. Best effort and
/// silent: a run whose record cannot be written goes on, and its follow-up is judged on what it says alone.
pub fn add(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str, sets: &[&str]) {
    let _ = try_add(getenv, session_dir, id, sets);
}

fn try_add(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str, sets: &[&str]) -> Option<()> {
    if sets.is_empty() {
        return Some(());
    }
    rewrite(getenv, session_dir, id, &|mut all: Vec<String>| {
        for s in sets {
            if !all.iter().any(|a| a == s) {
                all.push((*s).to_owned());
            }
        }
        all
    })
}

/// The record written again as `change` makes it from its lines (none when it was missing or cannot be trusted): in
/// the private folder only, never through a link, at most [`MAX_BYTES`].
fn rewrite(getenv: &dyn Fn(&str) -> String, session_dir: &str, id: &str, change: &dyn Fn(Vec<String>) -> Vec<String>) -> Option<()> {
    let (dir, key) = (folder(getenv)?, key(session_dir, id)?);
    if std::fs::symlink_metadata(&dir).is_err() {
        std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    }
    if !private_folder(&dir) {
        return None;
    }
    let path = dir.join(&key);
    let all = change(read_record(&path).unwrap_or_default());
    let body: String = all.iter().map(|s| format!("{s}\n")).collect();
    if body.len() as u64 > MAX_BYTES {
        return None;
    }
    let tmp = dir.join(format!("{key}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp).ok()?;
    if f.write_all(body.as_bytes()).is_err() || std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A made-up runtime folder and two session folders, emptied first.
    fn made_up(name: &str) -> PathBuf {
        let top = std::env::temp_dir().join(format!("sarina-used-sets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["run", "a", "b"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::set_permissions(top.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        top
    }

    fn env(top: &Path) -> impl Fn(&str) -> String {
        let run = top.join("run").to_string_lossy().into_owned();
        move |k: &str| if k == "XDG_RUNTIME_DIR" { run.clone() } else { String::new() }
    }

    #[test]
    fn a_record_is_the_one_of_its_folder_and_id() {
        let top = made_up("key");
        let g = env(&top);
        let (a, b) = (top.join("a").to_string_lossy().into_owned(), top.join("b").to_string_lossy().into_owned());
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        add(&g, &a, "talk", &["SARINA_CRYPTO"]);
        add(&g, &a, "talk", &["SARINA_MATH", "SARINA_CRYPTO"]);
        add(&g, &a, "talk", &[]);
        assert_eq!(read(&g, &a, "talk"), ["SARINA_CRYPTO", "SARINA_MATH"]);
        // the same folder under another name is the same folder
        assert_eq!(read(&g, &format!("{a}/../a/"), "talk"), ["SARINA_CRYPTO", "SARINA_MATH"]);
        // another folder, another id, an id that cannot name a file: nothing
        assert_eq!(read(&g, &b, "talk"), Vec::<String>::new());
        assert_eq!(read(&g, &a, "other"), Vec::<String>::new());
        assert_eq!(read(&g, &format!("{a}/x"), "../talk"), Vec::<String>::new());
        add(&g, &a, "../x", &["SARINA_CRYPTO"]);
        // the folder and the record are this account's alone
        let dir = top.join("run").join(FOLDER);
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        for e in std::fs::read_dir(&dir).unwrap() {
            assert_eq!(e.unwrap().metadata().unwrap().mode() & 0o777, 0o600);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "one record, no temporary file left");
        // no runtime folder, or a relative one: nothing is noted or read
        let none = |_: &str| String::new();
        add(&none, &a, "talk", &["SARINA_MATH"]);
        assert_eq!(read(&none, &a, "talk"), Vec::<String>::new());
        let relative = |k: &str| if k == "XDG_RUNTIME_DIR" { "run".to_owned() } else { String::new() };
        assert_eq!(read(&relative, &a, "talk"), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_record_that_is_not_private_or_not_a_file_is_none() {
        let top = made_up("hostile");
        let g = env(&top);
        let a = top.join("a").to_string_lossy().into_owned();
        add(&g, &a, "talk", &["SARINA_CRYPTO"]);
        let dir = top.join("run").join(FOLDER);
        let record = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        // readable or writable by others
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        add(&g, &a, "talk", &["SARINA_MATH"]);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read(&g, &a, "talk"), ["SARINA_CRYPTO"], "nothing was added to a folder others can write");
        // a link in the record's place, or a record too long to be one
        let elsewhere = top.join("elsewhere");
        std::fs::write(&elsewhere, "SARINA_MATH\n").unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::remove_file(&record).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        std::fs::remove_file(&record).unwrap();
        std::fs::write(&record, "SARINA_MATH\n".repeat(1000)).unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        // the records' folder is a link
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::create_dir_all(top.join("other-run")).unwrap();
        std::os::unix::fs::symlink(top.join("other-run"), &dir).unwrap();
        add(&g, &a, "talk", &["SARINA_MATH"]);
        assert_eq!(std::fs::read_dir(top.join("other-run")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The sets loaded on `auto`: written whole, read back with only the names the sets hold, next to the names `add`
    /// noted (which stay); a record past 4 KiB is not written.
    #[test]
    fn the_kept_sets_are_written_and_read_back() {
        let top = made_up("kept");
        let g = env(&top);
        let a = top.join("a").to_string_lossy().into_owned();
        let known = |n: &str| ["memory", "tasks", "mcp__one"].contains(&n);
        assert_eq!(read_kept(&g, &a, "talk", &known), Kept::default());
        add(&g, &a, "talk", &["SARINA_CRYPTO"]);
        let kept = Kept { at: Some(1_791_115_200), sets: vec![("memory".into(), 0), ("mcp__one".into(), 3)] };
        write_kept(&g, &a, "talk", &kept);
        assert_eq!(read_kept(&g, &a, "talk", &known), kept);
        assert_eq!(read(&g, &a, "talk"), ["SARINA_CRYPTO"], "the names add noted stay, and only they are names");
        // written again: replaced, not added to
        let fewer = Kept { at: Some(1_791_115_260), sets: vec![("tasks".into(), 1)] };
        write_kept(&g, &a, "talk", &fewer);
        assert_eq!(read_kept(&g, &a, "talk", &known), fewer);
        // another session's record is not this one's
        assert_eq!(read_kept(&g, &a, "other", &known), Kept::default());
        let b = top.join("b").to_string_lossy().into_owned();
        assert_eq!(read_kept(&g, &b, "talk", &known), Kept::default());
        // what is not a set's line is not read: unknown names, numbers that are not, a second time, doubled names
        let dir = top.join("run").join(FOLDER);
        let record = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        std::fs::write(
            &record,
            "at 5\nat 6\nset memory 1\nset memory 0\nset write_file 0\nset tasks x\nset tasks -1\nset tasks 99999999999999999999\nset  tasks 0\nsettasks 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_kept(&g, &a, "talk", &known), Kept { at: Some(5), sets: vec![("memory".into(), 1)] });
        // too much to be a record: not written, the old one stays
        let many = Kept { at: Some(1), sets: (0..400).map(|i| (format!("set-{i:04}"), 0)).collect() };
        write_kept(&g, &a, "talk", &many);
        assert_eq!(read_kept(&g, &a, "talk", &known), Kept { at: Some(5), sets: vec![("memory".into(), 1)] });
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A record that is not one (a pipe, a folder, bytes that are not text, lines that name no set) is no set: reading
    /// it neither blocks nor fails, and only a line that is a set's own name counts.
    #[test]
    fn a_malformed_record_is_no_set() {
        let top = made_up("malformed");
        let g = env(&top);
        let a = top.join("a").to_string_lossy().into_owned();
        add(&g, &a, "talk", &["SARINA_CRYPTO"]);
        let dir = top.join("run").join(FOLDER);
        let record = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(&record).unwrap();
        // a pipe nobody writes to: no wait, no set
        let c = std::ffi::CString::new(record.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        std::fs::remove_file(&record).unwrap();
        // a folder in its place
        std::fs::DirBuilder::new().mode(0o700).create(&record).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        std::fs::remove_dir(&record).unwrap();
        // bytes that are not text
        std::fs::write(&record, b"SARINA_CRYPTO\n\xff\xfe\n").unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read(&g, &a, "talk"), Vec::<String>::new());
        // lines that are no set's name open nothing on `auto`
        std::fs::write(&record, "sarina_crypto\n SARINA_MATH\nSARINA_CRYPTO \n\n").unwrap();
        let got = read(&g, &a, "talk");
        assert!(!got.iter().any(|n| n == "SARINA_CRYPTO" || n == "SARINA_MATH"), "{got:?}");
        let _ = std::fs::remove_dir_all(&top);
    }
}
