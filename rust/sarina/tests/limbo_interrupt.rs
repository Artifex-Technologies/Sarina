//! A run in a Limbo guest is waited for under the caller's context: Ctrl-C (the turn's cancel) during limbo_validate
//! or forge_run ends the wait at once, between two status checks and in the middle of one, and the answer says what
//! became of the run. The agent socket is a stand-in in a made-up folder (a thread on a Unix socket); nothing here
//! reaches Limbo.
//!
//! One test function for the tools: they read SARINA_LIMBO_SOCKET, which the whole process shares. The last test is the
//! whole way: `sarina-rs chat` with a stand-in model that asks for limbo_validate, and a real SIGINT.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::Top;
use sarina::forge::{Files, Manifest, Store};
use sarina::goctx::Ctx;
use sarina::gojson;
use sarina::limbo::Client;
use sarina::tools::registry::{Context, Registry};

/// What the stand-in does with a status check.
#[derive(Clone, Copy, PartialEq)]
enum Guest {
    /// answers "running", every time
    Running,
    /// takes the request and never answers
    Silent,
}

/// A stand-in agent socket: POST /v1/runs starts "a guest" (an id), GET /v1/runs/ID is answered as `guest` says. It
/// keeps the request lines it got and counts the status checks. `give_up`: from then on a running guest is reported as
/// finished, so a wait that a cancel did not end comes back as a failed test and not as one that never ends.
struct StandIn {
    seen: Arc<Mutex<Vec<String>>>,
    polls: Arc<AtomicUsize>,
    give_up: Arc<AtomicBool>,
}

fn stand_in(sock: &std::path::Path, guest: Guest) -> StandIn {
    let ln = UnixListener::bind(sock).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let polls = Arc::new(AtomicUsize::new(0));
    let give_up = Arc::new(AtomicBool::new(false));
    let (s2, p2, g2) = (seen.clone(), polls.clone(), give_up.clone());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            let mut n = 0usize;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    n = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; n];
            let _ = r.read_exact(&mut body);
            s2.lock().unwrap().push(line.trim_end().to_owned());
            let answer = if line.starts_with("POST /v1/runs ") {
                r#"{"id":"r0123abcd","status":"running"}"#
            } else {
                p2.fetch_add(1, Ordering::SeqCst);
                if guest == Guest::Silent {
                    held.push(c); // open, and never answered
                    continue;
                }
                if g2.load(Ordering::SeqCst) {
                    r#"{"id":"r0123abcd","profile":"p","status":"finished","exit_code":0}"#
                } else {
                    r#"{"id":"r0123abcd","profile":"p","status":"running"}"#
                }
            };
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    StandIn { seen, polls, give_up }
}

fn no_env(_: &str) -> String {
    String::new()
}

/// `f` with a context that is cancelled once the stand-in got its first status check; how long `f` took after that.
fn cancelled_mid_run<T>(s: &StandIn, f: impl FnOnce(&Ctx) -> T) -> (T, Duration) {
    let ctx = Ctx::background();
    let (c2, polls, give_up) = (ctx.clone(), s.polls.clone(), s.give_up.clone());
    let at = Arc::new(Mutex::new(None));
    let at2 = at.clone();
    std::thread::spawn(move || {
        while polls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        *at2.lock().unwrap() = Some(Instant::now());
        c2.cancel();
        std::thread::sleep(Duration::from_secs(5));
        give_up.store(true, Ordering::SeqCst);
    });
    let out = f(&ctx);
    let took = at.lock().unwrap().expect("the run ended before it was interrupted").elapsed();
    (out, took)
}

const INTERRUPTED: &str = "interrupted (context canceled): stopped waiting for run r0123abcd. This client cannot stop a run: the guest goes on until Limbo ends it at the run's time limit (900s), and its result was not read";

#[test]
fn a_cancel_ends_the_wait_for_a_run() {
    for (guest, name) in [(Guest::Running, "running"), (Guest::Silent, "silent")] {
        let top = Top::new(&format!("limbo-interrupt-{name}"));
        let sock = top.0.join("agent.sock");
        let s = stand_in(&sock, guest);
        // Limbo's own pace: three seconds between checks, thirty for one answer; none of it is waited out
        let client = Client { path: sock.to_str().unwrap().into(), ..Client::default() };
        let (got, took) = cancelled_mid_run(&s, |ctx| client.validate(ctx, "p", "sleep 100000", 900, &no_env));
        assert_eq!(got.unwrap_err().0, INTERRUPTED, "{name}");
        assert!(took < Duration::from_secs(1), "{name}: the wait went on for {took:?} after the cancel");
        // and nothing more is asked of Limbo afterwards
        let asked = s.seen.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.seen.lock().unwrap().len(), asked, "{name}");
        assert_eq!(s.seen.lock().unwrap()[0], "POST /v1/runs HTTP/1.1");
    }
    // a context that has already ended: nothing is sent, no guest is started
    let top = Top::new("limbo-interrupt-before");
    let sock = top.0.join("agent.sock");
    let s = stand_in(&sock, Guest::Running);
    let ctx = Ctx::background();
    ctx.cancel();
    let client = Client { path: sock.to_str().unwrap().into(), ..Client::default() };
    let e = client.validate(&ctx, "p", "true", 900, &no_env).unwrap_err().0;
    assert_eq!(e, "interrupted (context canceled): nothing was sent to Limbo and no guest was started");
    std::thread::sleep(Duration::from_millis(100));
    assert!(s.seen.lock().unwrap().is_empty());
    // a live context is not in the way: the profiles are listed, a run that ends is read
    assert_eq!(client.list_profiles(&no_env).unwrap(), Vec::<String>::new());
}

#[test]
fn the_tools_hand_the_turns_context_on() {
    let top = Top::new("limbo-interrupt-tools");
    let sock = top.0.join("agent.sock");
    let s = stand_in(&sock, Guest::Running);
    std::env::set_var("SARINA_LIMBO_SOCKET", &sock);

    // limbo_validate
    let reg = Registry::new(sarina::limbo::tools());
    let args = gojson::unmarshal_any(br#"{"profile":"p","command":"sleep 100000","timeout_seconds":900}"#).0.into_object().unwrap();
    let (r, took) = cancelled_mid_run(&s, |ctx| {
        let mut tc = Context { ctx: ctx.clone(), ..Context::default() };
        tc.permissions.allow_shell_commands = true;
        reg.execute("limbo_validate", Some(args), &tc)
    });
    assert!(!r.ok && r.content.contains(INTERRUPTED), "{}", r.content);
    assert!(took < Duration::from_secs(1), "limbo_validate went on for {took:?} after the cancel");

    // forge_run: the same wait, and the run is in the forge's log as started and then as an error
    s.polls.store(0, Ordering::SeqCst);
    let store = Store::new(&top.s("agents"), &top.s("state"));
    let m = Manifest {
        name: "probe".into(),
        purpose: "A test agent.".into(),
        language: "sh".into(),
        command: "sh main.sh".into(),
        timeout_seconds: 900,
    };
    let files: Files = [("main.sh".to_string(), b"sleep 100000\n".to_vec())].into();
    store.create(&m, &files).unwrap();
    let reg = Registry::new(sarina::forge::tool::tools_with(store));
    let args = gojson::unmarshal_any(br#"{"name":"probe"}"#).0.into_object().unwrap();
    let (r, took) = cancelled_mid_run(&s, |ctx| {
        let mut tc = Context { ctx: ctx.clone(), ..Context::default() };
        tc.permissions.allow_shell_commands = true;
        tc.permissions.allow_file_write = true;
        reg.execute("forge_run", Some(args), &tc)
    });
    assert!(!r.ok && r.content.contains(INTERRUPTED), "{}", r.content);
    assert!(took < Duration::from_secs(1), "forge_run went on for {took:?} after the cancel");
    let log = std::fs::read_to_string(top.0.join("state/forge-audit.jsonl")).unwrap();
    let outcomes: Vec<&str> = log
        .lines()
        .filter(|l| l.contains(r#""action":"run""#))
        .map(|l| {
            if l.contains(r#""outcome":"started""#) {
                "started"
            } else if l.contains(r#""outcome":"error""#) {
                "error"
            } else {
                "other"
            }
        })
        .collect();
    assert_eq!(outcomes, ["started", "error"], "{log}");
    assert!(log.contains("interrupted (context canceled)"), "{log}");
}

/// A loopback stand-in for the model: the first completion asks for limbo_validate, every later one says "done".
fn model_that_validates() -> String {
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let mut first = true;
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            let mut n = 0usize;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    n = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; n.min(4 << 20)];
            let _ = r.read_exact(&mut body);
            if !line.contains("/chat/completions") {
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                continue;
            }
            let message = if std::mem::take(&mut first) {
                let args = serde_json::json!({"profile": "p", "command": "sleep 100000", "timeout_seconds": 900}).to_string();
                serde_json::json!({"role": "assistant", "content": null,
                    "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "limbo_validate", "arguments": args}}]})
            } else {
                serde_json::json!({"role": "assistant", "content": "done"})
            };
            let answer = serde_json::json!({"id": "c", "object": "chat.completion",
                "choices": [{"index": 0, "message": message, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
            .to_string();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    addr
}

#[test]
fn ctrl_c_in_a_chat_ends_a_validation_run() {
    let top = Top::new("limbo-interrupt-chat");
    let sock = top.0.join("agent.sock");
    let s = stand_in(&sock, Guest::Running);
    let model = format!("http://{}/v1", model_that_validates());
    let mut child = common::sarina(
        &top,
        &["chat", "--allow-shell", "--no-context-discovery", "validate the update"],
        &[("OPENAI_BASE_URL", &model), ("OPENAI_MODEL", "made-up-model"), ("SARINA_LIMBO_SOCKET", sock.to_str().unwrap())],
    )
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    // the guest "runs": Limbo was asked for its status at least once
    let waited = Instant::now();
    while s.polls.load(Ordering::SeqCst) == 0 {
        assert!(waited.elapsed() < Duration::from_secs(60), "limbo_validate never asked the stand-in: {:?}", s.seen.lock().unwrap());
        assert!(child.try_wait().unwrap().is_none(), "sarina-rs ended before the run was under way");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = child.id() as libc::pid_t;
    // SAFETY: a signal to the child this test started and has not waited for yet.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    let sent = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if sent.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("ten seconds after Ctrl-C the chat was still waiting for the guest");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let took = sent.elapsed();
    let mut err = String::new();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(took < Duration::from_secs(3), "the chat went on for {took:?} after Ctrl-C\n{err}");
    assert!(err.contains("[interrupted]"), "{err}");
    assert_eq!(status.code(), Some(sarina::cli::chat::EXIT_INTERRUPTED), "{err}");
    // the process is gone (no such pid any more), and nothing asks Limbo afterwards
    // SAFETY: signal 0 only asks whether the pid exists.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    let asked = s.seen.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.seen.lock().unwrap().len(), asked);
}
