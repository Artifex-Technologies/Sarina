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

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use support::World;

/// A stand-in model server: every connection is counted, the body of every chat completion asked is kept, and each is
/// answered with the next of its replies (the last one again when they run out), as a stream when the request asks for
/// one. Anything else is a 404.
struct Model {
    url: String,
    connections: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<String>>>,
}

/// `text` as a JSON string.
fn json_str(text: &str) -> String {
    sarina_voice::json::dumps(&sarina_voice::json::s(text))
}

impl Model {
    fn answering(text: &str) -> Model {
        Model::replying(&[(text, "stop")])
    }

    /// Each reply's text with the finish reason it ends with ("length": cut off at the output limit).
    fn replying(replies: &[(&str, &'static str)]) -> Model {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let (connections, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (counted, log) = (connections.clone(), asked.clone());
        let replies: Vec<(String, &str)> = replies.iter().map(|(t, f)| (json_str(t), *f)).collect();
        std::thread::spawn(move || {
            for c in ln.incoming() {
                let Ok(mut c) = c else { return };
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = c.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let Ok(read_half) = c.try_clone() else { continue };
                let mut r = BufReader::new(read_half);
                let (mut first, mut n, mut line) = (String::new(), 0usize, String::new());
                while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if first.is_empty() {
                        first = line.clone();
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            n = v.trim().parse().unwrap_or(0);
                        }
                    }
                    line.clear();
                }
                let mut body = vec![0u8; n.min(4 << 20)];
                let _ = r.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                if !first.starts_with("POST /v1/chat/completions ") {
                    let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let (text, finish) = &replies[log.lock().unwrap().len().min(replies.len() - 1)];
                let usage = r#""usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}"#;
                let answer = if body.contains(r#""stream":true"#) {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
                         data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":null}}]}}\n\n\
                         data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"{finish}\"}}],{usage}}}\n\n\
                         data: [DONE]\n\n"
                    )
                } else {
                    let doc = format!(
                        "{{\"id\":\"c1\",\"object\":\"chat.completion\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"message\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":\"{finish}\"}}],{usage}}}"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}",
                        doc.len()
                    )
                };
                log.lock().unwrap().push(body);
                let _ = c.write_all(answer.as_bytes());
            }
        });
        Model { url, connections, asked }
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// The bodies of the chat completions asked so far.
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// The core to run, or None when none was named (a failure where skips are).
fn core() -> Option<std::path::PathBuf> {
    let Some(path) = std::env::var_os("SARINA_VOICE_TEST_CORE").filter(|p| !p.is_empty()) else {
        let why = "SARINA_VOICE_TEST_CORE names no sarina-rs (built in rust/ with `--features testhook`): the spoken turns against the real core did not run";
        assert!(std::env::var_os("SARINA_VOICE_NO_SKIPS").is_none_or(|v| v != "1"), "{why}");
        // written past the test harness, which keeps a passing test's output to itself: a run that did nothing says so
        let _ = writeln!(std::io::stderr(), "skipped: {why}");
        return None;
    };
    let path = std::fs::canonicalize(&path).unwrap_or_else(|e| panic!("SARINA_VOICE_TEST_CORE={path:?}: {e}"));
    if let Err(why) = reads_a_made_up_lock(&path) {
        panic!("{path:?} is not run here: {why}");
    }
    Some(path)
}

/// The reason in the made-up lock the program is asked about.
const LOCK_REASON: &str = "the lock of the real-core test, made up";

/// Whether `core` stops at a lock that SARINA_CONTAINED_PATH names, asked of the program itself: only a build with the test
/// hooks reads the variable, and the installed build would ask Heimdall's own lock (a name in its bytes proves neither).
/// It is started with a command that does not exist, in a made-up home with nothing on PATH, so a build that does not
/// stop runs nothing. Err: what it did instead.
fn reads_a_made_up_lock(core: &std::path::Path) -> Result<(), String> {
    let w = World::new(&format!("hook-check-{}", core.file_name().and_then(|n| n.to_str()).unwrap_or("core")));
    w.write("lock", &format!("{{\"reason\":\"{LOCK_REASON}\"}}"));
    let out = std::process::Command::new(core)
        .arg("no-such-command-the-hook-check")
        .env_clear()
        .envs([("HOME", w.path("home")), ("PATH", w.path("bin")), ("TZ", "UTC".into()), ("SARINA_CONTAINED_PATH", w.path("lock"))])
        .current_dir(w.root.join("work"))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("it does not start: {e}"))?;
    let err = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(3) && out.stdout.is_empty() && err.contains(&format!("Heimdall has contained me ({LOCK_REASON})")) {
        return Ok(());
    }
    Err(format!(
        "it does not stop at the lock SARINA_CONTAINED_PATH names (built without `--features testhook`?): exit status {:?}, {err:?}",
        out.status.code()
    ))
}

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
         echo \"sarina: Heimdall has contained me (${why%\\\"*}). The owner releases me\" >&2; exit 3; fi\nexit 2",
    );
    // stops at another lock (Heimdall's own), whatever the variable names
    let other = program("other", "echo \"sarina: Heimdall has contained me (the real one).\" >&2\nexit 3");
    assert!(reads_a_made_up_lock(&named).is_err(), "a name in the bytes was taken for the hooks");
    assert!(reads_a_made_up_lock(&other).is_err(), "another lock was taken for the made-up one");
    assert!(reads_a_made_up_lock(&w.root.join("cores/none")).is_err(), "a program that does not start");
    assert_eq!(reads_a_made_up_lock(&hooked), Ok(()));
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
