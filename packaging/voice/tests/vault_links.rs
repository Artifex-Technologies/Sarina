//! The talk log, the joke log, the inside jokes, the security review and the check-up's line where `Talks`, `Jokes`,
//! `Entities`, `Security` or `Daily` is a link: a folder that leads out of the vault (or nowhere) gets nothing, a link
//! that stays inside the vault is written through, as the core does it for the day's note (rust/sarina/src/daily); and a
//! day's note that is not UTF-8, or a `Daily` or `Security` that cannot be opened or written, does not end the
//! check-up. A made-up vault under the temporary folder; no model. The security review needs the hook binary
//! (`--features testhook`), the whole check-up a network namespace of its own.

use sarina_voice::py::Env;
use sarina_voice::{ask, checkup};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// A folder of the test's own with a vault in it, removed at the end.
struct Top(PathBuf);

impl Top {
    fn new(name: &str) -> Top {
        let root = std::env::temp_dir().join(format!("sarina-voice-links-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("vault")).unwrap();
        Top(root)
    }

    fn vault(&self) -> String {
        self.0.join("vault").to_str().unwrap().to_string()
    }

    fn env(&self) -> Env {
        let mut env = Env::default();
        env.set("SARINA_VAULT", &self.vault());
        env
    }
}

impl Drop for Top {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The names in a folder, sorted (hidden ones too).
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// The one file of a folder, read.
fn only_file(dir: &Path) -> String {
    let n = names(dir);
    assert_eq!(n.len(), 1, "{n:?}");
    std::fs::read_to_string(dir.join(&n[0])).unwrap()
}

/// checkup::note with the check-up's homes in the test's folder (`home`, `data`), so a line kept outside the vault
/// stays there.
fn note_at(root: &Path, vault: &str, text: &str) -> sarina_voice::py::PyResult<()> {
    let mut env = Env::default();
    for (k, d) in [("HOME", "home"), ("XDG_DATA_HOME", "data")] {
        env.set(k, root.join(d).to_str().unwrap());
    }
    checkup::note(&checkup::Checkup::new(env), vault, text)
}

fn talk(top: &Top) {
    ask::log_talk("what do you think of the rain today", "I like the sound of it on the roof.", &top.env()).unwrap();
}

#[test]
fn a_talk_line_goes_into_a_talks_folder_of_the_vaults_own() {
    let top = Top::new("talks-own");
    talk(&top);
    let text = only_file(&top.0.join("vault/Talks"));
    assert!(text.starts_with("# Talks "), "{text}");
    assert!(text.ends_with(" | they said: what do you think of the rain today | I said: I like the sound of it on the roof.\n"), "{text}");
    // the second line is added to the same file, without a second heading
    talk(&top);
    let text = only_file(&top.0.join("vault/Talks"));
    assert_eq!(text.matches("# Talks ").count(), 1, "{text}");
    assert_eq!(text.matches("they said:").count(), 2, "{text}");
}

#[test]
fn a_talks_link_that_leads_out_of_the_vault_gets_no_talk_line() {
    let top = Top::new("talks-out");
    let away = top.0.join("away");
    std::fs::create_dir_all(&away).unwrap();
    symlink(&away, top.0.join("vault/Talks")).unwrap();
    talk(&top);
    assert_eq!(names(&away), Vec::<String>::new(), "written through the link");
    // a relative link out of the vault, and one that leads nowhere: nothing is made where they point
    std::fs::remove_file(top.0.join("vault/Talks")).unwrap();
    symlink("../away", top.0.join("vault/Talks")).unwrap();
    talk(&top);
    assert_eq!(names(&away), Vec::<String>::new(), "written through the relative link");
    std::fs::remove_file(top.0.join("vault/Talks")).unwrap();
    symlink(top.0.join("not-there"), top.0.join("vault/Talks")).unwrap();
    talk(&top);
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
    assert_eq!(names(&top.0), ["away", "vault"]);
    assert_eq!(names(&top.0.join("vault")), ["Talks"], "the line went somewhere else in the vault");
}

#[test]
fn a_talks_link_that_stays_in_the_vault_is_written_through() {
    let top = Top::new("talks-in");
    std::fs::create_dir_all(top.0.join("vault/Archive/Talks")).unwrap();
    symlink("Archive/Talks", top.0.join("vault/Talks")).unwrap();
    talk(&top);
    assert!(only_file(&top.0.join("vault/Archive/Talks")).contains("they said: what do you think of the rain today"));
}

#[test]
fn a_vault_that_is_itself_reached_through_a_link_is_written_to() {
    let top = Top::new("vault-link");
    symlink("vault", top.0.join("linked")).unwrap();
    let mut env = Env::default();
    env.set("SARINA_VAULT", top.0.join("linked").to_str().unwrap());
    ask::log_talk("what do you think of the rain today", "I like the sound of it.", &env).unwrap();
    assert!(only_file(&top.0.join("vault/Talks")).contains("I said: I like the sound of it."));
    note_at(&top.0, top.0.join("linked").to_str().unwrap(), "all fine").unwrap();
    assert!(only_file(&top.0.join("vault/Daily")).contains("check-up: all fine\n"));
}

#[test]
fn a_talk_log_that_is_a_link_is_not_added_to() {
    let top = Top::new("talks-file");
    talk(&top);
    let dir = top.0.join("vault/Talks");
    let name = names(&dir).remove(0);
    let elsewhere = top.0.join("elsewhere.md");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(&elsewhere, dir.join(&name)).unwrap();
    talk(&top);
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n");
    // and one that leads nowhere is not made
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(top.0.join("not-there.md"), dir.join(&name)).unwrap();
    talk(&top);
    assert!(!top.0.join("not-there.md").exists());
}

#[test]
fn a_check_up_line_goes_into_a_daily_folder_of_the_vaults_own() {
    let top = Top::new("daily-own");
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    let text = only_file(&top.0.join("vault/Daily"));
    assert!(text.starts_with("---\ncreated: "), "{text}");
    assert!(text.ends_with(" check-up: all fine\n"), "{text}");
    // the second line goes above the status section, the file keeps its mode, no copy is left
    let dir = top.0.join("vault/Daily");
    let file = dir.join(&names(&dir)[0]);
    std::fs::write(&file, format!("{text}\n## Status (as of 09:00)\n- disk fine\n")).unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    note_at(&top.0, &top.vault(), "one thing").unwrap();
    let text = only_file(&dir);
    let (line, status) = (text.find("check-up: one thing\n").expect("the line"), text.find("\n## Status (").expect("the status"));
    assert!(line < status, "{text}");
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o640);
}

#[test]
fn the_line_of_a_daily_that_leads_out_of_the_vault_is_kept_outside() {
    let top = Top::new("daily-out");
    let away = top.0.join("away");
    std::fs::create_dir_all(&away).unwrap();
    symlink(&away, top.0.join("vault/Daily")).unwrap();
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    assert_eq!(names(&away), Vec::<String>::new(), "written through the link");
    std::fs::remove_file(top.0.join("vault/Daily")).unwrap();
    symlink("../away", top.0.join("vault/Daily")).unwrap();
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    assert_eq!(names(&away), Vec::<String>::new(), "written through the relative link");
    // a link that leads nowhere: its target is not made
    std::fs::remove_file(top.0.join("vault/Daily")).unwrap();
    symlink(top.0.join("not-there"), top.0.join("vault/Daily")).unwrap();
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
    // each line is where it goes without a vault, as the security review is (SAR-241)
    let kept = only_file(&top.0.join("data/sarina/daily"));
    assert_eq!(kept.lines().filter(|l| l.starts_with("- ") && l.ends_with(" check-up: all fine")).count(), 3, "{kept}");
    assert_eq!(kept.lines().count(), 3, "{kept}");
    assert_eq!(names(&top.0), ["away", "data", "vault"]);
}

#[test]
fn a_daily_link_that_stays_in_the_vault_is_written_through() {
    let top = Top::new("daily-in");
    std::fs::create_dir_all(top.0.join("vault/Journal")).unwrap();
    symlink(top.0.join("vault/Journal"), top.0.join("vault/Daily")).unwrap();
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    assert!(only_file(&top.0.join("vault/Journal")).ends_with(" check-up: all fine\n"));
}

#[test]
fn a_link_put_in_the_folders_place_after_it_was_opened_changes_nothing() {
    // what the programs hold is the folder, not its name: the name is given to a link while the folder is held, and the
    // line still lands in the folder that was checked
    let top = Top::new("swap");
    let away = top.0.join("away");
    std::fs::create_dir_all(&away).unwrap();
    let held = sarina_voice::vaultdir::open(&top.vault(), "Talks").unwrap().expect("a folder of the vault's own");
    std::fs::rename(top.0.join("vault/Talks"), top.0.join("vault/Talks-before")).unwrap();
    symlink(&away, top.0.join("vault/Talks")).unwrap();
    held.append_text("2020-01.md", "- a line\n", "# Talks 2020-01\n\n").unwrap();
    assert_eq!(std::fs::read_to_string(top.0.join("vault/Talks-before/2020-01.md")).unwrap(), "# Talks 2020-01\n\n- a line\n");
    assert_eq!(names(&away), Vec::<String>::new());
    // and opened anew, the name is now the link: refused
    assert!(sarina_voice::vaultdir::open(&top.vault(), "Talks").unwrap().is_none());
}

/// The name of today's note in the vault's Daily folder, the note made by a first check-up line.
fn todays_note(top: &Top) -> PathBuf {
    note_at(&top.0, &top.vault(), "all fine").unwrap();
    let dir = top.0.join("vault/Daily");
    let name = names(&dir).remove(0);
    dir.join(name)
}

#[test]
fn a_days_note_that_is_a_link_is_not_read_into_the_vault() {
    // the line is put into a note of the vault's own: what the link points at is neither changed nor copied
    let top = Top::new("daily-file");
    let note = todays_note(&top);
    let elsewhere = top.0.join("elsewhere.md");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    std::fs::set_permissions(&elsewhere, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::remove_file(&note).unwrap();
    symlink(&elsewhere, &note).unwrap();
    note_at(&top.0, &top.vault(), "one thing").unwrap();
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n");
    assert!(std::fs::symlink_metadata(&note).unwrap().file_type().is_file());
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(text.starts_with("---\ncreated: ") && text.ends_with(" check-up: one thing\n"), "{text}");
    assert!(!text.contains("someone else's"), "{text}");
    // nor does the new note take the mode of the file the link named
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&note).unwrap().permissions()) & 0o111, 0);
}

#[test]
fn a_days_note_that_is_a_named_pipe_is_not_waited_on() {
    let top = Top::new("daily-pipe");
    let note = todays_note(&top);
    std::fs::remove_file(&note).unwrap();
    let c = std::ffi::CString::new(note.to_str().unwrap()).unwrap();
    // SAFETY: a NUL-ended name
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let (root, vault) = (top.0.clone(), top.vault());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(note_at(&root, &vault, "one thing").is_ok()));
    let done = rx.recv_timeout(std::time::Duration::from_secs(20));
    if done.is_err() {
        // let the reader go, so the test ends
        let _ = std::fs::OpenOptions::new().write(true).open(&note);
    }
    assert_eq!(done, Ok(true), "the check-up waited on a pipe nobody writes");
    assert!(std::fs::symlink_metadata(&note).unwrap().file_type().is_file());
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(text.starts_with("---\ncreated: ") && text.ends_with(" check-up: one thing\n"), "{text}");
}

#[test]
fn a_folder_swapped_for_a_link_while_lines_are_written_never_leads_out() {
    // one thread gives the name Talks to the vault's own folder and to a link out of the vault in turn, as fast as it
    // can, while talk lines are written: whichever the write meets, nothing lands outside the vault
    let top = Top::new("swap-race");
    let (vault, away) = (top.0.join("vault"), top.0.join("away"));
    std::fs::create_dir_all(&away).unwrap();
    std::fs::create_dir_all(vault.join("Talks-own")).unwrap();
    // Talks is a link to the vault's own folder before the first line, so the first write never meets a missing name
    // (it would make a real Talks folder there, which no rename can replace)
    symlink("Talks-own", vault.join("Talks")).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (stop2, vault2, away2) = (stop.clone(), vault.clone(), away.clone());
    let swapper = std::thread::spawn(move || {
        let mut out = false;
        while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
            out = !out;
            let next = vault2.join("next");
            let _ = std::fs::remove_file(&next);
            if out { symlink(&away2, &next) } else { symlink("Talks-own", &next) }.unwrap();
            std::fs::rename(&next, vault2.join("Talks")).unwrap();
        }
    });
    for _ in 0..2000 {
        talk(&top);
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    swapper.join().unwrap();
    assert_eq!(names(&away), Vec::<String>::new(), "a line was written through the link");
    assert!(only_file(&vault.join("Talks-own")).contains("they said:"), "no line reached the vault's own folder");
}

// ---- the joke log (Jokes/), the inside jokes (Entities/) and the security review (Security/): the same rule

fn joke(top: &Top) {
    ask::log_joke("tell me a joke about printers", "[joking] The printer had a paper cut.", &top.env()).unwrap();
}

fn laugh(top: &Top) {
    ask::note_laugh(Some(("tell me about the fan".into(), "The fan does cardio all day.".into())), &top.env()).unwrap();
}

/// A link under `name` in the vault that leads out of it (absolute, then relative), then one that leads nowhere: each
/// time `write` runs, nothing is made or written where the link points, and nothing else lands in the vault.
fn a_link_out_of_the_vault_gets_nothing(top: &Top, name: &str, write: impl Fn(&Top)) {
    let (away, at) = (top.0.join("away"), top.0.join("vault").join(name));
    std::fs::create_dir_all(&away).unwrap();
    symlink(&away, &at).unwrap();
    write(top);
    assert_eq!(names(&away), Vec::<String>::new(), "written through the link");
    std::fs::remove_file(&at).unwrap();
    symlink("../away", &at).unwrap();
    write(top);
    assert_eq!(names(&away), Vec::<String>::new(), "written through the relative link");
    std::fs::remove_file(&at).unwrap();
    symlink(top.0.join("not-there"), &at).unwrap();
    write(top);
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
    assert_eq!(names(&top.0), ["away", "vault"]);
    assert_eq!(names(&top.0.join("vault")), [name], "the line went somewhere else in the vault");
}

#[test]
fn a_joke_goes_into_a_jokes_folder_of_the_vaults_own_and_one_that_stays_in_the_vault() {
    let top = Top::new("jokes-own");
    joke(&top);
    joke(&top);
    let text = only_file(&top.0.join("vault/Jokes"));
    assert!(text.starts_with("# Jokes "), "{text}");
    assert_eq!(text.matches("# Jokes ").count(), 1, "{text}");
    assert_eq!(text.matches(" | they said: tell me a joke about printers | I said: The printer had a paper cut.\n").count(), 2, "{text}");
    let top = Top::new("jokes-in");
    std::fs::create_dir_all(top.0.join("vault/Archive/Jokes")).unwrap();
    symlink("Archive/Jokes", top.0.join("vault/Jokes")).unwrap();
    joke(&top);
    assert!(only_file(&top.0.join("vault/Archive/Jokes")).contains("I said: The printer had a paper cut."));
}

#[test]
fn a_jokes_link_that_leads_out_of_the_vault_gets_no_joke() {
    a_link_out_of_the_vault_gets_nothing(&Top::new("jokes-out"), "Jokes", joke);
}

#[test]
fn a_joke_log_that_is_a_link_is_not_added_to() {
    let top = Top::new("jokes-file");
    joke(&top);
    let dir = top.0.join("vault/Jokes");
    let name = names(&dir).remove(0);
    let elsewhere = top.0.join("elsewhere.md");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(&elsewhere, dir.join(&name)).unwrap();
    joke(&top);
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n");
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(top.0.join("not-there.md"), dir.join(&name)).unwrap();
    joke(&top);
    assert!(!top.0.join("not-there.md").exists());
}

#[test]
fn a_laugh_goes_into_the_inside_jokes_once_and_through_a_link_that_stays_in_the_vault() {
    let top = Top::new("laugh-own");
    laugh(&top);
    laugh(&top);
    let text = std::fs::read_to_string(top.0.join("vault/Entities/Inside jokes.md")).unwrap();
    assert!(text.starts_with("---\ncreated: ") && text.contains("\n# Inside jokes\n"), "{text}");
    assert_eq!(
        text.matches("they laughed when I said \"The fan does cardio all day.\" (to: tell me about the fan)\n").count(),
        1,
        "{text}"
    );
    let top = Top::new("laugh-in");
    std::fs::create_dir_all(top.0.join("vault/People")).unwrap();
    symlink(top.0.join("vault/People"), top.0.join("vault/Entities")).unwrap();
    laugh(&top);
    assert!(std::fs::read_to_string(top.0.join("vault/People/Inside jokes.md")).unwrap().contains("they laughed when I said"));
}

#[test]
fn an_entities_link_that_leads_out_of_the_vault_gets_no_laugh() {
    a_link_out_of_the_vault_gets_nothing(&Top::new("laugh-out"), "Entities", laugh);
}

#[test]
fn inside_jokes_that_are_a_link_are_neither_added_to_nor_made() {
    let top = Top::new("laugh-file");
    std::fs::create_dir_all(top.0.join("vault/Entities")).unwrap();
    let note = top.0.join("vault/Entities/Inside jokes.md");
    let elsewhere = top.0.join("elsewhere.md");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    symlink(&elsewhere, &note).unwrap();
    laugh(&top);
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n");
    std::fs::remove_file(&note).unwrap();
    symlink(top.0.join("not-there.md"), &note).unwrap();
    laugh(&top);
    assert!(!top.0.join("not-there.md").exists(), "the link's target was made");
}

/// The folder's lock held as the core's vault write holds it (rust/sarina/src/dirlock.rs: an exclusive flock on the
/// folder itself, from reading the note to renaming its new copy over it) while `write` adds a line in another thread:
/// the line waits for the lock, and the core's rewrite and the line both end up in `note`.
fn a_held_lock_makes_it_wait(dir: &Path, note: &str, write: impl FnOnce() + Send + 'static) -> String {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let path = dir.join(note);
    let held = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY).open(dir).unwrap();
    // The set-up write has let the folder go, but a program another test starts at that moment can still hold it: a
    // started child has a copy of every descriptor until its exec closes them (O_CLOEXEC included), and a copy of the
    // set-up write's folder keeps its lock. So the lock is waited for, a few seconds at most, as the core waits for it.
    let start = std::time::Instant::now();
    // SAFETY: flock on a descriptor this test owns
    while unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "the core's lock: still held after 5 s");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let old = std::fs::read_to_string(&path).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let done2 = done.clone();
    let writer = std::thread::spawn(move || {
        write();
        done2.store(true, Ordering::SeqCst);
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(!done.load(Ordering::SeqCst), "the line was added while the core held the folder");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old, "the note changed while the core held the folder");
    // the core's rewrite of what it read, through a new file renamed over the note, then the lock let go
    let tmp = dir.join(format!("{note}.tmp"));
    std::fs::write(&tmp, format!("{old}\nthe core's line\n")).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    drop(held);
    writer.join().unwrap();
    assert!(done.load(Ordering::SeqCst));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(&format!("{old}\nthe core's line\n")), "the core's rewrite was lost: {text}");
    text
}

#[test]
fn a_joke_waits_for_the_folders_lock_and_no_line_is_lost() {
    let top = Top::new("jokes-lock");
    joke(&top);
    let dir = top.0.join("vault/Jokes");
    let note = names(&dir).remove(0);
    let env = top.env();
    let text = a_held_lock_makes_it_wait(&dir, &note, move || {
        ask::log_joke("another joke about the cat please", "[joking] The cat filed a complaint.", &env).unwrap();
    });
    assert!(text.contains(" | they said: tell me a joke about printers | I said: The printer had a paper cut.\n"), "{text}");
    assert!(text.ends_with(" | they said: another joke about the cat please | I said: The cat filed a complaint.\n"), "{text}");
}

#[test]
fn a_laugh_waits_for_the_folders_lock_and_no_line_is_lost() {
    let top = Top::new("laugh-lock");
    laugh(&top);
    let dir = top.0.join("vault/Entities");
    let env = top.env();
    let text = a_held_lock_makes_it_wait(&dir, "Inside jokes.md", move || {
        ask::note_laugh(Some(("and the kettle".into(), "The kettle sings louder than I do.".into())), &env).unwrap();
    });
    assert!(text.contains("they laughed when I said \"The fan does cardio all day.\""), "{text}");
    assert!(text.ends_with("they laughed when I said \"The kettle sings louder than I do.\" (to: and the kettle)\n"), "{text}");
}

#[test]
fn a_days_note_that_is_not_utf8_is_read_lossily_and_gets_the_line() {
    let top = Top::new("daily-bytes");
    let note = todays_note(&top);
    let mut old = std::fs::read(&note).unwrap();
    old.extend_from_slice(b"- 08:00 a caf\xe9 note saved in Latin-1\n\n## Status (as of 09:00)\n- disk fine\n");
    std::fs::write(&note, &old).unwrap();
    note_at(&top.0, &top.vault(), "one thing").expect("the check-up goes on");
    let text = std::fs::read_to_string(&note).expect("the note is UTF-8 now");
    assert!(text.contains("- 08:00 a caf\u{fffd} note saved in Latin-1\n"), "{text}");
    let (line, status) = (text.find("check-up: one thing\n").expect("the line"), text.find("\n## Status (").expect("the status"));
    assert!(line < status, "{text}");
}

/// The check-up run whole, as its timer starts it, in a network namespace of its own (`unshare -rn`): there nothing
/// answers on Heimdall's fixed address, so the real Heimdall is never asked. Nothing else it starts is on its PATH.
#[test]
fn a_check_up_with_a_days_note_that_is_not_utf8_finishes_and_keeps_its_state() {
    let skip = || {
        let why = "needs unshare -rn (a network namespace of the test's own): the whole check-up did not run";
        assert!(std::env::var_os("SARINA_VOICE_NO_SKIPS").is_none_or(|v| v != "1"), "{why}");
        eprintln!("skipped: {why}");
    };
    let Some(unshare) = ["/usr/bin/unshare", "/bin/unshare"].into_iter().find(|p| Path::new(p).exists()) else { return skip() };
    if !std::process::Command::new(unshare).args(["-rn", "true"]).status().is_ok_and(|s| s.success()) {
        return skip();
    }
    let top = Top::new("checkup-bytes");
    for d in ["bin", "home", "state"] {
        std::fs::create_dir_all(top.0.join(d)).unwrap();
    }
    let note = todays_note(&top);
    std::fs::write(&note, b"# a note saved in Latin-1: caf\xe9\n").unwrap();
    let at = |rel: &str| top.0.join(rel).to_str().unwrap().to_string();
    let out = std::process::Command::new(unshare)
        .args(["-rn", env!("CARGO_BIN_EXE_sarina-voice"), "checkup"])
        .env_clear()
        .envs([("PATH", at("bin")), ("HOME", at("home")), ("XDG_STATE_HOME", at("state")), ("SARINA_VAULT", top.vault())])
        // the test's own time zone, so that the check-up's day is the day of the note made above
        .envs(std::env::var_os("TZ").map(|tz| ("TZ".to_string(), tz.to_string_lossy().into_owned())))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "all fine\n");
    let state = std::fs::read_to_string(top.0.join("state/sarina/checkup.json")).expect("the state file was written");
    assert!(state.contains("\"last\""), "{state}");
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(text.starts_with("# a note saved in Latin-1: caf\u{fffd}\n") && text.contains(" check-up: all fine\n"), "{text}");
}

/// checkup::security_review through the hook binary, whose environment is the call's own: `sarina` and `notify-send`
/// are stand-ins in the test's `bin`, the whole PATH, so the real ones are never started. Its answer ("ok" or "crash").
#[cfg(feature = "testhook")]
fn security_review(top: &Top, vault: &str) -> sarina_voice::json::Value {
    security_review_at(&top.0, vault)
}

/// [`security_review`] with the test's folder named, for a call made in another thread.
#[cfg(feature = "testhook")]
fn security_review_at(root: &Path, vault: &str) -> sarina_voice::json::Value {
    use sarina_voice::json::{self, Value};
    use std::io::Write;
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    for (name, body) in [("sarina", "echo 'Summary: nothing urgent.'; echo 'Do now: 1. fix kvm'"), ("notify-send", ":")] {
        std::fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(bin.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let at = |rel: &str| json::s(root.join(rel).to_str().unwrap());
    let environ = json::obj(vec![("PATH", at("bin")), ("HOME", at("home")), ("XDG_DATA_HOME", at("data"))]);
    let req = json::obj(vec![
        ("fn", json::s("security_review")),
        ("args", Value::Arr(vec![environ.clone(), json::s(vault), Value::Arr(vec![json::s("/dev/kvm is 0666 (every account)")])])),
        ("environ", environ),
    ]);
    let mut hook = std::process::Command::new(env!("CARGO_BIN_EXE_sarina-voice-testhook"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(hook.stdin.take().unwrap(), "{}", json::dumps(&req)).unwrap();
    let out = hook.wait_with_output().unwrap();
    json::loads(String::from_utf8(out.stdout).unwrap().trim()).unwrap()
}

#[cfg(feature = "testhook")]
#[test]
fn a_security_link_that_leads_out_of_the_vault_gets_no_review() {
    // the review is kept where it goes without a vault, and the answer names that note
    let top = Top::new("security-out");
    let away = top.0.join("away");
    std::fs::create_dir_all(&away).unwrap();
    symlink(&away, top.0.join("vault/Security")).unwrap();
    let got = security_review(&top, &top.vault());
    assert_eq!(names(&away), Vec::<String>::new(), "written through the link: {got:?}");
    let kept = top.0.join("data/sarina/security-reviews");
    let said = got.get("ok").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| panic!("{got:?}"));
    assert!(said.starts_with("security review of 1 new finding(s) saved in ") && said.contains(kept.to_str().unwrap()), "{said}");
    assert!(only_file(&kept).contains("Do now: 1. fix kvm"));
    // and one that leads nowhere: its target is not made
    std::fs::remove_file(top.0.join("vault/Security")).unwrap();
    symlink(top.0.join("not-there"), top.0.join("vault/Security")).unwrap();
    assert!(security_review(&top, &top.vault()).get("ok").is_some());
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
}

#[cfg(feature = "testhook")]
#[test]
fn a_security_review_goes_into_a_security_folder_of_the_vaults_own_and_never_through_a_linked_note() {
    let top = Top::new("security-own");
    assert!(security_review(&top, &top.vault()).get("ok").is_some());
    assert!(security_review(&top, &top.vault()).get("ok").is_some());
    let dir = top.0.join("vault/Security");
    let text = only_file(&dir);
    assert!(text.starts_with("---\ncreated: ") && text.contains("tags: [security]"), "{text}");
    assert_eq!(text.matches("tags: [security]").count(), 1, "{text}");
    assert_eq!(text.matches("# Security review ").count(), 2, "{text}");
    // today's note a link to a file outside the vault: that file is not added to, and the review is kept where it goes
    // without a vault
    let name = names(&dir).remove(0);
    let elsewhere = top.0.join("elsewhere.md");
    let kept = top.0.join("data/sarina/security-reviews");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(&elsewhere, dir.join(&name)).unwrap();
    let got = security_review(&top, &top.vault());
    assert!(got.get("ok").and_then(|v| v.as_str()).is_some_and(|s| s.contains(kept.to_str().unwrap())), "{got:?}");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n");
    assert_eq!(only_file(&kept).matches("# Security review ").count(), 1);
    std::fs::remove_file(dir.join(&name)).unwrap();
    symlink(top.0.join("not-there.md"), dir.join(&name)).unwrap();
    assert!(security_review(&top, &top.vault()).get("ok").is_some());
    assert!(!top.0.join("not-there.md").exists(), "the link's target was made");
    assert_eq!(only_file(&kept).matches("# Security review ").count(), 2);
}

/// What the whole check-up with a stand-in Heimdall needs, or why it cannot run here (skipped, a failure under
/// SARINA_VOICE_NO_SKIPS=1): `unshare` and python3.
fn checkup_tools() -> Result<(&'static str, &'static str), String> {
    let unshare = ["/usr/bin/unshare", "/bin/unshare"].into_iter().find(|p| Path::new(p).exists());
    let Some(unshare) = unshare else { return Err("needs unshare: the whole check-up did not run".into()) };
    let Some(python) = ["/usr/bin/python3", "/bin/python3"].into_iter().find(|p| Path::new(p).exists()) else {
        return Err("needs python3 for the stand-in Heimdall: the whole check-up did not run".into());
    };
    if !std::process::Command::new(unshare).args(["-rn", "true"]).status().is_ok_and(|s| s.success()) {
        return Err("needs unshare -rn (a network namespace of the test's own): the whole check-up did not run".into());
    }
    Ok((unshare, python))
}

fn skip(why: &str) {
    assert!(std::env::var_os("SARINA_VOICE_NO_SKIPS").is_none_or(|v| v != "1"), "{why}");
    eprintln!("skipped: {why}");
}

/// The check-up run whole with a stand-in for Heimdall's API that reports one finding (tests/heimdall_ns.py, in a
/// network namespace of the test's own, so the real Heimdall is never asked), `sarina` and `notify-send` stand-ins on
/// its PATH, and no state file, so the finding is new each time. `wrap` goes before the check-up's own command line.
/// Its exit status, output and error output.
fn checkup_with_a_finding(top: &Top, (unshare, python): (&str, &str), wrap: &[&str]) -> (Option<i32>, String, String) {
    let bin = top.0.join("bin");
    for d in ["bin", "home", "state"] {
        std::fs::create_dir_all(top.0.join(d)).unwrap();
    }
    for (name, body) in [("sarina", "echo 'Summary: nothing urgent.'; echo 'Do now: 1. fix kvm'"), ("notify-send", ":")] {
        std::fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(bin.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let audit = r#"{"hardening": [{"id": "kvm-world-writable", "now": "/dev/kvm is 0666 (every account)"}]}"#;
    std::fs::write(top.0.join("audit.json"), audit).unwrap();
    let at = |rel: &str| top.0.join(rel).to_str().unwrap().to_string();
    let _ = std::fs::remove_file(top.0.join("state/sarina/checkup.json"));
    let out = std::process::Command::new(unshare)
        .args(["-rn", python, "-I", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/heimdall_ns.py")])
        .args([at("audit.json"), at("quarantine.json"), at("heimdall.log"), "--".into()])
        .args(wrap)
        .args([env!("CARGO_BIN_EXE_sarina-voice"), "checkup"])
        .env_clear()
        .envs([
            ("PATH", at("bin")),
            ("HOME", at("home")),
            ("XDG_STATE_HOME", at("state")),
            ("XDG_DATA_HOME", at("data")),
            ("SARINA_VAULT", top.vault()),
        ])
        .envs(std::env::var_os("TZ").map(|tz| ("TZ".to_string(), tz.to_string_lossy().into_owned())))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The whole check-up with today's Security note a link out of the vault, a link that leads nowhere, then a folder:
/// the name is left alone, the review is kept where it goes without a vault, one line on the error output says so,
/// and the check-up finishes and keeps its state.
#[test]
fn a_link_or_a_folder_under_todays_security_note_is_left_alone_and_the_check_up_finishes() {
    let tools = match checkup_tools() {
        Ok(t) => t,
        Err(why) => return skip(&why),
    };
    let top = Top::new("security-checkup");
    let today = format!("{}.md", sarina_voice::py::LocalTime::now().date_iso());
    let (security, kept) = (top.0.join("vault/Security"), top.0.join("data/sarina/security-reviews"));
    std::fs::create_dir_all(&security).unwrap();
    let elsewhere = top.0.join("elsewhere.md");
    std::fs::write(&elsewhere, "someone else's\n").unwrap();
    for (i, what) in ["a link out of the vault", "a link that leads nowhere", "a folder"].into_iter().enumerate() {
        let note = security.join(&today);
        let _ = std::fs::remove_file(&note);
        let _ = std::fs::remove_dir(&note);
        match i {
            0 => symlink(&elsewhere, &note).unwrap(),
            1 => symlink(top.0.join("not-there.md"), &note).unwrap(),
            _ => std::fs::create_dir(&note).unwrap(),
        }
        let (code, stdout, stderr) = checkup_with_a_finding(&top, tools, &[]);
        assert_eq!(code, Some(0), "{what}: {stdout}{stderr}");
        assert_eq!(stdout, "all fine\n", "{what}");
        let state = std::fs::read_to_string(top.0.join("state/sarina/checkup.json")).expect("the state file was written");
        assert!(state.contains("hard|kvm-world-writable|"), "{what}: {state}");
        assert_eq!(stderr.lines().count(), 1, "{what}: {stderr}");
        assert!(stderr.contains(&format!("Security/{today}")) && stderr.contains("kept outside the vault"), "{what}: {stderr}");
        // the name is left as it was planted, and nothing is made where a link points
        let st = std::fs::symlink_metadata(&note).unwrap();
        assert!(if i == 2 { st.is_dir() } else { st.file_type().is_symlink() }, "{what}: the name was replaced");
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's\n", "{what}");
        assert!(!top.0.join("not-there.md").exists(), "{what}: the link's target was made");
        if i == 2 {
            assert_eq!(names(&note), Vec::<String>::new(), "{what}: written into the folder");
        }
        let review = std::fs::read_to_string(kept.join(&today)).expect("the review kept outside the vault");
        assert_eq!(review.matches("Do now: 1. fix kvm").count(), i + 1, "{what}: {review}");
        let day = std::fs::read_to_string(top.0.join("vault/Daily").join(&today)).unwrap();
        assert!(day.contains(&format!("saved in {}", kept.join(&today).display())), "{what}: {day}");
    }
}

/// The whole check-up with `Security` itself a plain file, then a folder this account may not enter (mode 000): the
/// name is left as it is, the review is kept where it goes without a vault, one line on the error output says why,
/// and the check-up finishes and keeps its state, so the next day's run is not stopped by it either.
#[test]
fn a_security_that_is_a_file_or_a_folder_that_cannot_be_opened_does_not_stop_the_check_up() {
    let tools = match checkup_tools() {
        Ok(t) => t,
        Err(why) => return skip(&why),
    };
    // root enters a folder of mode 000 all the same: that case would prove nothing
    // SAFETY: geteuid has no preconditions
    let root = unsafe { libc::geteuid() } == 0;
    // inside `unshare -r` the check-up is that namespace's root, which enters a folder of mode 000 too: it runs with no
    // capabilities at all
    let setpriv = ["/usr/bin/setpriv", "/bin/setpriv"].into_iter().find(|p| Path::new(p).exists());
    let top = Top::new("security-unopenable");
    let today = format!("{}.md", sarina_voice::py::LocalTime::now().date_iso());
    let (security, kept) = (top.0.join("vault/Security"), top.0.join("data/sarina/security-reviews"));
    let mut runs = 0;
    for what in ["a plain file", "a folder of mode 000"] {
        let wrap: Vec<&str> = if what == "a plain file" {
            std::fs::write(&security, "someone's file\n").unwrap();
            vec![]
        } else {
            if root {
                skip("runs as root, which enters a folder of mode 000: that case did not run");
                continue;
            }
            let Some(setpriv) = setpriv else {
                skip("needs setpriv (the check-up without the namespace root's capabilities): that case did not run");
                continue;
            };
            std::fs::remove_file(&security).unwrap();
            std::fs::create_dir(&security).unwrap();
            std::fs::set_permissions(&security, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
            vec![setpriv, "--bounding-set=-all", "--"]
        };
        runs += 1;
        let (code, stdout, stderr) = checkup_with_a_finding(&top, tools, &wrap);
        if security.is_dir() {
            std::fs::set_permissions(&security, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        assert_eq!(code, Some(0), "{what}: {stdout}{stderr}");
        assert_eq!(stdout, "all fine\n", "{what}");
        let state = std::fs::read_to_string(top.0.join("state/sarina/checkup.json")).expect("the state file was written");
        assert!(state.contains("hard|kvm-world-writable|"), "{what}: {state}");
        assert_eq!(stderr.lines().count(), 1, "{what}: {stderr}");
        assert!(stderr.starts_with("Security cannot be opened (") && stderr.contains("kept outside the vault"), "{what}: {stderr}");
        // the name is left as it was
        if what == "a plain file" {
            assert_eq!(std::fs::read_to_string(&security).unwrap(), "someone's file\n", "{what}");
        } else {
            assert_eq!(names(&security), Vec::<String>::new(), "{what}: written into the folder");
        }
        let review = std::fs::read_to_string(kept.join(&today)).expect("the review kept outside the vault");
        assert_eq!(review.matches("Do now: 1. fix kvm").count(), runs, "{what}: {review}");
        let day = std::fs::read_to_string(top.0.join("vault/Daily").join(&today)).unwrap();
        assert!(day.contains(&format!("saved in {}", kept.join(&today).display())), "{what}: {day}");
    }
}

/// What the check-up kept outside the vault for today when `Daily` could not take its lines: one line for "all fine"
/// and one for the security review, in that order.
fn lines_kept_outside(top: &Top, today: &str, what: &str) {
    let kept = std::fs::read_to_string(top.0.join("data/sarina/daily").join(today)).expect("the lines kept outside the vault");
    let lines: Vec<&str> = kept.lines().collect();
    assert_eq!(lines.len(), 2, "{what}: {kept}");
    assert!(lines[0].starts_with("- ") && lines[0].ends_with(" check-up: all fine"), "{what}: {kept}");
    let review = top.0.join("vault/Security").join(today);
    assert!(lines[1].ends_with(&format!(" check-up: security review of 1 new finding(s) saved in {}", review.display())), "{what}: {kept}");
    assert!(std::fs::read_to_string(&review).unwrap().contains("Do now: 1. fix kvm"), "{what}");
}

/// The whole check-up with `Daily` itself a plain file: the name is left as it is, the day's lines are kept where they
/// go without a vault, one line on the error output says why, and the check-up finishes and keeps its state.
#[test]
fn a_daily_that_is_a_file_does_not_stop_the_check_up() {
    let tools = match checkup_tools() {
        Ok(t) => t,
        Err(why) => return skip(&why),
    };
    let top = Top::new("daily-a-file");
    let today = format!("{}.md", sarina_voice::py::LocalTime::now().date_iso());
    let daily = top.0.join("vault/Daily");
    std::fs::write(&daily, "someone's file\n").unwrap();
    let (code, stdout, stderr) = checkup_with_a_finding(&top, tools, &[]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert_eq!(stdout, "all fine\n");
    let state = std::fs::read_to_string(top.0.join("state/sarina/checkup.json")).expect("the state file was written");
    assert!(state.contains("hard|kvm-world-writable|") && state.contains("\"last\""), "{state}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.starts_with("Daily cannot be opened (") && stderr.contains("kept outside the vault"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&daily).unwrap(), "someone's file\n", "the name was changed");
    lines_kept_outside(&top, &today, "a plain file");
}

/// The whole check-up with today's note in a `Daily` this account may not write to (mode 0555: no new copy of the
/// note can be made there, so it cannot be written anew): the note is left as it is, the day's lines are kept where
/// they go without a vault, one line on the error output says why, and the check-up finishes and keeps its state.
#[test]
fn a_days_note_that_cannot_be_written_does_not_stop_the_check_up() {
    let tools = match checkup_tools() {
        Ok(t) => t,
        Err(why) => return skip(&why),
    };
    // root writes into a folder of mode 0555 all the same: that case would prove nothing. So does the namespace root
    // inside `unshare -r`: the check-up runs with no capabilities at all, as in the test of a Security of mode 000
    // SAFETY: geteuid has no preconditions
    if unsafe { libc::geteuid() } == 0 {
        return skip("runs as root, which writes into a folder of mode 0555: the whole check-up did not run");
    }
    let Some(setpriv) = ["/usr/bin/setpriv", "/bin/setpriv"].into_iter().find(|p| Path::new(p).exists()) else {
        return skip("needs setpriv (the check-up without the namespace root's capabilities): the whole check-up did not run");
    };
    let top = Top::new("daily-unwritable");
    let note = todays_note(&top);
    let today = note.file_name().unwrap().to_str().unwrap().to_string();
    let before = std::fs::read(&note).unwrap();
    let daily = top.0.join("vault/Daily");
    std::fs::set_permissions(&daily, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
    let (code, stdout, stderr) = checkup_with_a_finding(&top, tools, &[setpriv, "--bounding-set=-all", "--"]);
    std::fs::set_permissions(&daily, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert_eq!(stdout, "all fine\n");
    let state = std::fs::read_to_string(top.0.join("state/sarina/checkup.json")).expect("the state file was written");
    assert!(state.contains("hard|kvm-world-writable|") && state.contains("\"last\""), "{state}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.starts_with(&format!("Daily/{today} cannot be written (")) && stderr.contains("kept outside the vault"), "{stderr}");
    assert_eq!(std::fs::read(&note).unwrap(), before, "the note was changed");
    assert_eq!(names(&daily), std::slice::from_ref(&today), "a copy was left");
    lines_kept_outside(&top, &today, "an unwritable note");
}

/// The review waits for the folder's lock while a vault write holds it (a_held_lock_makes_it_wait): the vault write's
/// rewrite of today's note and the review both end up in it.
#[cfg(feature = "testhook")]
#[test]
fn a_security_review_waits_for_the_folders_lock_and_no_line_is_lost() {
    let top = Top::new("security-lock");
    assert!(security_review(&top, &top.vault()).get("ok").is_some());
    let dir = top.0.join("vault/Security");
    let note = names(&dir).remove(0);
    let (root, vault) = (top.0.clone(), top.vault());
    let text = a_held_lock_makes_it_wait(&dir, &note, move || {
        let got = security_review_at(&root, &vault);
        assert!(got.get("ok").and_then(|v| v.as_str()).is_some_and(|s| s.contains("vault/Security/")), "{got:?}");
    });
    assert_eq!(text.matches("# Security review ").count(), 2, "{text}");
    assert_eq!(text.matches("tags: [security]").count(), 1, "{text}");
    assert!(text.ends_with("Do now: 1. fix kvm\n"), "{text}");
}

#[test]
fn a_file_outside_the_vault_is_added_to_only_when_it_is_a_regular_file_of_its_own() {
    // py::append_text (the timing log, the review kept outside the vault): a link under the name is not followed, one
    // that leads nowhere is not made, a named pipe is not waited on
    let top = Top::new("append-outside");
    let at = |rel: &str| top.0.join(rel).to_str().unwrap().to_string();
    sarina_voice::py::append_text(&at("own.log"), "one\n").unwrap();
    sarina_voice::py::append_text(&at("own.log"), "two\n").unwrap();
    assert_eq!(std::fs::read_to_string(at("own.log")).unwrap(), "one\ntwo\n");
    std::fs::write(at("elsewhere"), "someone else's\n").unwrap();
    symlink(at("elsewhere"), at("linked.log")).unwrap();
    assert!(sarina_voice::py::append_text(&at("linked.log"), "three\n").is_err());
    assert_eq!(std::fs::read_to_string(at("elsewhere")).unwrap(), "someone else's\n");
    symlink(at("not-there"), at("dangling.log")).unwrap();
    assert!(sarina_voice::py::append_text(&at("dangling.log"), "three\n").is_err());
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
    let c = std::ffi::CString::new(at("pipe.log")).unwrap();
    // SAFETY: a NUL-ended name
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert!(sarina_voice::py::append_text(&at("pipe.log"), "three\n").is_err());
}
