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
//! It must never hold anything of the conversation (no tool name outside the sets, no text), and never be read as more
//! than a list of names compared with the sets' own.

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
    let run = getenv("XDG_RUNTIME_DIR");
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
    let (Some(dir), Some(key)) = (folder(getenv), key(session_dir, id)) else { return Vec::new() };
    if !private_folder(&dir) {
        return Vec::new();
    }
    read_record(&dir.join(key)).unwrap_or_default()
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
    let (dir, key) = (folder(getenv)?, key(session_dir, id)?);
    if std::fs::symlink_metadata(&dir).is_err() {
        std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    }
    if !private_folder(&dir) {
        return None;
    }
    let path = dir.join(&key);
    let mut all = read_record(&path).unwrap_or_default();
    for s in sets {
        if !all.iter().any(|a| a == s) {
            all.push((*s).to_owned());
        }
    }
    let tmp = dir.join(format!("{key}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp).ok()?;
    let body: String = all.iter().map(|s| format!("{s}\n")).collect();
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
