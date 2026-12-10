//! labyrinth-ask-sarina with the real core behind it, not a stand-in `sarina`: a spoken conversation of two turns, with
//! the model server's address in `sarina.env` changed between them. The follow-up is answered by the server configured
//! now, and the one the conversation began on is not dialled again (docs/RUST_PORT.md, "A session whose file names
//! another model server goes on with the configured one"; the core's own side is rust/sarina/tests/resume_now.rs).
//!
//! The core is `sarina-rs` built with its `testhook` feature (so Heimdall's lock is a made-up path), named by
//! SARINA_VOICE_TEST_CORE; without the variable the test does nothing and says so on the error output (also when the
//! harness shows no output of a passing test), and with SARINA_VOICE_NO_SKIPS=1 (CI) that is a failure. The two model servers are loopback stand-ins on free ports; home, run folder, session folder
//! and PATH are the made-up computer's (tests/support), so no setting, model, vault or service of this computer is used.

mod support;

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use support::World;

/// A stand-in model server: every connection is counted, the body of every chat completion asked is kept, and each is
/// answered with one text, as a stream when the request asks for one. Anything else is a 404.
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
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let (connections, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (counted, log, text) = (connections.clone(), asked.clone(), json_str(text));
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
                let usage = r#""usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}"#;
                let answer = if body.contains(r#""stream":true"#) {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
                         data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":null}}]}}\n\n\
                         data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],{usage}}}\n\n\
                         data: [DONE]\n\n"
                    )
                } else {
                    let doc = format!(
                        "{{\"id\":\"c1\",\"object\":\"chat.completion\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"message\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":\"stop\"}}],{usage}}}"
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
    // only a build with the test hooks reads the variable that names a made-up lock; the installed build would ask
    // Heimdall's own
    let hook = b"SARINA_CONTAINED_PATH";
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.windows(hook.len()).any(|w| w == hook), "{path:?} was built without `--features testhook`: it is not run here");
    Some(path)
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
