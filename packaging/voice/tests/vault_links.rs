//! The talk log and the check-up's line where `Talks` or `Daily` is a link: a folder that leads out of the vault (or
//! nowhere) gets nothing, a link that stays inside the vault is written through, as the core does it for the day's note
//! (rust/sarina/src/daily). A made-up vault under the temporary folder; no model, no stand-in, a plain `cargo test`.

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
    checkup::note(top.0.join("linked").to_str().unwrap(), "all fine").unwrap();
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
    checkup::note(&top.vault(), "all fine").unwrap();
    let text = only_file(&top.0.join("vault/Daily"));
    assert!(text.starts_with("---\ncreated: "), "{text}");
    assert!(text.ends_with(" check-up: all fine\n"), "{text}");
    // the second line goes above the status section, the file keeps its mode, no copy is left
    let dir = top.0.join("vault/Daily");
    let file = dir.join(&names(&dir)[0]);
    std::fs::write(&file, format!("{text}\n## Status (as of 09:00)\n- disk fine\n")).unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    checkup::note(&top.vault(), "one thing").unwrap();
    let text = only_file(&dir);
    let (line, status) = (text.find("check-up: one thing\n").expect("the line"), text.find("\n## Status (").expect("the status"));
    assert!(line < status, "{text}");
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o640);
}

#[test]
fn a_daily_link_that_leads_out_of_the_vault_gets_no_check_up_line() {
    let top = Top::new("daily-out");
    let away = top.0.join("away");
    std::fs::create_dir_all(&away).unwrap();
    symlink(&away, top.0.join("vault/Daily")).unwrap();
    checkup::note(&top.vault(), "all fine").unwrap();
    assert_eq!(names(&away), Vec::<String>::new(), "written through the link");
    std::fs::remove_file(top.0.join("vault/Daily")).unwrap();
    symlink("../away", top.0.join("vault/Daily")).unwrap();
    checkup::note(&top.vault(), "all fine").unwrap();
    assert_eq!(names(&away), Vec::<String>::new(), "written through the relative link");
    // a link that leads nowhere: its target is not made
    std::fs::remove_file(top.0.join("vault/Daily")).unwrap();
    symlink(top.0.join("not-there"), top.0.join("vault/Daily")).unwrap();
    checkup::note(&top.vault(), "all fine").unwrap();
    assert!(!top.0.join("not-there").exists(), "the link's target was made");
    assert_eq!(names(&top.0), ["away", "vault"]);
}

#[test]
fn a_daily_link_that_stays_in_the_vault_is_written_through() {
    let top = Top::new("daily-in");
    std::fs::create_dir_all(top.0.join("vault/Journal")).unwrap();
    symlink(top.0.join("vault/Journal"), top.0.join("vault/Daily")).unwrap();
    checkup::note(&top.vault(), "all fine").unwrap();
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
    checkup::note(&top.vault(), "all fine").unwrap();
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
    checkup::note(&top.vault(), "one thing").unwrap();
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
    let vault = top.vault();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(checkup::note(&vault, "one thing").is_ok()));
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
    symlink("Talks-own", vault.join("own-link")).unwrap();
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
