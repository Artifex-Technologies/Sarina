//! The conversation marker Heimdall waits on (`conv-ID.session` in `$XDG_RUNTIME_DIR/labyrinth-sarina`, src/convmark.rs):
//! there before the first question is passed on, for typed and spoken questions, with or without a conversation, and never
//! followed or written where it is not this account's own regular file. A stand-in `sarina` (tests/support) writes down
//! which markers it saw while it was answering; no model, no real runtime folder.

mod support;

use std::os::unix::fs::FileTypeExt;
use std::time::{Duration, Instant};
use support::World;

const RUN: &str = "run/labyrinth-sarina";

/// A stand-in `sarina` that writes down, for every marker it finds while it answers, `NAME:empty` or `NAME:full` (a line
/// each, in seen.log), makes a new session when `makes_session`, and answers "Hi there." to `chat`, `resume` and `route`
/// (a spoken question about the disk).
fn answering(w: &World, makes_session: bool) {
    let run = support::quoted(&w.path(RUN));
    let seen = support::quoted(&w.path("seen.log"));
    let session = if makes_session { format!(": > {}/s01.json", support::quoted(&w.path("sessions"))) } else { String::new() };
    w.sarina(&format!(
        "route) printf 'disk\\n' ;;\nchat|resume)\n  for f in {run}/conv-*.session; do\n    [ -e \"$f\" ] || [ -L \"$f\" ] || continue\n    \
         if [ -L \"$f\" ]; then k=link; elif [ -s \"$f\" ]; then k=full; else k=empty; fi\n    \
         printf '%s:%s\\n' \"${{f##*/}}\" \"$k\" >> {seen}\n  done\n  {session}\n  printf 'Hi there.\\n' ;;"
    ));
}

fn seen(w: &World) -> Vec<String> {
    w.read("seen.log").unwrap_or_default().lines().map(str::to_string).collect()
}

fn markers(w: &World) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(w.root.join(RUN))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("conv-") && n.ends_with(".session"))
        .collect();
    v.sort();
    v
}

#[test]
fn a_conversations_marker_is_there_before_its_first_answer_typed_or_spoken() {
    for voice in [false, true] {
        let w = World::new(if voice { "mark-first-spoken" } else { "mark-first-typed" });
        answering(&w, true);
        let mut args = vec!["--conversation", "c1"];
        if voice {
            args.push("--voice");
        }
        args.push("how full is my disk");
        let (code, out) = w.ask(&args, &[]);
        assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}");
        // while the first question was answered the marker was there, still empty (no session yet)
        assert_eq!(seen(&w), ["conv-c1.session:empty"], "voice {voice}");
        // afterwards it names the session the turn made
        assert_eq!(w.read(&format!("{RUN}/conv-c1.session")).as_deref(), Some("s01"), "voice {voice}");
        // the next turn resumes it, the marker unchanged
        let (code, _) = w.ask(&args, &[]);
        assert_eq!(code, 0);
        assert_eq!(w.sarina_calls("resume").len(), 1, "voice {voice}: {:?}", w.calls());
        assert_eq!(w.read(&format!("{RUN}/conv-c1.session")).as_deref(), Some("s01"));
    }
}

#[test]
fn a_question_without_a_conversation_is_marked_while_it_runs_typed_or_spoken() {
    for voice in [false, true] {
        let w = World::new(if voice { "mark-once-spoken" } else { "mark-once-typed" });
        // left behind by a run that crashed: not this run's, so it is neither used nor removed
        w.write(&format!("{RUN}/conv-once-1-1.session"), "");
        answering(&w, false);
        let mut args = vec![];
        if voice {
            args.push("--voice");
        }
        args.push("how full is my disk");
        let (code, out) = w.ask(&args, &[]);
        assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}");
        let seen = seen(&w);
        assert_eq!(seen.len(), 2, "voice {voice}: {seen:?}");
        assert_eq!(seen[0], "conv-once-1-1.session:empty");
        assert!(seen[1].starts_with("conv-once-") && seen[1].ends_with(".session:empty"), "voice {voice}: {seen:?}");
        // and it is gone when the program ends; the one left behind stays
        assert_eq!(markers(&w), ["conv-once-1-1.session"], "voice {voice}");
    }
}

#[test]
fn a_marker_left_empty_is_no_session_yet_and_a_later_turn_fills_it() {
    let w = World::new("mark-empty");
    // the first turn made no session (or the program crashed after the marker was made): the marker stays, empty
    answering(&w, false);
    let (code, _) = w.ask(&["--conversation", "c2", "hello"], &[]);
    assert_eq!(code, 0);
    assert_eq!(w.read(&format!("{RUN}/conv-c2.session")).as_deref(), Some(""));
    // the next turn starts a session afresh and notes it
    answering(&w, true);
    let (code, _) = w.ask(&["--conversation", "c2", "hello again"], &[]);
    assert_eq!(code, 0);
    assert_eq!(w.sarina_calls("chat").len(), 2, "{:?}", w.calls());
    assert!(w.sarina_calls("resume").is_empty());
    assert_eq!(w.read(&format!("{RUN}/conv-c2.session")).as_deref(), Some("s01"));
    assert_eq!(markers(&w), ["conv-c2.session"]);
}

#[test]
fn a_marker_removed_during_the_answer_is_not_made_again() {
    // the panel ends the conversation (and removes its marker) while the first answer is still written
    let w = World::new("mark-removed");
    let marker = support::quoted(&w.path(&format!("{RUN}/conv-c3.session")));
    let sessions = support::quoted(&w.path("sessions"));
    w.sarina(&format!("chat) {}/rm {marker}; : > {sessions}/s01.json; printf 'Hi.\\n' ;;", bin_dir()));
    let (code, _) = w.ask(&["--conversation", "c3", "hello"], &[]);
    assert_eq!(code, 0);
    assert!(!w.root.join(RUN).join("conv-c3.session").exists(), "the ended conversation's marker came back");
}

/// Where the system's rm lives (the stand-ins' PATH holds nothing of the system).
fn bin_dir() -> &'static str {
    ["/usr/bin", "/bin"].into_iter().find(|d| std::path::Path::new(d).join("rm").exists()).expect("an rm program")
}

#[test]
fn a_marker_that_is_a_link_is_neither_followed_nor_written() {
    for voice in [false, true] {
        let w = World::new(if voice { "mark-link-spoken" } else { "mark-link-typed" });
        answering(&w, true);
        // a link to a file that names a session: not resumed, the file not touched
        w.write("elsewhere/target", "evil1");
        std::os::unix::fs::symlink(w.root.join("elsewhere/target"), w.root.join(RUN).join("conv-l1.session")).unwrap();
        // a link to nowhere: nothing is made where it points
        std::os::unix::fs::symlink(w.root.join("elsewhere/new"), w.root.join(RUN).join("conv-l2.session")).unwrap();
        // the last turn's file a link: not read, not written through
        w.write(&format!("{RUN}/conv-l3.session"), "");
        w.write("elsewhere/last", "keep me");
        std::os::unix::fs::symlink(w.root.join("elsewhere/last"), w.root.join(RUN).join("conv-l3.session.last")).unwrap();
        for id in ["l1", "l2", "l3"] {
            let mut args = vec!["--conversation", id];
            if voice {
                args.push("--voice");
            }
            args.push("how full is my disk");
            let (code, out) = w.ask(&args, &[]);
            assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}, {id}");
            let _ = std::fs::remove_file(w.root.join("sessions/s01.json"));
        }
        assert!(w.sarina_calls("resume").is_empty(), "voice {voice}: a linked marker was followed: {:?}", w.calls());
        assert_eq!(w.sarina_calls("chat").len(), 3);
        assert!(w.calls().iter().flatten().all(|a| a != "evil1"));
        assert_eq!(w.read("elsewhere/target").as_deref(), Some("evil1"), "voice {voice}");
        assert!(!w.root.join("elsewhere/new").exists(), "voice {voice}: a marker was made through a link");
        assert_eq!(w.read("elsewhere/last").as_deref(), Some("keep me"), "voice {voice}");
        for name in ["conv-l1.session", "conv-l2.session", "conv-l3.session.last"] {
            assert!(std::fs::symlink_metadata(w.root.join(RUN).join(name)).unwrap().file_type().is_symlink(), "{name}");
        }
        // the questions behind the links were marked on their own while they ran (and l3's own marker named its session)
        let seen = seen(&w);
        assert_eq!(seen.iter().filter(|s| s.starts_with("conv-once-")).count(), 2, "voice {voice}: {seen:?}");
        assert_eq!(w.read(&format!("{RUN}/conv-l3.session")).as_deref(), Some("s01"));
        assert_eq!(markers(&w), ["conv-l1.session", "conv-l2.session", "conv-l3.session"], "voice {voice}");
    }
}

#[test]
fn a_marker_that_is_a_named_pipe_is_not_waited_on() {
    let w = World::new("mark-fifo");
    answering(&w, true);
    let p = w.root.join(RUN).join("conv-p1.session");
    let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let mut child = w.command("ask-sarina", &["--conversation", "p1", "hello"], &[]).stdout(std::process::Stdio::null()).spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the program waited on a named pipe under the marker's name");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0));
    assert!(std::fs::symlink_metadata(&p).unwrap().file_type().is_fifo(), "the pipe was replaced");
    assert!(w.sarina_calls("resume").is_empty());
}

/// `rel`'s time set `secs` seconds back.
fn aged(w: &World, rel: &str, secs: u64) {
    let f = std::fs::File::options().write(true).open(w.root.join(rel)).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(secs)).unwrap();
}

#[test]
fn a_later_turn_after_a_long_pause_makes_the_markers_time_now_before_it_asks() {
    let w = World::new("mark-touch");
    // the last answer was 11 minutes ago: Heimdall no longer counts the marker
    w.write(&format!("{RUN}/conv-t1.session"), "abc123");
    w.write(&format!("{RUN}/conv-t1.session.last"), "how full is my disk\nHalf full.");
    aged(&w, &format!("{RUN}/conv-t1.session"), 660);
    aged(&w, &format!("{RUN}/conv-t1.session.last"), 660);
    // a reference 5 minutes old: the stand-in writes down whether the marker is newer when it is asked
    w.write("ref", "");
    aged(&w, "ref", 300);
    let marker = support::quoted(&w.path(&format!("{RUN}/conv-t1.session")));
    let refp = support::quoted(&w.path("ref"));
    let seen = support::quoted(&w.path("seen.log"));
    w.sarina(&format!("resume) if [ {marker} -nt {refp} ]; then printf fresh > {seen}; else printf old > {seen}; fi; printf 'Hi.\\n' ;;"));
    let (code, _) = w.ask(&["--conversation", "t1", "and now"], &[]);
    assert_eq!(code, 0);
    assert_eq!(w.sarina_calls("resume").len(), 1, "{:?}", w.calls());
    assert_eq!(w.read("seen.log").as_deref(), Some("fresh"), "the marker was still old when the question was asked");
    assert_eq!(w.read(&format!("{RUN}/conv-t1.session")).as_deref(), Some("abc123"), "the refresh changed the content");
}

#[test]
fn a_marker_larger_than_64_kib_is_not_used() {
    let w = World::new("mark-big");
    answering(&w, true);
    let big = "a".repeat(64 * 1024 + 1);
    w.write(&format!("{RUN}/conv-b1.session"), &big);
    let (code, _) = w.ask(&["--conversation", "b1", "hello"], &[]);
    assert_eq!(code, 0);
    assert!(w.sarina_calls("resume").is_empty(), "a marker of more than 64 KiB was resumed");
    assert_eq!(w.sarina_calls("chat").len(), 1);
    assert_eq!(w.read(&format!("{RUN}/conv-b1.session")).as_deref(), Some(big.as_str()), "it was written");
    assert!(seen(&w).iter().any(|s| s.starts_with("conv-once-")), "the question was not marked on its own: {:?}", seen(&w));
    // 64 KiB exactly is still a marker
    let w = World::new("mark-big-edge");
    answering(&w, true);
    w.write(&format!("{RUN}/conv-b2.session"), &"a".repeat(64 * 1024));
    let (code, _) = w.ask(&["--conversation", "b2", "hello"], &[]);
    assert_eq!(code, 0);
    assert_eq!(w.sarina_calls("resume").len(), 1, "{:?}", w.calls().len());
}

#[test]
fn a_last_turn_larger_than_64_kib_is_no_last_turn() {
    let w = World::new("last-big");
    answering(&w, false);
    w.write(&format!("{RUN}/conv-e1.session"), "abc123");
    let echo = "you named the router bob again";
    // read whole, the answer before would make this question an echo of Sarina's own voice (exit 3)
    w.write(&format!("{RUN}/conv-e1.session.last"), &format!("{}\nHa, {echo}.", "q".repeat(64 * 1024)));
    let (code, out) = w.ask(&["--voice", "--conversation", "e1", echo], &[]);
    assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "a last turn of more than 64 KiB was read");
    // the same file within the limit is read: the echo is turned away
    let w = World::new("last-small");
    answering(&w, false);
    w.write(&format!("{RUN}/conv-e1.session"), "abc123");
    w.write(&format!("{RUN}/conv-e1.session.last"), &format!("q\nHa, {echo}."));
    let (code, _) = w.ask(&["--voice", "--conversation", "e1", echo], &[]);
    assert_eq!(code, 3);
}

/// The names of the markers in the folder `rel` (no folder: none).
fn markers_in(w: &World, rel: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(w.root.join(rel))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("conv-")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn a_question_without_a_conversation_writes_no_marker_through_a_linked_folder() {
    for voice in [false, true] {
        let w = World::new(if voice { "once-dirlink-spoken" } else { "once-dirlink-typed" });
        // labyrinth-sarina is a link to a folder elsewhere: the marker is not made there, and the question is still answered
        std::fs::remove_dir(w.root.join(RUN)).unwrap();
        std::fs::create_dir_all(w.root.join("elsewhere/dir")).unwrap();
        std::os::unix::fs::symlink(w.root.join("elsewhere/dir"), w.root.join(RUN)).unwrap();
        answering(&w, false);
        let mut args = vec![];
        if voice {
            args.push("--voice");
        }
        args.push("how full is my disk");
        let (code, out) = w.ask(&args, &[]);
        assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}");
        assert!(seen(&w).is_empty(), "voice {voice}: a marker was made through the link: {:?}", seen(&w));
        assert!(markers_in(&w, "elsewhere/dir").is_empty(), "voice {voice}: {:?}", markers_in(&w, "elsewhere/dir"));
        assert!(std::fs::symlink_metadata(w.root.join(RUN)).unwrap().file_type().is_symlink(), "voice {voice}: the link was replaced");
    }
}

#[test]
fn a_question_without_a_conversation_writes_no_marker_through_a_linked_runtime_folder() {
    for voice in [false, true] {
        let w = World::new(if voice { "once-rtlink-spoken" } else { "once-rtlink-typed" });
        // $XDG_RUNTIME_DIR is a link to the run folder: nothing is made through it
        std::os::unix::fs::symlink(w.root.join("run"), w.root.join("runlink")).unwrap();
        answering(&w, false);
        let mut args = vec![];
        if voice {
            args.push("--voice");
        }
        args.push("how full is my disk");
        let (code, out) = w.ask(&args, &[("XDG_RUNTIME_DIR", "<D>/runlink")]);
        assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}");
        assert!(seen(&w).is_empty(), "voice {voice}: a marker was made through the link: {:?}", seen(&w));
        assert!(markers(&w).is_empty(), "voice {voice}");
    }
}

#[test]
fn a_missing_markers_folder_is_made_private_for_a_question_without_a_conversation() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new("once-missing");
    std::fs::remove_dir(w.root.join(RUN)).unwrap();
    answering(&w, false);
    let (code, out) = w.ask(&["how full is my disk"], &[]);
    assert_eq!((code, out.as_str()), (0, "Hi there.\n"));
    let seen = seen(&w);
    assert!(seen.len() == 1 && seen[0].starts_with("conv-once-") && seen[0].ends_with(".session:empty"), "{seen:?}");
    let m = std::fs::symlink_metadata(w.root.join(RUN)).unwrap();
    assert!(m.is_dir());
    assert_eq!(m.permissions().mode() & 0o7777, 0o700);
    assert!(markers(&w).is_empty(), "the marker was not removed");
}

/// A conversation in a folder that is reached through a link (labyrinth-sarina, or the run-time folder itself) is asked as a
/// question without one: nothing there is read, written or made, and the question is answered (SAR-238).
#[test]
fn a_conversation_follows_no_linked_folder() {
    for voice in [false, true] {
        for runtime in [false, true] {
            let w = World::new(&format!("conv-dirlink-{voice}-{runtime}"));
            answering(&w, true);
            // what is there would be resumed, and the last turn would make the question an echo (exit 3)
            let echo = "you named the router bob again";
            let (env, there) = if runtime {
                std::os::unix::fs::symlink(w.root.join("run"), w.root.join("runlink")).unwrap();
                (vec![("XDG_RUNTIME_DIR", w.path("runlink"))], RUN.to_string())
            } else {
                std::fs::remove_dir(w.root.join(RUN)).unwrap();
                std::fs::create_dir_all(w.root.join("elsewhere/dir")).unwrap();
                std::os::unix::fs::symlink(w.root.join("elsewhere/dir"), w.root.join(RUN)).unwrap();
                (vec![], "elsewhere/dir".to_string())
            };
            w.write(&format!("{there}/conv-d1.session"), "abc123");
            w.write(&format!("{there}/conv-d1.session.last"), &format!("q\nHa, {echo}."));
            aged(&w, &format!("{there}/conv-d1.session"), 660);
            let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
            for id in ["d1", "d2"] {
                let mut args = vec!["--conversation", id];
                if voice {
                    args.push("--voice");
                }
                args.push(echo);
                let (code, out) = w.ask(&args, &env);
                assert_eq!((code, out.as_str()), (0, "Hi there.\n"), "voice {voice}, runtime {runtime}, {id}");
                let _ = std::fs::remove_file(w.root.join("sessions/s01.json"));
            }
            assert!(w.sarina_calls("resume").is_empty(), "voice {voice}, runtime {runtime}: {:?}", w.calls());
            assert_eq!(markers_in(&w, &there), ["conv-d1.session", "conv-d1.session.last"], "voice {voice}, runtime {runtime}");
            assert_eq!(w.read(&format!("{there}/conv-d1.session")).as_deref(), Some("abc123"));
            assert_eq!(w.read(&format!("{there}/conv-d1.session.last")).as_deref(), Some(format!("q\nHa, {echo}.").as_str()));
            let age = std::fs::metadata(w.root.join(&there).join("conv-d1.session")).unwrap().modified().unwrap().elapsed().unwrap();
            assert!(age > Duration::from_secs(600), "voice {voice}, runtime {runtime}: its time was made now");
        }
    }
}

/// The folder a conversation began in is the one it ends in: one put in its place while the answer was written gets nothing.
#[test]
fn a_folder_that_changes_hands_during_the_answer_is_not_written_to() {
    let w = World::new("conv-swap");
    let (run, sessions) = (w.path(RUN), support::quoted(&w.path("sessions")));
    std::fs::create_dir_all(w.root.join("elsewhere/dir")).unwrap();
    w.write("elsewhere/dir/conv-s1.session", "");
    let elsewhere = support::quoted(&w.path("elsewhere/dir"));
    w.sarina(&format!(
        "chat) {bin}/mv {run} {run_old}; {bin}/ln -s {elsewhere} {run}; : > {sessions}/s01.json; printf 'Hi.\\n' ;;",
        bin = bin_dir(),
        run_old = support::quoted(&format!("{run}.old")),
        run = support::quoted(&run),
    ));
    let (code, _) = w.ask(&["--voice", "--conversation", "s1", "hello"], &[]);
    assert_eq!(code, 0);
    assert_eq!(markers_in(&w, "elsewhere/dir"), ["conv-s1.session"]);
    assert_eq!(w.read("elsewhere/dir/conv-s1.session").as_deref(), Some(""));
    assert_eq!(w.read(&format!("{RUN}.old/conv-s1.session")).as_deref(), Some("s01"));
    assert_eq!(markers_in(&w, &format!("{RUN}.old")), ["conv-s1.session", "conv-s1.session.last"]);
}
