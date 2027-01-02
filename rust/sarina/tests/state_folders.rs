//! One writer at a time in the vault's Daily and Talks folders (not Go's behaviour; docs/RUST_PORT.md "Differences from
//! Go"): the day's note saved under the folder's lock, on the note as it is after the probe, through a name of its own;
//! and vault-tidy's second look at the talk log after its question. Made-up vaults; `sarina-rs` under the test guard.

mod common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use common::{names, sarina, shown, Top};
use sarina::daily;
use sarina::insight::{tidy, tidy_apply};
use sarina::vault::Vault;

// ---- the day's note ------------------------------------------------------------------------------------------------

fn status(minute: usize) -> daily::Status {
    daily::Status { at: ("2026-12-09".into(), format!("10:{:02}", minute % 60)), cores: 4, load: 0.5, ..Default::default() }
}

#[test]
fn two_reports_at_once_both_land_and_the_note_is_never_empty() {
    let top = Top::new("daily-reports");
    let vault = top.s("vault");
    let day = "2026-12-09";
    let file = top
        .write("vault/Daily/2026-12-09.md", "---\ncreated: 2026-12-09\ntags: [daily]\n---\n\n# 2026-12-09\n\n- 09:00 check-up: all fine\n");
    let stop = Arc::new(AtomicBool::new(false));
    let (stop2, file2) = (stop.clone(), file.clone());
    let watcher = std::thread::spawn(move || {
        let mut looks = 0;
        while !stop2.load(Ordering::SeqCst) {
            let b = std::fs::read(&file2).expect("the note is always there");
            assert!(b.starts_with(b"---\ncreated: 2026-12-09\n") && b.ends_with(b"\n"), "a reader saw {:?}", shown(&b));
            looks += 1;
        }
        looks
    });
    let workers: Vec<_> = (0..2)
        .map(|w| {
            let vault = vault.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
                    daily::update_status(&vault, day, &status(w * 20 + i)).unwrap();
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    assert!(watcher.join().unwrap() > 0);
    let n = daily::load(&vault, day);
    assert_eq!(n.numbers.len(), 40, "every report's numbers line is there:\n{}", n.render());
    assert!(n.head.iter().any(|l| l == "- 09:00 check-up: all fine"));
    assert_eq!(names(&top.0.join("vault/Daily")), ["2026-12-09.md"], "no copy is left behind");
}

/// The check-up's line as packaging/voice writes it: under the folder's lock, the note read, the line put above the
/// status section, the new note renamed into place.
fn checkup_line(vault: &str, day: &str, line: &str) {
    let dir = format!("{vault}/Daily");
    let _held = sarina::dirlock::exclusive(dir.as_bytes()).unwrap();
    let p = format!("{dir}/{day}.md");
    let old = std::fs::read_to_string(&p).unwrap();
    let cut = old.find("\n## Status (").map_or(old.len(), |i| i + 1);
    let tmp = format!("{dir}/.daily-checkup.tmp");
    std::fs::write(&tmp, format!("{}{line}\n{}", &old[..cut], &old[cut..])).unwrap();
    std::fs::rename(&tmp, &p).unwrap();
}

#[test]
fn a_check_up_line_added_while_a_report_runs_is_kept() {
    let top = Top::new("daily-checkup");
    let vault = top.s("vault");
    let day = "2026-12-09";
    top.write("vault/Daily/2026-12-09.md", "---\ncreated: 2026-12-09\ntags: [daily]\n---\n\n# 2026-12-09\n\n");
    let v2 = vault.clone();
    let reports = std::thread::spawn(move || {
        for i in 0..40 {
            daily::update_status(&v2, day, &status(i)).unwrap();
        }
    });
    for i in 0..40 {
        checkup_line(&vault, day, &format!("- 10:{i:02} check-up: line {i}"));
    }
    reports.join().unwrap();
    let n = daily::load(&vault, day);
    for i in 0..40 {
        assert!(n.head.contains(&format!("- 10:{i:02} check-up: line {i}")), "line {i} was lost:\n{}", n.render());
    }
    assert_eq!(n.numbers.len(), 40);

    // the note as it was before a probe is not what is saved after it: `sarina daily-report` reads it again
    let stale = daily::load(&vault, day);
    checkup_line(&vault, day, "- 11:00 check-up: added during the probe");
    let saved = daily::update_status(&vault, day, &status(59)).unwrap();
    assert!(!stale.head.contains(&"- 11:00 check-up: added during the probe".to_string()));
    assert!(saved.head.contains(&"- 11:00 check-up: added during the probe".to_string()));
    assert_eq!(daily::load(&vault, day), saved);
}

#[test]
fn a_report_writes_through_a_name_of_its_own_and_clears_what_a_stopped_one_left() {
    let top = Top::new("daily-temp");
    let vault = top.s("vault");
    let day = "2026-12-09";
    // someone else's file under the name Go's save removed and wrote through, and a link under a name like ours
    let foreign = top.write("vault/Daily/2026-12-09.md.tmp", "not ours");
    let elsewhere = top.write("elsewhere.txt", "someone else's file");
    std::os::unix::fs::symlink(&elsewhere, top.0.join("vault/Daily/.daily-123.tmp")).unwrap();
    let saved = daily::update_status(&vault, day, &status(1)).unwrap();
    assert_eq!(std::fs::read_to_string(&foreign).unwrap(), "not ours");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "someone else's file");
    assert_eq!(names(&top.0.join("vault/Daily")), ["2026-12-09.md", "2026-12-09.md.tmp"], "the stopped report's copy is cleared");
    let file = top.0.join("vault/Daily/2026-12-09.md");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved.render());
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o644);
    // a vault write to the day's note waits for the same lock and lands on the saved note
    let v = Vault::open(&vault).unwrap();
    v.write(None, "Daily/2026-12-09", "a line from a vault write", "append", day).unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().ends_with("\n\na line from a vault write\n"));
}

#[test]
fn a_daily_folder_that_leads_out_of_the_vault_is_not_written_to() {
    let top = Top::new("daily-link");
    let day = "2026-12-09";
    let outside = top.dir("outside");
    for (vault, target) in [("out", outside.clone()), ("dead", top.0.join("not-there"))] {
        std::os::unix::fs::symlink(&target, top.dir(vault).join("Daily")).unwrap();
        let e = daily::update_status(&top.s(vault), day, &status(1)).unwrap_err();
        assert_eq!(e, "Daily is a link that leads out of the vault: the day's note is not written", "{vault}");
        assert!(daily::lock(&top.s(vault)).is_none());
    }
    assert!(names(&outside).is_empty(), "written through the link: {:?}", names(&outside));
    assert!(std::fs::symlink_metadata(top.0.join("not-there")).is_err());
    // a Daily that is a link to a folder inside the vault is that folder; a vault reached through a link is the vault
    let inside = top.dir("in/Notes of the day");
    std::os::unix::fs::symlink("Notes of the day", top.0.join("in/Daily")).unwrap();
    std::os::unix::fs::symlink(top.0.join("in"), top.0.join("by-link")).unwrap();
    for vault in ["in", "by-link"] {
        let saved = daily::update_status(&top.s(vault), day, &status(2)).unwrap();
        assert_eq!(std::fs::read_to_string(inside.join("2026-12-09.md")).unwrap(), saved.render(), "{vault}");
    }
    assert_eq!(names(&inside), ["2026-12-09.md"]);
    // and one that is not there yet is made
    top.dir("new");
    daily::update_status(&top.s("new"), day, &status(3)).unwrap();
    assert_eq!(names(&top.0.join("new/Daily")), ["2026-12-09.md"]);
}

// ---- vault-tidy: the talk log as it is after the question ----------------------------------------------------------

const TALKS: &str = "# Talks 2020-01\n\n\
- 2020-01-05 10:00 | they said: hello | I said: Hi!\n\
- 2020-01-05 10:05 | they said: I decided to call my cat Pixel | I said: A fine name.\n\
- 2020-01-05 10:06 | they said: thanks | I said: Any time.\n";
const KEPT: &str = "# Talks 2020-01\n\n- 2020-01-05 10:05 | they said: I decided to call my cat Pixel | I said: A fine name.\n";
const ADDED: &str = "- 2020-01-05 10:07 | they said: remember that Pixel hates the vacuum | I said: Noted.\n";

fn tidied(snapshot: &[u8]) -> (Vec<u8>, usize) {
    let now_ns = 1_800_000_000i128 * 1_000_000_000;
    let (kept, dropped, _) = tidy(snapshot, now_ns, 30 * 24 * 3_600_000_000_000);
    (kept.join(&b"\n"[..]), dropped.len())
}

#[test]
fn tidy_keeps_what_was_said_while_it_asked() {
    let top = Top::new("tidy");
    let file = top.write("vault/Talks/2020-01.md", TALKS);
    let path = file.to_str().unwrap().as_bytes();
    let (kept, dropped) = tidied(TALKS.as_bytes());
    assert_eq!((shown(&kept).as_str(), dropped), (KEPT, 2));

    // nothing happened meanwhile: the kept lines, in a file with the mode it had
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(true));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), KEPT);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);

    // an exchange was added after the lines were shown: it stays, the tidied lines go
    std::fs::write(&file, format!("{TALKS}{ADDED}")).unwrap();
    assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(true));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEPT}{ADDED}"));

    // the snapshot's last line had no end and went: what was added still starts a line
    let open = TALKS.trim_end();
    let (kept_open, _) = tidied(open.as_bytes());
    assert_eq!(shown(&kept_open), KEPT.trim_end());
    std::fs::write(&file, format!("{open}{ADDED}")).unwrap();
    assert_eq!(tidy_apply(path, open.as_bytes(), &kept_open), Ok(true));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEPT}{ADDED}"));

    // the file was changed in another way: left alone
    for other in [TALKS.replace("Pixel", "Pixie"), TALKS[..40].to_string(), String::new()] {
        std::fs::write(&file, &other).unwrap();
        assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
    }

    // a link was put where the file was: nothing is written through it, even to a file that holds the same lines
    let elsewhere = top.write("elsewhere.md", TALKS);
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(false));
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), TALKS);
    assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
    std::fs::remove_file(&file).unwrap();
    assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(false), "a file that is gone is not made again");

    // bytes that are not UTF-8 in a kept line stay the bytes they are
    let mut odd = TALKS.as_bytes().to_vec();
    odd.extend_from_slice(b"a note in between \xff\xfe kept as it is\n");
    std::fs::write(&file, &odd).unwrap();
    let (kept_odd, dropped) = tidied(&odd);
    assert_eq!(dropped, 2);
    assert_eq!(tidy_apply(path, &odd, &kept_odd), Ok(true));
    let mut want = KEPT.as_bytes().to_vec();
    want.extend_from_slice(b"a note in between \xff\xfe kept as it is\n");
    assert_eq!(std::fs::read(&file).unwrap(), want);
    assert_eq!(names(&top.0.join("vault/Talks")), ["2020-01.md"], "no copy is left behind");

    // the folder itself was put aside and a link to another folder stands in its place: nothing is written into that
    let away = top.dir("away");
    std::fs::write(away.join("2020-01.md"), TALKS).unwrap();
    std::fs::rename(top.0.join("vault/Talks"), top.0.join("vault/Talks-before")).unwrap();
    std::os::unix::fs::symlink(&away, top.0.join("vault/Talks")).unwrap();
    assert_eq!(tidy_apply(path, TALKS.as_bytes(), &kept), Ok(false));
    assert_eq!(std::fs::read_to_string(away.join("2020-01.md")).unwrap(), TALKS);
    assert_eq!(names(&away), ["2020-01.md"]);
}

#[test]
fn vault_tidy_waits_for_the_answer_and_then_looks_again() {
    let top = Top::new("tidy-command");
    let vault = top.dir("vault");
    let file = top.write("vault/Talks/2020-01.md", TALKS);
    let other = top.write("vault/Talks/2020-02.md", TALKS.replace("2020-01", "2020-02"));
    let mut child = sarina(&top, &["vault-tidy", "--path", vault.to_str().unwrap()], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // the lines are shown and the question stands
    let mut out = child.stdout.take().unwrap();
    let mut asked = Vec::new();
    let mut byte = [0u8; 1];
    while !asked.ends_with(b"[y/N] ") {
        assert_eq!(out.read(&mut byte).unwrap(), 1, "the question never came: {}", shown(&asked));
        asked.push(byte[0]);
    }
    assert!(shown(&asked).contains("Remove these lines (4)?"), "{}", shown(&asked));
    // meanwhile an exchange is spoken and logged, and the other month is edited by hand
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(ADDED.as_bytes()).unwrap();
    std::fs::write(&other, "# Talks 2020-02\n\nrewritten by hand\n").unwrap();
    child.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let mut rest = String::new();
    out.read_to_string(&mut rest).unwrap();
    let done = child.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", shown(&done.stderr));
    assert_eq!(
        rest,
        "Talks/2020-02.md changed in the meantime, so it was left alone. To tidy it, run vault-tidy again\nLines removed: 2\n"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEPT}{ADDED}"));
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "# Talks 2020-02\n\nrewritten by hand\n");
    assert_eq!(names(&top.0.join("vault/Talks")), ["2020-01.md", "2020-02.md"]);
}
