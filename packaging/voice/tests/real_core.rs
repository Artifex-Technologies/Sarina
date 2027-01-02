//! labyrinth-ask-sarina with the real core behind it, not a stand-in `sarina`: a spoken conversation of two turns, with
//! the model server's address in `sarina.env` changed between them. The follow-up is answered by the server configured
//! now, and the one the conversation began on is not dialled again (docs/RUST_PORT.md, "A session whose file names
//! another model server goes on with the configured one"; the core's own side is rust/sarina/tests/resume_now.rs). And a
//! question whose first reply is reasoning alone, cut off before its block closed: the core asks again and withdraws
//! that reply, and the answer is spoken once and whole (the core's side is rust/sarina/tests/draft_marker.rs).
//!
//! The core is `sarina-rs` built with its `testhook` feature (so Heimdall's lock is a made-up path), named by
//! SARINA_VOICE_TEST_CORE; the program is first asked whether it stops at a made-up lock, and one that does not is not
//! run. Without the variable the test does nothing and says so on the error output (also when the
//! harness shows no output of a passing test), and with SARINA_VOICE_NO_SKIPS=1 (CI) that is a failure. The two model servers are loopback stand-ins on free ports; home, run folder, session folder
//! and PATH are the made-up computer's (tests/support), so no setting, model, vault or service of this computer is used.

mod support;

use support::{core, reads_a_made_up_lock, Model, World};

#[test]
fn the_hook_check_asks_the_program_not_its_bytes() {
    let w = World::new("hook-check-stand-ins");
    let program = |name: &str, body: &str| {
        w.write(&format!("cores/{name}"), &format!("#!/bin/sh\n{body}\n"));
        let p = w.root.join("cores").join(name);
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        p
    };
    // the variable's name in its bytes, but the lock it names is never read
    let named = program("named", "# SARINA_CONTAINED_PATH\necho \"sarina: unknown command\" >&2\nexit 2");
    // stops at whatever lock the variable names, with its reason
    let hooked = program(
        "hooked",
        "if [ -f \"$SARINA_CONTAINED_PATH\" ]; then read -r lock < \"$SARINA_CONTAINED_PATH\"; why=${lock#*:\\\"}\n\
         echo \"sarina: Heimdall has contained Sarina (${why%\\\"*}). To release Sarina\" >&2; exit 3; fi\nexit 2",
    );
    // stops at another lock (Heimdall's own), whatever the variable names
    let other = program("other", "echo \"sarina: Heimdall has contained Sarina (the real one).\" >&2\nexit 3");
    assert!(reads_a_made_up_lock(&named).is_err(), "a name in the bytes was taken for the hooks");
    assert!(reads_a_made_up_lock(&other).is_err(), "another lock was taken for the made-up one");
    assert!(reads_a_made_up_lock(&w.root.join("cores/none")).is_err(), "a program that does not start");
    assert_eq!(reads_a_made_up_lock(&hooked), Ok(()));
}

/// Checks made at once each keep their own lock: the tests of one binary ask about the same core together, and a check
/// that shared another's folder lost its lock to that one's fresh start (SAR-188's packaging run, and main's of 2026-12-11).
#[test]
fn hook_checks_made_at_once_each_keep_their_lock() {
    let w = World::new("hook-check-at-once");
    w.write(
        "cores/hooked",
        // a core that stops at whatever lock the variable names, with its reason (as in the test above)
        "#!/bin/sh\nif [ -f \"$SARINA_CONTAINED_PATH\" ]; then read -r lock < \"$SARINA_CONTAINED_PATH\"; why=${lock#*:\\\"}\n\
         echo \"sarina: Heimdall has contained Sarina (${why%\\\"*}). To release Sarina\" >&2; exit 3; fi\nexit 2\n",
    );
    let hooked = w.root.join("cores/hooked");
    std::fs::set_permissions(&hooked, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let hooked = hooked.clone();
            std::thread::spawn(move || (0..10).map(|_| reads_a_made_up_lock(&hooked)).find(Result::is_err))
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), None, "a check lost its lock to another made at the same time");
    }
}

#[test]
fn the_follow_up_after_the_server_changed_is_answered_by_the_configured_one() {
    let Some(core) = core() else { return };
    let w = World::new("real-core");
    std::os::unix::fs::symlink(&core, w.root.join("bin/sarina")).unwrap();
    let (one, two) = (Model::answering("The first server says hello."), Model::answering("The second server says hello."));
    let settings = |m: &Model| {
        w.write(
            "home/.config/labyrinth/sarina.env",
            &format!("OPENAI_BASE_URL={}\nOPENAI_MODEL=made-up-model\nOPENAI_API_KEY=sk-made-up\n", m.url),
        );
    };
    let env = [
        ("SARINA_CONTAINED_PATH", "<D>/no-lock"),
        ("SARINA_HELPERS_BIN", "<D>/bin/sarina-helpers"),
        ("SARINA_ACCESS_TIER", "0"),
        ("SARINA_SESSION_NOTES", "0"),
        ("SARINA_CONTEXT_DISCOVERY", "0"),
        ("LABYRINTH_TONE", "0"),
    ];

    settings(&one);
    let (code, out) = w.ask(&["--voice", "--conversation", "t1", "what do you think about the rain today"], &env);
    assert_eq!((code, out.as_str()), (0, "The first server says hello.\n"));
    assert_eq!(two.connections(), 0, "the server that is not configured yet was dialled");
    let first = one.asked();
    assert!(!first.is_empty() && first.last().unwrap().contains("what do you think about the rain today"), "{first:?}");
    assert!(first.last().unwrap().contains(r#""stream":true"#), "a spoken answer is streamed: {first:?}");
    // the conversation is kept: one session file, and its name where the follow-up finds it
    let id = w.read("run/labyrinth-sarina/conv-t1.session").expect("the conversation's session was noted");
    let file = w.read(&format!("sessions/{id}.json")).expect("the session file");
    assert!(file.contains(&one.url), "the session file names the server it began on");

    settings(&two);
    let before = one.connections();
    let (code, out) = w.ask(&["--voice", "--conversation", "t1", "and what do you say about tomorrow then"], &env);
    assert_eq!((code, out.as_str()), (0, "The second server says hello.\n"));
    assert_eq!(one.connections(), before, "the server the conversation began on was dialled again");
    assert_eq!(one.asked().len(), first.len());
    let asked = two.asked();
    let last = asked.last().expect("the configured server was not asked");
    for part in ["what do you think about the rain today", "The first server says hello.", "and what do you say about tomorrow then"] {
        assert!(last.contains(part), "the follow-up went without {part:?}: {last}");
    }
    assert!(last.find("The first server says hello.") < last.find("and what do you say about tomorrow then"), "{last}");
    // it was a `resume` of the same session, which now names the configured server
    assert_eq!(w.read("run/labyrinth-sarina/conv-t1.session").unwrap(), id);
    let file = w.read(&format!("sessions/{id}.json")).unwrap();
    assert!(file.contains(&two.url) && !file.contains(&one.url), "the session file after the follow-up: {file}");
}

#[test]
fn an_answer_asked_again_after_a_reply_of_reasoning_alone_is_spoken_once_whole() {
    let Some(core) = core() else { return };
    let w = World::new("real-core-empty-reply");
    std::os::unix::fs::symlink(&core, w.root.join("bin/sarina")).unwrap();
    // the first reply is all reasoning, cut off at the output limit before it closed: the core finds no answer in it and
    // asks again; the second is the answer
    let model = Model::replying(&[
        ("<think>They ask about the rain. It rained", "length"),
        ("It will rain until noon. Take a coat when you go out.", "stop"),
    ]);
    w.write(
        "home/.config/labyrinth/sarina.env",
        &format!("OPENAI_BASE_URL={}\nOPENAI_MODEL=made-up-model\nOPENAI_API_KEY=sk-made-up\n", model.url),
    );
    let env = [
        ("SARINA_CONTAINED_PATH", "<D>/no-lock"),
        ("SARINA_HELPERS_BIN", "<D>/bin/sarina-helpers"),
        ("SARINA_ACCESS_TIER", "0"),
        ("SARINA_SESSION_NOTES", "0"),
        ("SARINA_CONTEXT_DISCOVERY", "0"),
        ("LABYRINTH_TONE", "0"),
    ];
    let (code, out) = w.ask(&["--voice", "what do you think about the rain today"], &env);
    assert_eq!(model.asked().len(), 2, "the core did not ask again after the empty reply: {out:?}");
    assert_eq!((code, out.as_str()), (0, "It will rain until noon.\nTake a coat when you go out.\n"));
}
