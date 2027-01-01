//! The app host over its real socket, in a made-up runtime folder, home, workspace and session folder, with a stand-in
//! model server on a free loopback port: scripted runs, the cards, cancelling, following events again, hostile lines,
//! several clients, the idle end, and what a run leaves behind.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::host::{Config, Host, Limits};
use super::socket::{self, Ended};
use super::state::State;
use crate::gojson::Value;

/// The stand-in model: answers by what the request holds. The prompt picks a script; each tool result already in the
/// conversation moves it one step on.
fn model() -> (String, Arc<AtomicUsize>) {
    use std::io::Read;
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", ln.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    std::thread::spawn(move || {
        for mut c in ln.incoming().flatten() {
            let counted = counted.clone();
            std::thread::spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(10)));
                let Ok(clone) = c.try_clone() else { return };
                let mut r = BufReader::new(clone);
                let (mut first, mut len) = (String::new(), 0usize);
                let _ = r.read_line(&mut first);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; len.min(8 << 20)];
                let _ = r.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                let reply = if first.contains("/chat/completions") {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let b = answer(&body);
                    let kind = if b.starts_with("data: ") { "text/event-stream" } else { "application/json" };
                    format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len())
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_owned()
                };
                let _ = c.write_all(reply.as_bytes());
            });
        }
    });
    (url, calls)
}

fn write_call(path: &str, content: &str) -> String {
    let args = format!(r#"{{\"path\":\"{path}\",\"content\":\"{content}\"}}"#);
    format!(
        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{{"role":"assistant","content":"","tool_calls":[{{"id":"call_{content}","type":"function","function":{{"name":"write_file","arguments":"{args}"}}}}]}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}}}"#
    )
}

/// One answer that calls `write_file` once for each (path, content), each call with the id `call_<content>`.
fn write_calls(writes: &[(&str, &str)]) -> String {
    let calls: Vec<String> = writes
        .iter()
        .map(|(path, content)| {
            let args = format!(r#"{{\"path\":\"{path}\",\"content\":\"{content}\"}}"#);
            format!(r#"{{"id":"call_{content}","type":"function","function":{{"name":"write_file","arguments":"{args}"}}}}"#)
        })
        .collect();
    format!(
        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{{"role":"assistant","content":"","tool_calls":[{}]}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}}}"#,
        calls.join(",")
    )
}

/// A call of `name` with the JSON object `args`.
fn call(name: &str, args: &str) -> String {
    let args = args.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{{"role":"assistant","content":"","tool_calls":[{{"id":"call_{name}","type":"function","function":{{"name":"{name}","arguments":"{args}"}}}}]}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}}}"#
    )
}

/// An answer streamed in pieces (server-sent chunks), then the usage and the end.
fn streamed(pieces: &[&str]) -> String {
    let mut b = String::new();
    for (i, p) in pieces.iter().enumerate() {
        let role = if i == 0 { r#""role":"assistant","# } else { "" };
        b.push_str(&format!(
            "data: {{\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{{\"index\":0,\"delta\":{{{role}\"content\":\"{p}\"}},\"finish_reason\":null}}]}}\n\n"
        ));
    }
    b.push_str(
        "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    );
    b.push_str("data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":3,\"total_tokens\":12}}\n\n");
    b.push_str("data: [DONE]\n\n");
    b
}

fn text(t: &str) -> String {
    format!(
        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{{"role":"assistant","content":"{t}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}}}"#
    )
}

fn answer(body: &str) -> String {
    // a verifier helper (SCRIPT-HELPER's) runs one command, then reports
    if body.contains("You are a verification helper") {
        return match body.matches(r#""role":"tool""#).count() {
            0 => call("bash", r#"{"command":"true"}"#),
            _ => text("VERDICT: PASS"),
        };
    }
    // the newest user line decides the script (a continued conversation holds the earlier ones too), and the tool
    // results after it the step
    let (at, last) = [
        "SCRIPT-ONE",
        "SCRIPT-TASK",
        "SCRIPT-PLAIN",
        "SCRIPT-GRANT",
        "SCRIPT-PLAN",
        "SCRIPT-STREAM",
        "SCRIPT-OUT",
        "SCRIPT-PAIR",
        "SCRIPT-HELPER",
    ]
    .iter()
    .filter_map(|m| body.rfind(m).map(|i| (i, *m)))
    .max()
    .unwrap_or((0, ""));
    let results = body[at..].matches(r#""role":"tool""#).count();
    match (last, results) {
        ("SCRIPT-ONE", 0) => write_call("one.txt", "first"),
        ("SCRIPT-TASK", 0) => write_call("a.txt", "a"),
        ("SCRIPT-TASK", 1) => write_call("sub/b.txt", "b"),
        ("SCRIPT-TASK", 2) => write_call("../outside/c.txt", "c"),
        ("SCRIPT-GRANT", 0) => write_call("a.txt", "a"),
        ("SCRIPT-GRANT", 1) => write_call(".git/hooks/pre-commit", "hook"),
        ("SCRIPT-GRANT", 2) => write_call("run.sh", "prog"),
        ("SCRIPT-GRANT", 3) => write_call("sub/b.txt", "b"),
        // run in ~/Documents/Sarina: the home folder's own file twice, a file beside the workspace, one inside it
        ("SCRIPT-OUT", 0) => write_call("a.txt", "a"),
        ("SCRIPT-OUT", 1) => write_call("../../notes.txt", "n1"),
        ("SCRIPT-OUT", 2) => write_call("../../notes.txt", "n2"),
        ("SCRIPT-OUT", 3) => write_call("../other.txt", "o"),
        ("SCRIPT-OUT", 4) => write_call("b.txt", "b"),
        ("SCRIPT-PLAN", 0) => call("enter_plan_mode", "{}"),
        ("SCRIPT-PLAN", 1) => call("exit_plan_mode", r#"{"plan":"1. Read the notes. 2. Write the summary."}"#),
        ("SCRIPT-STREAM", 0) => streamed(&["Hel", "lo, ", "world."]),
        // the grant lets the first write of the pair through; the second, outside the workspace, is asked
        ("SCRIPT-PAIR", 0) => write_call("a.txt", "a"),
        ("SCRIPT-PAIR", 1) => write_calls(&[("sub/b.txt", "b"), ("../outside/c.txt", "c")]),
        ("SCRIPT-HELPER", 0) => call("agent", r#"{"profile":"verifier","prompt":"Check the build.","description":"check"}"#),
        _ => text("Done."),
    }
}

struct World {
    top: PathBuf,
    _lock: socket::DirLock,
    host: Arc<Host>,
    sock: PathBuf,
    stop: Option<std::sync::mpsc::Sender<()>>,
    serving: Option<std::thread::JoinHandle<Ended>>,
}

impl World {
    fn new(name: &str, tweak: impl FnOnce(&mut Config)) -> World {
        let top = std::env::temp_dir().join(format!("sarina-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["ws/sub", "outside", "home", "run"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        let (url, _) = model();
        let ws = top.join("ws").to_string_lossy().into_owned();
        let initial = State {
            model: "made-up-model".into(),
            base_url: url,
            api_key: "sk-made-up-key-for-the-test".into(),
            cwd: ws.clone(),
            session_dir: top.join("sessions").to_string_lossy().into_owned(),
            max_turns: 12,
            timeout_seconds: 30.0,
            ..Default::default()
        };
        let mut cfg = Config {
            initial,
            home: top.join("home").to_string_lossy().into_owned(),
            getenv: Arc::new(|_: &str| String::new()),
            discover: false,
            approval_timeout: Duration::from_secs(60),
            tier: Some(1),
            limits: Limits { idle_exit: None, ..Limits::default() },
            runtime_dir: top.join("run").to_string_lossy().into_owned(),
        };
        tweak(&mut cfg);
        let host = Arc::new(Host::new(cfg));
        let sock = top.join("run").join(socket::DIR).join(socket::SOCKET);
        let (listener, lock) = socket::bind(&sock).unwrap();
        std::fs::create_dir_all(top.join("sessions")).unwrap();
        if let Some(w) = super::watch::Watch::start(host.clone(), &host.settings().session_dir) {
            let _ = host.watch.set(w);
        }
        let (stop, stopped) = std::sync::mpsc::channel();
        let h = host.clone();
        let serving = std::thread::spawn(move || socket::serve(h, listener, stopped));
        World { top, _lock: lock, host, sock, stop: Some(stop), serving: Some(serving) }
    }

    fn client(&self) -> Client {
        let mut c = Client::raw(&self.sock);
        let hello = c.line();
        assert!(hello.contains(r#""hello":"sarina""#) && hello.contains(r#""protocol":"1.0""#), "{hello}");
        c.send(r#"{"hello":"test-client","protocol":"1.0"}"#);
        c
    }

    fn end(mut self) -> Ended {
        drop(self.stop.take());
        let e = self.serving.take().unwrap().join().unwrap();
        let _ = std::fs::remove_dir_all(&self.top);
        e
    }
}

struct Client {
    w: UnixStream,
    r: BufReader<UnixStream>,
    next: u64,
}

fn parse(line: &str) -> Value {
    crate::gojson::parse(line.as_bytes()).unwrap_or_else(|_| panic!("not JSON: {line}"))
}

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for k in path {
        match cur {
            Value::Object(m) => cur = &m.iter().rev().find(|(x, _)| x == k)?.1,
            _ => return None,
        }
    }
    Some(cur)
}

fn gs(v: &Value, path: &[&str]) -> String {
    match get(v, path) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Null) => "null".into(),
        other => format!("{other:?}"),
    }
}

impl Client {
    fn raw(sock: &Path) -> Client {
        let w = UnixStream::connect(sock).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let r = BufReader::new(w.try_clone().unwrap());
        Client { w, r, next: 0 }
    }

    fn send(&mut self, line: &str) {
        self.w.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn line(&mut self) -> String {
        let mut l = String::new();
        let n = self.r.read_line(&mut l).unwrap();
        assert!(n > 0, "the host closed the connection");
        l.trim_end().to_owned()
    }

    /// The line, or None when the host closed the connection.
    fn try_line(&mut self) -> Option<String> {
        let mut l = String::new();
        match self.r.read_line(&mut l) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(l.trim_end().to_owned()),
        }
    }

    /// A request sent; its answer (events that come before it are kept in `seen`).
    fn ask(&mut self, op: &str, more: &str, seen: &mut Vec<Value>) -> Value {
        self.next += 1;
        let id = self.next;
        let sep = if more.is_empty() { "" } else { "," };
        self.send(&format!(r#"{{"id":{id},"op":"{op}"{sep}{more}}}"#));
        loop {
            let v = parse(&self.line());
            if get(&v, &["id"]).is_some() {
                assert_eq!(gs(&v, &["id"]), id.to_string());
                return v;
            }
            seen.push(v);
        }
    }

    /// Events read until one named `name` (it included), with those already seen first.
    fn until(&mut self, name: &str, seen: &mut Vec<Value>) -> Vec<Value> {
        let mut out: Vec<Value> = std::mem::take(seen);
        if out.iter().any(|e| gs(e, &["event"]) == name) {
            let i = out.iter().position(|e| gs(e, &["event"]) == name).unwrap();
            *seen = out.split_off(i + 1);
            return out;
        }
        loop {
            let v = parse(&self.line());
            let done = gs(&v, &["event"]) == name;
            out.push(v);
            if done {
                return out;
            }
        }
    }
}

fn names(evs: &[Value]) -> Vec<String> {
    evs.iter().map(|e| gs(e, &["event"])).filter(|n| n != "sessions_changed").collect()
}

fn seqs_rise(evs: &[Value]) {
    let seqs: Vec<i64> = evs.iter().filter_map(|e| gs(e, &["seq"]).parse().ok()).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1 || w[1] > w[0]), "{seqs:?}");
}

/// A full run: events in order while the tool waits and runs, the card offers a task grant for a workspace write,
/// `allow_once` lets that one call through, the answer and the session follow; the API key never leaves.
#[test]
fn a_run_with_a_card_allowed_once() {
    let w = World::new("allowed", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    let ev = c.ask("events", "", &mut seen);
    assert_eq!(gs(&ev, &["ok"]), "true", "{ev:?}");
    let st = c.ask("start", r#""prompt":"SCRIPT-ONE please""#, &mut seen);
    assert_eq!(gs(&st, &["ok"]), "true", "{st:?}");
    assert_eq!(gs(&st, &["result", "resumed"]), "false");
    let evs = c.until("approval_request", &mut seen);
    let card = evs.last().unwrap();
    assert_eq!(gs(card, &["approval", "tool_name"]), "write_file");
    assert_eq!(gs(card, &["approval", "effect"]), "write");
    let choices = format!("{:?}", get(card, &["approval", "choices"]));
    assert!(choices.contains("allow_task") && choices.contains("allow_once") && choices.contains("deny"), "{choices}");
    let id = gs(card, &["approval", "approval_id"]);
    // a second start while the run waits is refused
    let busy = c.ask("start", r#""prompt":"again""#, &mut seen);
    assert_eq!(gs(&busy, &["error", "code"]), "busy");
    // a decision the card does not offer is refused
    let bad = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_session""#), &mut seen);
    assert_eq!(gs(&bad, &["error", "code"]), "bad_request");
    let ok = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen);
    assert_eq!(gs(&ok, &["ok"]), "true", "{ok:?}");
    let rest = c.until("done", &mut seen);
    let all: Vec<Value> = evs.into_iter().chain(rest).collect();
    seqs_rise(&all);
    let n = names(&all);
    if let Some(e) = all.iter().find(|e| gs(e, &["event"]) == "error") {
        panic!("{e:?}");
    }
    let pos = |x: &str| n.iter().position(|y| y == x).unwrap_or_else(|| panic!("no {x} in {n:?}"));
    assert!(pos("run_start") < pos("turn_start"));
    assert!(pos("turn_start") < pos("tool_call"));
    assert!(pos("tool_call") < pos("approval_request"));
    assert!(pos("approval_request") < pos("approval_resolved"));
    assert!(pos("approval_resolved") < pos("tool_result"));
    assert!(pos("tool_result") < pos("usage") && pos("usage") < pos("done"), "{n:?}");
    let resolved = &all[all.iter().position(|e| gs(e, &["event"]) == "approval_resolved").unwrap()];
    assert_eq!((gs(resolved, &["decision"]), gs(resolved, &["answered"])), ("allow_once".into(), "true".into()));
    let result = &all[all.iter().position(|e| gs(e, &["event"]) == "tool_result").unwrap()];
    assert_eq!(gs(result, &["ok"]), "true", "{result:?}");
    let done = all.last().unwrap();
    assert_eq!(gs(done, &["ok"]), "true", "{done:?}");
    assert_eq!(gs(done, &["result", "final_output"]), "Done.");
    let sid = gs(done, &["session_id"]);
    assert_eq!(sid.len(), 32, "{done:?}");
    assert_eq!(std::fs::read_to_string(w.top.join("ws/one.txt")).unwrap(), "first");
    let lines = format!("{all:?}");
    assert!(!lines.contains("sk-made-up-key-for-the-test"));
    // the conversation is the current one; its transcript and the list say so
    let state = c.ask("state", "", &mut seen);
    assert_eq!(gs(&state, &["result", "session_id"]), sid);
    assert_eq!(gs(&state, &["result", "access_tier"]), "1");
    assert_eq!(gs(&state, &["result", "permissions", "shell"]), "false");
    let list = c.ask("sessions", "", &mut seen);
    let listed = format!("{list:?}");
    assert!(listed.contains(&sid) && listed.contains("SCRIPT-ONE please"), "{listed}");
    let rows = match get(&list, &["result", "sessions"]) {
        Some(Value::Array(rows)) => rows.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(rows.iter().filter(|r| gs(r, &["current"]) == "true").count(), 1);
    let one = c.ask("session", &format!(r#""session_id":"{sid}""#), &mut seen);
    assert_eq!(gs(&one, &["result", "origin"]), "app");
    assert!(format!("{one:?}").contains("Done."));
    let gone = c.ask("session", r#""session_id":"../x""#, &mut seen);
    assert_eq!(gs(&gone, &["error", "code"]), "not_found");
    // the next prompt continues the same conversation; `new` begins another
    let again = c.ask("start", r#""prompt":"SCRIPT-PLAIN and then?""#, &mut seen);
    assert_eq!((gs(&again, &["result", "resumed"]), gs(&again, &["result", "session_id"])), ("true".into(), sid.clone()));
    let d2 = c.until("done", &mut seen);
    assert_eq!(gs(d2.last().unwrap(), &["session_id"]), sid);
    let fresh = c.ask("start", r#""prompt":"SCRIPT-PLAIN new","new":true"#, &mut seen);
    assert_eq!(gs(&fresh, &["result", "resumed"]), "false");
    let d3 = c.until("done", &mut seen);
    assert_ne!(gs(d3.last().unwrap(), &["session_id"]), sid);
    // the folder watch said the list changed
    if !d2.iter().chain(d3.iter()).chain(seen.iter()).any(|e| gs(e, &["event"]) == "sessions_changed") {
        c.until("sessions_changed", &mut seen);
    }
    w.end();
}

/// Denied: the call does not run and the model reads why. Unanswered: a deny at the timeout.
#[test]
fn a_card_denied_and_a_card_left_unanswered() {
    let w = World::new("denied", |c| c.approval_timeout = Duration::from_secs(1));
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny","reason":"not now""#), &mut seen);
    let evs = c.until("done", &mut seen);
    let result = evs.iter().find(|e| gs(e, &["event"]) == "tool_result").unwrap();
    assert_eq!(gs(result, &["ok"]), "false");
    assert!(gs(result, &["content"]).contains("not now"), "{result:?}");
    assert!(!w.top.join("ws/one.txt").exists());
    // answering it again: it was answered
    let late = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen);
    assert_eq!(gs(&late, &["error", "code"]), "conflict");
    // nobody answers: a deny when the timeout passes
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let evs = c.until("done", &mut seen);
    let resolved = evs.iter().find(|e| gs(e, &["event"]) == "approval_resolved").unwrap();
    assert_eq!((gs(resolved, &["decision"]), gs(resolved, &["answered"])), ("deny".into(), "false".into()));
    assert!(!w.top.join("ws/one.txt").exists());
    w.end();
}

/// `allow_task` covers the run's later file writes inside the workspace, never one outside it (asked again, without
/// the task choice), and ends with the run.
#[test]
fn the_task_grant_covers_workspace_writes_for_the_run_only() {
    let w = World::new("task", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-TASK""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_task""#), &mut seen);
    let card2 = c.until("approval_request", &mut seen).pop().unwrap();
    assert!(gs(&card2, &["approval", "summary"]).contains("outside"), "{card2:?}");
    let choices = format!("{:?}", get(&card2, &["approval", "choices"]));
    assert!(!choices.contains("allow_task"), "{choices}");
    let id2 = gs(&card2, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id2}","decision":"deny""#), &mut seen);
    let evs = c.until("done", &mut seen);
    assert_eq!(evs.iter().filter(|e| gs(e, &["event"]) == "approval_request").count(), 0, "b.txt was asked about");
    assert_eq!(std::fs::read_to_string(w.top.join("ws/a.txt")).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(w.top.join("ws/sub/b.txt")).unwrap(), "b");
    assert!(!w.top.join("outside/c.txt").exists());
    // a new run asks again
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let card3 = c.until("approval_request", &mut seen).pop().unwrap();
    assert_eq!(gs(&card3, &["approval", "tool_name"]), "write_file");
    c.ask("cancel", "", &mut seen);
    c.until("done", &mut seen);
    w.end();
}

/// A grant given on a.txt does not pass a later write to a git hook or over a program: each is asked again, without
/// the task choice; a plain file after them still passes.
#[test]
fn the_task_grant_does_not_cover_hooks_or_programs() {
    let w = World::new("grant", |_| {});
    std::fs::create_dir_all(w.top.join("ws/.git/hooks")).unwrap();
    std::fs::write(w.top.join("ws/run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(w.top.join("ws/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-GRANT""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_task""#), &mut seen);
    for want in ["pre-commit", "run.sh"] {
        let card = c.until("approval_request", &mut seen).pop().unwrap();
        assert!(gs(&card, &["approval", "summary"]).contains(want), "{card:?}");
        let choices = format!("{:?}", get(&card, &["approval", "choices"]));
        assert!(!choices.contains("allow_task"), "{choices}");
        let id = gs(&card, &["approval", "approval_id"]);
        c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut seen);
    }
    let evs = c.until("done", &mut seen);
    assert_eq!(evs.iter().filter(|e| gs(e, &["event"]) == "approval_request").count(), 0, "b.txt was asked about");
    assert!(!w.top.join("ws/.git/hooks/pre-commit").exists());
    assert_eq!(std::fs::read_to_string(w.top.join("ws/run.sh")).unwrap(), "#!/bin/sh\n");
    assert_eq!(std::fs::read_to_string(w.top.join("ws/sub/b.txt")).unwrap(), "b");
    w.end();
}

/// In the default workspace (`~/Documents/Sarina`, made by `workspace::prepare`), a grant for the rest of the task on
/// a.txt covers no write outside it: the home folder's file is asked each of the two times, a file beside the workspace
/// too, none with the task choice; b.txt inside it passes.
#[test]
fn a_task_grant_in_the_default_workspace_does_not_cover_a_write_outside_it() {
    let w = World::new("out", |cfg| {
        cfg.initial.cwd = super::workspace::prepare(&cfg.home).unwrap();
    });
    let ws = w.top.join("home/Documents/Sarina");
    assert_eq!(w.host.settings().cwd, ws.to_string_lossy());
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-OUT""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_task""#), &mut seen);
    for (want, decision) in [("notes.txt", "deny"), ("notes.txt", "allow_once"), ("other.txt", "deny")] {
        let card = c.until("approval_request", &mut seen).pop().unwrap();
        assert!(gs(&card, &["approval", "summary"]).contains(want), "{card:?}");
        let choices = format!("{:?}", get(&card, &["approval", "choices"]));
        assert!(!choices.contains("allow_task"), "{choices}");
        let id = gs(&card, &["approval", "approval_id"]);
        c.ask("approve", &format!(r#""approval_id":"{id}","decision":"{decision}""#), &mut seen);
    }
    let evs = c.until("done", &mut seen);
    assert_eq!(evs.iter().filter(|e| gs(e, &["event"]) == "approval_request").count(), 0, "b.txt was asked about");
    assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(ws.join("b.txt")).unwrap(), "b");
    // the one allowed once is still refused by the write tool: it is outside the workspace
    assert!(!w.top.join("home/notes.txt").exists());
    assert!(!w.top.join("home/Documents/other.txt").exists());
    w.end();
}

/// A plan card: the plan, the plan choices and no tool ones; sending it back needs a reason; approving it lets the run
/// go on to its end.
#[test]
fn a_plan_card() {
    let w = World::new("plan", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-PLAN""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    assert_eq!(gs(&card, &["approval", "kind"]), "plan");
    assert!(gs(&card, &["approval", "plan"]).contains("Write the summary"), "{card:?}");
    let choices = format!("{:?}", get(&card, &["approval", "choices"]));
    assert!(choices.contains("approve") && choices.contains("revise") && choices.contains("reject"), "{choices}");
    assert!(!choices.contains("allow_"), "{choices}");
    // a plan card is no tool call's: it names none
    assert!(get(&card, &["approval", "tool_call_id"]).is_none(), "{card:?}");
    let id = gs(&card, &["approval", "approval_id"]);
    let a = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"revise""#), &mut seen);
    assert_eq!(gs(&a, &["error", "code"]), "bad_request");
    let a = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen);
    assert_eq!(gs(&a, &["error", "code"]), "bad_request");
    let a = c.ask("approve", &format!(r#""approval_id":"{id}","decision":"approve""#), &mut seen);
    assert_eq!(gs(&a, &["ok"]), "true", "{a:?}");
    let done = c.until("done", &mut seen).pop().unwrap();
    assert_eq!(gs(&done, &["ok"]), "true", "{done:?}");
    w.end();
}

/// The `tool_call_id` of each `tool_call` event of `evs` whose `arguments` have `path`.
fn call_id_for(evs: &[Value], path: &str) -> String {
    let e = evs.iter().find(|e| gs(e, &["event"]) == "tool_call" && gs(e, &["arguments", "path"]) == path);
    gs(e.unwrap_or_else(|| panic!("no tool_call for {path}")), &["tool_call_id"])
}

/// A card names the call it is for: two writes of one answer, the first let through by the task grant and the second
/// asked, and the card (and `state`'s pending card) carries the second call's id from its `tool_call` event, not the
/// first's, though both are calls of the same tool.
#[test]
fn a_card_names_its_tool_call() {
    let w = World::new("callid", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-PAIR""#, &mut seen);
    let mut evs = c.until("approval_request", &mut seen);
    let card = evs.last().unwrap().clone();
    assert_eq!(gs(&card, &["approval", "tool_call_id"]), call_id_for(&evs, "a.txt"), "{card:?}");
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_task""#), &mut seen);
    evs.extend(c.until("approval_request", &mut seen));
    let card = evs.last().unwrap().clone();
    let (first, second) = (call_id_for(&evs, "sub/b.txt"), call_id_for(&evs, "../outside/c.txt"));
    assert!(!first.is_empty() && first != second, "{first} {second}");
    assert_eq!(gs(&card, &["approval", "tool_name"]), "write_file");
    assert_eq!(gs(&card, &["approval", "tool_call_id"]), second, "{card:?}");
    let state = c.ask("state", "", &mut seen);
    let Some(Value::Array(pending)) = get(&state, &["result", "pending_approvals"]) else { panic!("{state:?}") };
    assert_eq!(pending.len(), 1, "{state:?}");
    assert_eq!(gs(&pending[0], &["approval_id"]), gs(&card, &["approval", "approval_id"]));
    assert_eq!(gs(&pending[0], &["tool_call_id"]), second, "{state:?}");
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut seen);
    let done = c.until("done", &mut seen).pop().unwrap();
    assert_eq!(gs(&done, &["ok"]), "true", "{done:?}");
    w.end();
}

/// A helper's call has no `tool_call` event of its own: the card one raises names the call that started the helper.
#[test]
fn a_helpers_card_names_the_call_that_started_it() {
    // shell commands are allowed from tier 3 on, and only then may the verifier helper run one (asked, and refused here)
    let w = World::new("helpercard", |cfg| cfg.tier = Some(3));
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-HELPER""#, &mut seen);
    let evs = c.until("approval_request", &mut seen);
    let card = evs.last().unwrap();
    let calls: Vec<&Value> = evs.iter().filter(|e| gs(e, &["event"]) == "tool_call").collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(gs(calls[0], &["name"]), "agent");
    assert_eq!(gs(card, &["approval", "tool_name"]), "bash");
    assert_eq!(gs(card, &["approval", "tool_call_id"]), gs(calls[0], &["tool_call_id"]), "{card:?}");
    let id = gs(card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut seen);
    let done = c.until("done", &mut seen).pop().unwrap();
    assert_eq!(gs(&done, &["ok"]), "true", "{done:?}");
    w.end();
}

/// A streamed answer comes as `text_delta` events, in order, before the whole `assistant_message`.
#[test]
fn a_streamed_answer() {
    let w = World::new("stream", |c| c.initial.stream = true);
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-STREAM""#, &mut seen);
    let evs = c.until("done", &mut seen);
    let deltas: Vec<String> = evs.iter().filter(|e| gs(e, &["event"]) == "text_delta").map(|e| gs(e, &["delta"])).collect();
    assert_eq!(deltas.concat(), "Hello, world.", "{:?}", names(&evs));
    assert!(deltas.len() >= 2, "{deltas:?}");
    let first_delta = evs.iter().position(|e| gs(e, &["event"]) == "text_delta").unwrap();
    let message = evs.iter().position(|e| gs(e, &["event"]) == "assistant_message").unwrap();
    assert!(first_delta < message, "{:?}", names(&evs));
    w.end();
}

/// Cancel while a card waits: the card is a deny, the run ends with `done` saying it was cancelled; cancelling when
/// nothing runs says so.
#[test]
fn cancel() {
    let w = World::new("cancel", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    let none = c.ask("cancel", "", &mut seen);
    assert_eq!(gs(&none, &["result", "cancelled"]), "false");
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    c.until("approval_request", &mut seen);
    let r = c.ask("cancel", "", &mut seen);
    assert_eq!(gs(&r, &["result", "cancelled"]), "true");
    let evs = c.until("done", &mut seen);
    let resolved = evs.iter().find(|e| gs(e, &["event"]) == "approval_resolved").unwrap();
    assert_eq!(gs(resolved, &["answered"]), "false");
    assert_eq!(gs(evs.last().unwrap(), &["cancelled"]), "true");
    assert!(!w.top.join("ws/one.txt").exists());
    let st = c.ask("state", "", &mut seen);
    assert_eq!(gs(&st, &["result", "run", "state"]), "finished");
    w.end();
}

/// A client that comes back asks for what came after the last event it saw and gets exactly that, in order; one whose
/// last event already left the ring is told so (`missed`, then `resync`) and gets what the ring still holds.
#[test]
fn following_again_from_a_seq() {
    let w = World::new("resub", |c| c.limits.ring = 16);
    for i in 0..10 {
        w.host.emit("", "made_up", vec![("n", i.to_string())]);
    }
    let mut c = w.client();
    let mut seen = Vec::new();
    let a = c.ask("events", r#""after":4"#, &mut seen);
    assert_eq!((gs(&a, &["result", "first_seq"]), gs(&a, &["result", "missed"])), ("1".into(), "false".into()));
    let got: Vec<String> = (0..6).map(|_| gs(&parse(&c.line()), &["seq"])).collect();
    assert_eq!(got, ["5", "6", "7", "8", "9", "10"]);
    // the first client, following live, gets each event as it comes, in order (read one by one: twenty at once into a
    // ring of sixteen could leave a slow writer behind, which is the resync case, not this one)
    for i in 10..30 {
        w.host.emit("", "made_up", vec![("n", i.to_string())]);
        assert_eq!(gs(&parse(&c.line()), &["seq"]), (i + 1).to_string());
    }
    let mut d = w.client();
    let b = d.ask("events", r#""after":3"#, &mut seen);
    assert_eq!(
        (gs(&b, &["result", "first_seq"]), gs(&b, &["result", "last_seq"]), gs(&b, &["result", "missed"])),
        ("15".into(), "30".into(), "true".into())
    );
    let resync = parse(&d.line());
    assert_eq!(gs(&resync, &["event"]), "resync");
    assert_eq!(gs(&parse(&d.line()), &["seq"]), "15");
    w.end();
}

/// Hostile and broken lines: not JSON, no id, an unknown op are answered and the connection goes on; a line longer than
/// the bound, a line that never ends, a missing hello and a hello of another major version end the connection.
#[test]
fn hostile_lines() {
    let w = World::new("hostile", |c| {
        c.limits.max_line = 1024;
        c.limits.line_time = Duration::from_secs(1);
        c.limits.handshake = Duration::from_secs(1);
    });
    let mut c = w.client();
    c.send("not json");
    assert_eq!(gs(&parse(&c.line()), &["error", "code"]), "bad_request");
    c.send(r#"{"op":"state"}"#);
    assert!(c.line().contains(r#""id":null"#));
    c.send(r#"{"id":-1,"op":"state"}"#);
    assert!(c.line().contains(r#""id":null"#));
    c.send(r#"{"id":7,"op":"format_disk"}"#);
    assert_eq!(gs(&parse(&c.line()), &["error", "code"]), "unknown_op");
    c.send(r#"{"id":8,"op":"start","prompt":5}"#);
    assert_eq!(gs(&parse(&c.line()), &["error", "code"]), "bad_request");
    let mut seen = Vec::new();
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["ok"]), "true");
    // too long
    c.send(&"x".repeat(5000));
    assert!(c.line().contains("closing"));
    assert!(c.try_line().is_none());
    // never ends
    let mut s = w.client();
    s.w.write_all(b"{\"id\":1,").unwrap();
    let t = Instant::now();
    assert!(s.line().contains("took too long"));
    assert!(t.elapsed() < Duration::from_secs(10));
    // no hello
    let mut n = Client::raw(&w.sock);
    n.line();
    assert!(n.line().contains("no hello"));
    // another major version
    let mut v = Client::raw(&w.sock);
    v.line();
    v.send(r#"{"hello":"future","protocol":"2.0"}"#);
    assert!(v.line().contains("not spoken here"));
    assert!(v.try_line().is_none());
    w.end();
}

/// Two clients follow the same run and either may answer; a third past the bound is refused; a client that never
/// reads is let go without the host holding its events, and the others go on.
#[test]
fn several_clients() {
    let w = World::new("clients", |c| {
        c.limits.max_clients = 3;
        c.limits.write_timeout = Duration::from_secs(1);
    });
    let mut a = w.client();
    let mut b = w.client();
    let mut seen_a = Vec::new();
    let mut seen_b = Vec::new();
    a.ask("events", "", &mut seen_a);
    b.ask("events", "", &mut seen_b);
    let mut stuck = w.client();
    stuck.send(r#"{"id":1,"op":"events"}"#);
    let mut refused = Client::raw(&w.sock);
    assert!(refused.line().contains("too many clients"));
    a.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen_a);
    let card = b.until("approval_request", &mut seen_b).pop().unwrap();
    let id = gs(&card, &["approval", "approval_id"]);
    b.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen_b);
    let ea = a.until("done", &mut seen_a);
    let eb = b.until("done", &mut seen_b);
    let seqs = |e: &[Value]| e.iter().filter(|x| gs(x, &["event"]) != "sessions_changed").map(|x| gs(x, &["seq"])).collect::<Vec<_>>();
    let (sa, sb) = (seqs(&ea), seqs(&eb));
    assert!(!sb.is_empty() && sa.ends_with(&sb), "{sa:?} {sb:?}");
    // flood the ring: the stuck client's socket fills, it is let go; the host keeps no queue of events for it. The
    // two others read all along and stay.
    let readers: Vec<_> = [a, b].into_iter().map(|mut c| std::thread::spawn(move || while c.try_line().is_some() {})).collect();
    let big = "y".repeat(8000);
    for _ in 0..400 {
        w.host.emit("", "made_up", vec![("text", crate::app::host::json_str(&big))]);
    }
    let until = Instant::now() + Duration::from_secs(20);
    while w.host.lock().clients.len() > 2 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(w.host.lock().clients.len(), 2, "the client that does not read was kept");
    assert!(w.host.lock().clients.values().all(|s| s.outbox.len() <= 32));
    drop(stuck);
    w.end();
    for r in readers {
        r.join().unwrap();
    }
}

/// The host ends by itself when no client is connected and nothing runs, not while a client is connected.
#[test]
fn idle_end() {
    let w = World::new("idle", |c| c.limits.idle_exit = Some(Duration::from_secs(1)));
    let c = w.client();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!w.serving.as_ref().unwrap().is_finished(), "ended with a client connected");
    drop(c);
    let until = Instant::now() + Duration::from_secs(10);
    while !w.serving.as_ref().unwrap().is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(w.end(), Ended::Idle);
}

/// What a run started in the background is stopped when the host ends, and nothing more can be started.
#[test]
fn nothing_a_run_started_outlives_the_host() {
    let w = World::new("procs", |_| {});
    let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
    let tc = crate::tools::registry::Context {
        root: w.top.join("ws").to_string_lossy().into_owned(),
        environ: Some(Arc::new(move || vec![path.clone()])),
        ..Default::default()
    };
    let p = w.host.procs.start("exec sleep 300", &tc).unwrap();
    assert_eq!(p.snapshot().0, "running");
    let host = w.host.clone();
    assert_eq!(w.end(), Ended::Stopped);
    assert_eq!(p.snapshot().0, "killed");
    assert!(host.procs.start("exec sleep 300", &tc).is_err());
}

/// The hello's `ops` is what the host answers: each op it lists is answered (with harmless fields, so nothing runs),
/// deleting a conversation among them, and the ones it leaves out, add-ons, are `unknown_op` like any made-up name.
#[test]
fn the_hello_lists_what_the_host_answers() {
    let w = World::new("ops", |_| {});
    let mut c = Client::raw(&w.sock);
    let hello = parse(&c.line());
    let Some(Value::Array(listed)) = get(&hello, &["ops"]) else { panic!("the hello has no ops: {hello:?}") };
    let listed: Vec<String> = listed
        .iter()
        .map(|o| match o {
            Value::String(s) => s.clone(),
            other => panic!("an op that is not a name: {other:?}"),
        })
        .collect();
    assert_eq!(listed, super::wire::OPS);
    assert!(listed.iter().any(|l| l == "session_delete"), "{listed:?}");
    c.send(r#"{"hello":"test-client","protocol":"1.0"}"#);
    let mut seen = Vec::new();
    for op in &listed {
        // start, session, session_delete and approve without their fields are refused before anything happens
        let more = match op.as_str() {
            "memory_review" => r#""entry_id":"no-such-entry","decision":"approve""#,
            _ => "",
        };
        let a = c.ask(op, more, &mut seen);
        assert_ne!(gs(&a, &["error", "code"]), "unknown_op", "{op}: {a:?}");
        assert_ne!(gs(&a, &["error", "code"]), "unavailable", "{op}: {a:?}");
    }
    for op in ["addons", "delete", "delete_session", "made_up"] {
        assert!(!listed.iter().any(|l| l == op));
        let a = c.ask(op, "", &mut seen);
        assert_eq!(gs(&a, &["error", "code"]), "unknown_op", "{op}: {a:?}");
    }
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["result", "run"]), "null");
    drop(c);
    w.end();
}

/// A new conversation run to its end; its session id.
fn new_conversation(c: &mut Client, seen: &mut Vec<Value>, prompt: &str) -> String {
    let st = c.ask("start", &format!(r#""prompt":"{prompt}","new":true"#), seen);
    assert_eq!(gs(&st, &["ok"]), "true", "{st:?}");
    let sid = gs(c.until("done", seen).last().unwrap(), &["session_id"]);
    assert_eq!(sid.len(), 32, "{sid}");
    sid
}

/// `session_delete` (SAR-169): the conversation's file and its notes are gone, every other conversation and its notes
/// are untouched, the list no longer has it, and deleting it again is `not_found`.
#[test]
fn session_delete_removes_the_conversation_and_its_notes_only() {
    let w = World::new("delete", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let one = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN one");
    let two = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN two");
    let three = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN three");
    let dir = w.top.join("sessions");
    for id in [&one, &two] {
        std::fs::write(dir.join(format!("{id}.notes.md")), format!("## Notes\nof {id}\n")).unwrap();
    }
    let keep: Vec<(PathBuf, Vec<u8>)> = [format!("{two}.json"), format!("{two}.notes.md"), format!("{three}.json")]
        .iter()
        .map(|n| (dir.join(n), std::fs::read(dir.join(n)).unwrap()))
        .collect();
    let a = c.ask("session_delete", &format!(r#""session_id":"{one}""#), &mut seen);
    assert_eq!(gs(&a, &["ok"]), "true", "{a:?}");
    assert_eq!(
        (gs(&a, &["result", "deleted"]), gs(&a, &["result", "notes_deleted"]), gs(&a, &["result", "was_current"])),
        (one.clone(), "true".into(), "false".into())
    );
    assert!(!dir.join(format!("{one}.json")).exists(), "the conversation is still there");
    assert!(!dir.join(format!("{one}.notes.md")).exists(), "its notes are still there");
    for (p, b) in &keep {
        assert_eq!(&std::fs::read(p).unwrap(), b, "{} changed", p.display());
    }
    let listed = format!("{:?}", c.ask("sessions", "", &mut seen));
    assert!(!listed.contains(&one) && listed.contains(&two) && listed.contains(&three), "{listed}");
    // the current conversation is still the current one
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["result", "session_id"]), three);
    let again = c.ask("session_delete", &format!(r#""session_id":"{one}""#), &mut seen);
    assert_eq!(gs(&again, &["error", "code"]), "not_found", "{again:?}");
    // one without notes: deleted, and says it had none
    let b = c.ask("session_delete", &format!(r#""session_id":"{three}""#), &mut seen);
    assert_eq!((gs(&b, &["result", "notes_deleted"]), gs(&b, &["result", "was_current"])), ("false".into(), "true".into()));
    assert!(!dir.join(format!("{three}.json")).exists());
    w.end();
}

/// The conversation a run is using is not deleted, nor any while a new conversation runs (its id is not known yet);
/// another one is. Both files of the running one stay; once the run has ended it can be deleted.
#[test]
fn session_delete_refuses_the_running_conversation() {
    let w = World::new("delete-busy", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let busy = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN busy");
    let other = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN other");
    let dir = w.top.join("sessions");
    let (file, notes) = (dir.join(format!("{busy}.json")), dir.join(format!("{busy}.notes.md")));
    std::fs::write(&notes, "## Notes\nkeep\n").unwrap();
    // the run continues `busy` and waits on its card
    c.ask("start", &format!(r#""prompt":"SCRIPT-ONE","session_id":"{busy}""#), &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    assert_eq!(gs(&card, &["approval", "session_id"]), busy);
    let before = std::fs::read(&file).unwrap();
    let r = c.ask("session_delete", &format!(r#""session_id":"{busy}""#), &mut seen);
    assert_eq!(gs(&r, &["error", "code"]), "busy", "{r:?}");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "## Notes\nkeep\n");
    let o = c.ask("session_delete", &format!(r#""session_id":"{other}""#), &mut seen);
    assert_eq!(gs(&o, &["ok"]), "true", "another conversation is refused: {o:?}");
    c.ask("cancel", "", &mut seen);
    c.until("done", &mut seen);
    // a new conversation running: its id is not known, so nothing is deleted until it ends
    c.ask("start", r#""prompt":"SCRIPT-ONE","new":true"#, &mut seen);
    c.until("approval_request", &mut seen);
    let r = c.ask("session_delete", &format!(r#""session_id":"{busy}""#), &mut seen);
    assert_eq!(gs(&r, &["error", "code"]), "busy", "{r:?}");
    assert!(file.exists() && notes.exists());
    c.ask("cancel", "", &mut seen);
    c.until("done", &mut seen);
    let r = c.ask("session_delete", &format!(r#""session_id":"{busy}""#), &mut seen);
    assert_eq!(gs(&r, &["ok"]), "true", "{r:?}");
    assert!(!file.exists() && !notes.exists());
    w.end();
}

/// A conversation another program is in, by its marker (the voice program's, a terminal's), is not deleted, nor any while
/// such a program does not say which one it is in; another conversation is, and an old marker or a link counts for
/// nothing (SAR-236).
#[test]
fn session_delete_refuses_a_conversation_another_program_is_in() {
    let w = World::new("delete-elsewhere", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let spoken = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN spoken");
    let other = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN other");
    let file = w.top.join("sessions").join(format!("{spoken}.json"));
    let before = std::fs::read(&file).unwrap();
    let dir = w.top.join("run").join(crate::convmark::DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("conv-voice.session");
    std::fs::write(&marker, &spoken).unwrap();
    let mut code = |id: &str| {
        let r = c.ask("session_delete", &format!(r#""session_id":"{id}""#), &mut seen);
        match gs(&r, &["ok"]).as_str() {
            "true" => "deleted".to_owned(),
            _ => gs(&r, &["error", "code"]),
        }
    };
    assert_eq!(code(&spoken), "busy");
    // a first turn that has named no conversation yet
    std::fs::write(&marker, "").unwrap();
    assert_eq!((code(&spoken), code(&other)), ("busy".into(), "busy".into()));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    std::fs::write(&marker, &spoken).unwrap();
    assert_eq!(code(&other), "deleted", "another conversation is refused");
    // a link is no marker, whatever it points at
    let kept = w.top.join("kept");
    std::fs::rename(&marker, &kept).unwrap();
    std::os::unix::fs::symlink(&kept, &marker).unwrap();
    assert_eq!(code(&spoken), "deleted");
    assert!(!file.exists());
    w.end();
}

/// A link under a conversation's name is no conversation (SAR-237): not listed, not read, not resumed and not deleted;
/// the file it points at stays as it is.
#[test]
fn a_linked_conversation_is_not_read() {
    let w = World::new("linked", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let id = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN linked");
    let file = w.top.join("sessions").join(format!("{id}.json"));
    let moved = w.top.join("moved.json");
    std::fs::rename(&file, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &file).unwrap();
    let before = std::fs::read(&moved).unwrap();
    let listed = format!("{:?}", c.ask("sessions", "", &mut seen));
    assert!(!listed.contains(&id), "{listed}");
    let start = r#","prompt":"SCRIPT-PLAIN again""#;
    for (op, more, code) in [("session", "", "not_found"), ("start", start, "not_found"), ("session_delete", "", "conflict")] {
        let r = c.ask(op, &format!(r#""session_id":"{id}"{more}"#), &mut seen);
        assert_eq!(gs(&r, &["error", "code"]), code, "{op}: {r:?}");
    }
    assert_eq!(std::fs::read(&moved).unwrap(), before);
    assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
    w.end();
}

/// An id that is a path, holds a NUL, is empty or a dot name, and an id no conversation has: `not_found`, and the files
/// such a path would reach are untouched. A missing or non-string id is `bad_request`.
#[test]
fn session_delete_refuses_an_id_that_is_not_a_session_id() {
    let w = World::new("delete-ids", |_| {});
    let dir = w.top.join("sessions");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    for p in [w.top.join("x.json"), dir.join("a/b.json"), dir.join("..json"), dir.join(".json")] {
        std::fs::write(&p, "{}").unwrap();
    }
    let mut c = w.client();
    let mut seen = Vec::new();
    for id in ["../x", "/abs", "a/b", "a\\u0000b", "", ".", "..", "x.notes", "0123456789abcdef0123456789abcdef"] {
        let r = c.ask("session_delete", &format!(r#""session_id":"{id}""#), &mut seen);
        assert_eq!(gs(&r, &["error", "code"]), "not_found", "{id}: {r:?}");
    }
    for p in [w.top.join("x.json"), dir.join("a/b.json"), dir.join("..json"), dir.join(".json")] {
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{}", "{}", p.display());
    }
    for more in ["", r#""session_id":5"#] {
        let r = c.ask("session_delete", more, &mut seen);
        assert_eq!(gs(&r, &["error", "code"]), "bad_request", "{more}: {r:?}");
    }
    w.end();
}

/// A link under the conversation's name is refused (`conflict`) and stays a link, its target untouched; so is a link
/// under its notes' name, and then the conversation itself stays too; a folder under the name is refused the same way.
#[test]
fn session_delete_refuses_a_link_and_leaves_its_target() {
    let w = World::new("delete-link", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let real = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN real");
    let dir = w.top.join("sessions");
    let target = w.top.join("outside/target.json");
    std::fs::copy(dir.join(format!("{real}.json")), &target).unwrap();
    let before = std::fs::read(&target).unwrap();
    let linked = "aaaabbbbccccddddeeeeffff00001111";
    std::os::unix::fs::symlink(&target, dir.join(format!("{linked}.json"))).unwrap();
    let r = c.ask("session_delete", &format!(r#""session_id":"{linked}""#), &mut seen);
    assert_eq!(gs(&r, &["error", "code"]), "conflict", "{r:?}");
    assert!(std::fs::symlink_metadata(dir.join(format!("{linked}.json"))).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read(&target).unwrap(), before);
    // the notes' name a link: nothing is deleted, the conversation neither
    let notes_target = w.top.join("outside/notes.md");
    std::fs::write(&notes_target, "keep").unwrap();
    std::os::unix::fs::symlink(&notes_target, dir.join(format!("{real}.notes.md"))).unwrap();
    let r = c.ask("session_delete", &format!(r#""session_id":"{real}""#), &mut seen);
    assert_eq!(gs(&r, &["error", "code"]), "conflict", "{r:?}");
    assert!(dir.join(format!("{real}.json")).exists());
    assert!(std::fs::symlink_metadata(dir.join(format!("{real}.notes.md"))).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&notes_target).unwrap(), "keep");
    // a folder under the name
    let folder = "folder0000000000000000000000000f";
    std::fs::create_dir(dir.join(format!("{folder}.json"))).unwrap();
    let r = c.ask("session_delete", &format!(r#""session_id":"{folder}""#), &mut seen);
    assert_eq!(gs(&r, &["error", "code"]), "conflict", "{r:?}");
    assert!(dir.join(format!("{folder}.json")).is_dir());
    w.end();
}

/// Deleting the current conversation (no run in it) leaves it: `state` names none, the list marks none, what it left
/// running in the background is stopped, and the next `start` that names no conversation begins a new one rather than
/// continuing the newest saved one.
#[test]
fn deleting_the_current_conversation_begins_a_new_one() {
    let w = World::new("delete-current", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    let older = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN older");
    let current = new_conversation(&mut c, &mut seen, "SCRIPT-PLAIN current");
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["result", "session_id"]), current);
    let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
    let tc = crate::tools::registry::Context {
        root: w.top.join("ws").to_string_lossy().into_owned(),
        environ: Some(Arc::new(move || vec![path.clone()])),
        ..Default::default()
    };
    let p = w.host.procs.start("exec sleep 300", &tc).unwrap();
    let r = c.ask("session_delete", &format!(r#""session_id":"{current}""#), &mut seen);
    assert_eq!(gs(&r, &["result", "was_current"]), "true", "{r:?}");
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["result", "session_id"]), "");
    let list = c.ask("sessions", "", &mut seen);
    let Some(Value::Array(rows)) = get(&list, &["result", "sessions"]) else { panic!("no list: {list:?}") };
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(gs(&rows[0], &["current"]), "false", "{rows:?}");
    let until = Instant::now() + Duration::from_secs(10);
    while p.snapshot().0 == "running" && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(p.snapshot().0, "killed");
    let st = c.ask("start", r#""prompt":"SCRIPT-PLAIN next""#, &mut seen);
    assert_eq!((gs(&st, &["result", "resumed"]), gs(&st, &["result", "session_id"])), ("false".into(), String::new()), "{st:?}");
    let next = gs(c.until("done", &mut seen).last().unwrap(), &["session_id"]);
    assert!(next.len() == 32 && next != older && next != current, "{next}");
    // the one after that continues the new conversation, as before
    let st = c.ask("start", r#""prompt":"SCRIPT-PLAIN and then""#, &mut seen);
    assert_eq!(gs(&st, &["result", "session_id"]), next);
    c.until("done", &mut seen);
    w.end();
}

/// Two hosts starting at once: the folder's lock lets one take the path. While a host holds it, a second refuses even
/// when the socket it would find looks stale (the moment both saw a stale socket), and never removes the first's.
#[test]
fn two_hosts_starting_at_once() {
    let top = std::env::temp_dir().join(format!("sarina-app-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let sock = top.join(socket::DIR).join(socket::SOCKET);
    let (first, _lock) = socket::bind(&sock).unwrap();
    // the first's socket replaced by a stale one, as a second host would have found it a moment earlier
    std::fs::remove_file(&sock).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    let err = socket::bind(&sock).unwrap_err();
    assert!(err.contains("another app host is already listening"), "{err}");
    assert!(std::fs::symlink_metadata(&sock).is_ok(), "the second host removed the path");
    drop(first);
    drop(_lock);
    // at the same moment, many times: always exactly one
    for _ in 0..20 {
        let _ = std::fs::remove_file(&sock);
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        let gate = Arc::new(std::sync::Barrier::new(2));
        let both: Vec<_> = (0..2)
            .map(|_| {
                let (g, p) = (gate.clone(), sock.clone());
                std::thread::spawn(move || {
                    g.wait();
                    socket::bind(&p)
                })
            })
            .collect();
        let got: Vec<_> = both.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(got.iter().filter(|r| r.is_ok()).count(), 1, "{:?}", got.iter().map(|r| r.as_ref().err()).collect::<Vec<_>>());
        let lost = got.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert!(lost.contains("another app host is already listening"), "{lost}");
        assert!(UnixStream::connect(&sock).is_ok(), "the winner's socket is gone");
    }
    let _ = std::fs::remove_dir_all(&top);
}

/// The folder 0700 and the socket 0600, both this account's; a link, a file or a live socket at the path is refused,
/// a stale socket of this account is replaced.
#[test]
fn the_socket_path() {
    let top = std::env::temp_dir().join(format!("sarina-app-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let dir = top.join(socket::DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sock = dir.join(socket::SOCKET);
    let l = socket::bind(&sock).unwrap();
    assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o7777, 0o700);
    assert_eq!(std::fs::symlink_metadata(&sock).unwrap().mode() & 0o777, 0o600);
    assert!(socket::bind(&sock).unwrap_err().contains("already listening"));
    drop(l);
    // stale: replaced
    let l = socket::bind(&sock).unwrap();
    drop(l);
    std::fs::remove_file(&sock).unwrap();
    let target = top.join("target");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, &sock).unwrap();
    assert!(socket::bind(&sock).unwrap_err().contains("symbolic link"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    std::fs::remove_file(&sock).unwrap();
    std::fs::write(&sock, "a file").unwrap();
    assert!(socket::bind(&sock).unwrap_err().contains("not a socket"));
    // the folder itself a link: refused
    let other = top.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let linked = top.join("linked");
    std::os::unix::fs::symlink(&other, &linked).unwrap();
    assert!(socket::bind(&linked.join(socket::SOCKET)).unwrap_err().contains("not a folder of its own"));
    let _ = std::fs::remove_dir_all(&top);
}

/// Two clients answering the same card at the same moment: exactly one gets `ok`, the other `conflict`; answering it
/// again after the run took it is `conflict` too, and an id the host never gave is `not_found`.
#[test]
fn two_clients_answer_one_card_at_once() {
    let w = World::new("twice", |_| {});
    let mut a = w.client();
    let mut seen = Vec::new();
    a.ask("events", "", &mut seen);
    for round in 0..5 {
        a.ask("start", r#""prompt":"SCRIPT-ONE","new":true"#, &mut seen);
        let card = a.until("approval_request", &mut seen).pop().unwrap();
        let id = gs(&card, &["approval", "approval_id"]);
        let gate = Arc::new(std::sync::Barrier::new(2));
        let both: Vec<_> = (0..2)
            .map(|_| {
                let (mut c, g, id) = (w.client(), gate.clone(), id.clone());
                std::thread::spawn(move || {
                    g.wait();
                    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut Vec::new())
                })
            })
            .collect();
        let got: Vec<Value> = both.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(got.iter().filter(|v| gs(v, &["ok"]) == "true").count(), 1, "round {round}: {got:?}");
        let lost = got.iter().find(|v| gs(v, &["ok"]) != "true").unwrap();
        assert_eq!(gs(lost, &["error", "code"]), "conflict", "round {round}: {lost:?}");
        a.until("done", &mut seen);
        let late = a.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen);
        assert_eq!(gs(&late, &["error", "code"]), "conflict", "round {round}: {late:?}");
    }
    let never = a.ask("approve", r#""approval_id":"a999-00000000","decision":"deny""#, &mut seen);
    assert_eq!(gs(&never, &["error", "code"]), "not_found");
    drop(a);
    w.end();
}

/// An answer longer than a host line may be is refused `too_large` with the request's own id, and the connection
/// goes on.
#[test]
fn a_too_large_answer_keeps_its_id() {
    let w = World::new("large", |c| c.limits.max_out_line = 256);
    let mut c = w.client();
    let mut seen = Vec::new();
    let big = c.ask("state", "", &mut seen);
    assert_eq!((gs(&big, &["id"]), gs(&big, &["error", "code"])), ("1".into(), "too_large".into()), "{big:?}");
    let small = c.ask("cancel", "", &mut seen);
    assert_eq!(gs(&small, &["ok"]), "true", "{small:?}");
    w.end();
}

/// A slash command the host answers itself takes up the conversation its `run_start` names, as a run does: `state`
/// then names the same one.
#[test]
fn after_help_the_state_names_the_conversation_run_start_named() {
    let w = World::new("help", |_| {});
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-PLAIN hello""#, &mut seen);
    let sid = gs(c.until("done", &mut seen).last().unwrap(), &["session_id"]);
    assert_eq!(sid.len(), 32);
    // a host that has no conversation of its own yet (a new host): the newest saved one is the one /help names
    w.host.lock().current = String::new();
    let st = c.ask("start", r#""prompt":"/help""#, &mut seen);
    assert_eq!(gs(&st, &["result", "session_id"]), sid, "{st:?}");
    let evs = c.until("done", &mut seen);
    let start = evs.iter().find(|e| gs(e, &["event"]) == "run_start").unwrap();
    assert_eq!(gs(start, &["session_id"]), sid);
    let state = c.ask("state", "", &mut seen);
    assert_eq!(gs(&state, &["result", "session_id"]), sid, "{state:?}");
    // /help in a new conversation names none and leaves the current one as it is
    c.ask("start", r#""prompt":"/help","new":true"#, &mut seen);
    let evs = c.until("done", &mut seen);
    assert_eq!(gs(evs.iter().find(|e| gs(e, &["event"]) == "run_start").unwrap(), &["session_id"]), "");
    assert_eq!(gs(&c.ask("state", "", &mut seen), &["result", "session_id"]), sid);
    w.end();
}

/// The conversation marker Heimdall waits on (SAR-171), as Heimdall reads it: the newest of its time and its `.last`'s
/// is less than ten minutes old.
fn marker_fresh(p: &Path) -> bool {
    let md = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let last = md(p).max(md(&PathBuf::from(format!("{}.last", p.display()))));
    last.is_some_and(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(600))
}

/// Waits up to ten seconds for `cond`.
fn soon(cond: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    cond()
}

/// An old time on `p` (twenty minutes ago), through the file, as a marker no one refreshed would have.
fn age(p: &Path) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(1200)).unwrap();
}

/// SAR-171: the host keeps `conv-app.session` while a run is in progress (a new conversation, so only the run counts),
/// keeps it fresh while the window has the conversation open, removes it when no window has one, and the host's idle
/// end finds it gone; the marker is an empty file of this account that Heimdall's check counts.
#[test]
fn the_conversation_marker_follows_the_run_and_the_open_conversation() {
    let mut w = World::new("marker", |c| {
        c.limits.idle_exit = Some(Duration::from_secs(1));
        c.limits.marker_refresh = Duration::from_millis(300);
    });
    let m = w.top.join("run").join(crate::convmark::DIR).join(crate::convmark::HOST);
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    std::thread::sleep(Duration::from_millis(600));
    assert!(!m.exists(), "a marker with a client but no conversation and no run");
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    assert!(m.exists() && marker_fresh(&m), "no fresh marker while the run waits");
    let md = std::fs::symlink_metadata(&m).unwrap();
    assert!(md.file_type().is_file() && md.len() == 0 && md.uid() == unsafe { libc::geteuid() }, "{md:?}");
    assert_eq!(md.mode() & 0o777, 0o600);
    // refreshed while the run goes on
    age(&m);
    assert!(soon(|| marker_fresh(&m)), "not refreshed during the run");
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"allow_once""#), &mut seen);
    let done = c.until("done", &mut seen).pop().unwrap();
    assert_eq!(gs(&done, &["ok"]), "true", "{done:?}");
    // the run is over; the window has the conversation open: kept, and refreshed
    std::thread::sleep(Duration::from_millis(400));
    let id = gs(&done, &["session_id"]);
    assert_eq!(std::fs::read_to_string(&m).unwrap(), id, "the open conversation is not named for the console (SAR-269)");
    age(&m);
    assert!(!marker_fresh(&m));
    assert!(soon(|| marker_fresh(&m)), "not refreshed while the conversation is open");
    // the window goes: the marker goes, and the host ends idle without it
    drop(c);
    assert!(soon(|| !m.exists()), "left after the window went");
    let serving = w.serving.take().unwrap();
    assert!(soon(|| serving.is_finished()), "no idle end");
    assert_eq!(serving.join().unwrap(), Ended::Idle);
    assert!(!m.exists());
    let _ = std::fs::remove_dir_all(&w.top);
}

/// SAR-171: a host that is stopped (a signal) while the window has a conversation open removes its marker, and one left
/// by a host that was killed is removed at the first look when nothing is open.
#[test]
fn the_conversation_marker_goes_when_the_host_is_stopped() {
    let leftover;
    {
        // a killed host's marker, there before the host starts
        let top = std::env::temp_dir().join(format!("sarina-app-marker-left-{}", std::process::id()));
        let w = World::new("marker-left", |_| {
            use std::os::unix::fs::DirBuilderExt;
            let d = top.join("run").join(crate::convmark::DIR);
            std::fs::DirBuilder::new().mode(0o700).create(&d).unwrap();
            std::fs::write(d.join(crate::convmark::HOST), "").unwrap();
        });
        leftover = w.top.join("run").join(crate::convmark::DIR).join(crate::convmark::HOST);
        assert!(soon(|| !leftover.exists()), "a leftover marker stays");
        w.end();
    }
    let mut w = World::new("marker-stop", |c| c.limits.marker_refresh = Duration::from_millis(200));
    let m = w.top.join("run").join(crate::convmark::DIR).join(crate::convmark::HOST);
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-PLAIN""#, &mut seen);
    c.until("done", &mut seen);
    assert!(soon(|| m.exists()), "no marker for the open conversation");
    drop(w.stop.take());
    assert_eq!(w.serving.take().unwrap().join().unwrap(), Ended::Stopped);
    assert!(!m.exists(), "the marker outlived the host");
    drop(c);
    let _ = std::fs::remove_dir_all(&w.top);
}

/// SAR-171: a link under the marker's name is never followed: what it points at keeps its content and time, the link
/// stays; a run-time folder that is a link gets no marker at all (nothing is made through it).
#[test]
fn the_conversation_marker_follows_no_link() {
    let w = World::new("marker-link", |c| c.limits.marker_refresh = Duration::from_millis(100));
    let m = w.top.join("run").join(crate::convmark::DIR).join(crate::convmark::HOST);
    let target = w.top.join("outside/target");
    std::fs::write(&target, "keep me").unwrap();
    age(&target);
    let before = std::fs::metadata(&target).unwrap().modified().unwrap();
    std::os::unix::fs::symlink(&target, &m).unwrap();
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
    assert_eq!(std::fs::metadata(&target).unwrap().modified().unwrap(), before, "the link's target was touched");
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut seen);
    c.until("done", &mut seen);
    drop(c);
    std::thread::sleep(Duration::from_millis(500));
    assert!(std::fs::symlink_metadata(&m).unwrap().file_type().is_symlink(), "the link was removed or replaced");
    assert!(target.exists());
    w.end();

    // the run-time folder named through a link: the socket's folder is real, the marker's run-time folder is the link
    let w = World::new("marker-rtlink", |c| {
        c.limits.marker_refresh = Duration::from_millis(100);
        let top = std::env::temp_dir().join(format!("sarina-app-marker-rtlink-{}", std::process::id()));
        c.runtime_dir = top.join("runlink").to_string_lossy().into_owned();
    });
    std::os::unix::fs::symlink(w.top.join("run"), w.top.join("runlink")).unwrap();
    let mut c = w.client();
    let mut seen = Vec::new();
    c.ask("events", "", &mut seen);
    c.ask("start", r#""prompt":"SCRIPT-ONE""#, &mut seen);
    let card = c.until("approval_request", &mut seen).pop().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let names: Vec<String> = std::fs::read_dir(w.top.join("run").join(crate::convmark::DIR))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![socket::SOCKET.to_owned()], "a marker made through a linked run-time folder");
    let id = gs(&card, &["approval", "approval_id"]);
    c.ask("approve", &format!(r#""approval_id":"{id}","decision":"deny""#), &mut seen);
    c.until("done", &mut seen);
    drop(c);
    w.end();
}

/// SAR-264: a host with a vault offers `notes` and `note`; one without has never heard of them.
#[test]
fn a_window_is_told_of_the_notes_and_of_a_change_on_the_disk() {
    let bare = World::new("no-vault", |_| {});
    let mut c = bare.client();
    let mut seen = Vec::new();
    assert_eq!(gs(&c.ask("notes", "", &mut seen), &["error", "code"]), "unknown_op");
    assert_eq!(gs(&c.ask("note", r#""path":"a.md""#, &mut seen), &["error", "code"]), "unknown_op");
    bare.end();

    let vault = std::env::temp_dir().join(format!("sarina-made-up-notes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&vault);
    std::fs::create_dir_all(vault.join("Sub")).unwrap();
    std::fs::write(vault.join("a.md"), "# A\n[[b]] only-for-the-window").unwrap();
    let at = vault.to_string_lossy().into_owned();
    let w = World::new("vault", |c| {
        c.getenv = Arc::new(move |k: &str| if k == "SARINA_VAULT" { at.clone() } else { String::new() });
    });
    let mut raw = Client::raw(&w.sock);
    assert!(raw.line().contains(r#""tiers","notes","note","note_save"]"#));
    drop(raw);
    let mut c = w.client();
    c.ask("events", "", &mut seen);
    let all = c.ask("notes", "", &mut seen);
    assert_eq!((gs(&all, &["result", "total"]), gs(&all, &["result", "reset"])), ("1".into(), "true".into()));
    let (index, last) = (gs(&all, &["result", "index"]), gs(&all, &["result", "last"]));
    assert!(!format!("{all:?}").contains("only-for-the-window"));
    // a new note in a folder that was there, then in one that was not
    for (n, name) in ["Sub/b.md", "New/Deep/c.md"].iter().enumerate() {
        std::fs::create_dir_all(vault.join(name).parent().unwrap()).unwrap();
        std::fs::write(vault.join(name), "text of a new note").unwrap();
        let mut total = 0;
        while total < 2 + n {
            let ev = c.until("notes_changed", &mut seen).pop().unwrap();
            assert!(!format!("{ev:?}").contains("text of a new note"));
            assert_eq!(gs(&ev, &["index"]), index);
            let more = c.ask("notes", &format!(r#""index":"{index}","after":{last}"#), &mut seen);
            assert_eq!(gs(&more, &["result", "reset"]), "false");
            assert!(format!("{more:?}").contains("Sub/b.md"), "{more:?}");
            total = gs(&more, &["result", "total"]).parse().unwrap();
        }
    }
    let one = c.ask("note", r#""path":"a.md""#, &mut seen);
    assert_eq!(gs(&one, &["result", "text"]), "# A\n[[b]] only-for-the-window");
    assert_eq!(gs(&one, &["result", "targets", "b"]), "Sub/b.md");
    // SAR-267: changed by the person at the window, against the version that was shown
    assert_eq!((gs(&one, &["result", "editable"]), gs(&one, &["result", "protected"])), ("true".into(), "false".into()));
    assert_eq!(gs(&one, &["result", "file"]), vault.join("a.md").to_str().unwrap());
    let was = gs(&one, &["result", "version"]);
    let save = |path: &str, was: &str, text: &str| format!(r#""path":"{path}","version":"{was}","text":"{text}""#);
    let kept = c.ask("note_save", &save("a.md", &was, "# A\\n[[c]] mine"), &mut seen);
    assert_eq!(
        (gs(&kept, &["result", "text"]), gs(&kept, &["result", "targets", "c"])),
        ("# A\n[[c]] mine".into(), "New/Deep/c.md".into())
    );
    assert_ne!(gs(&kept, &["result", "version"]), was);
    assert_eq!(std::fs::read_to_string(vault.join("a.md")).unwrap(), "# A\n[[c]] mine");
    let old = c.ask("note_save", &save("a.md", &was, "from the old one"), &mut seen);
    assert_eq!(gs(&old, &["error", "code"]), "conflict");
    std::fs::write(vault.join("Persona.md"), "the owner's").unwrap();
    let hers = c.ask("note", r#""path":"Persona.md""#, &mut seen);
    assert_eq!((gs(&hers, &["result", "editable"]), gs(&hers, &["result", "protected"])), ("false".into(), "true".into()));
    let no = c.ask("note_save", &save("Persona.md", &gs(&hers, &["result", "version"]), "x"), &mut seen);
    assert_eq!(gs(&no, &["error", "code"]), "refused");
    assert_eq!(gs(&c.ask("note_save", &save("new.md", "", "x"), &mut seen), &["error", "code"]), "not_found");
    assert_eq!(gs(&c.ask("note_save", r#""path":"a.md""#, &mut seen), &["error", "code"]), "bad_request");
    assert!(!vault.join("new.md").exists());
    for no in ["../a.md", "none.md", "/etc/passwd"] {
        assert_eq!(gs(&c.ask("note", &format!(r#""path":"{no}""#), &mut seen), &["error", "code"]), "not_found", "{no}");
    }
    assert_eq!(gs(&c.ask("notes", r#""after":"x""#, &mut seen), &["error", "code"]), "bad_request");
    // the conversations' list is another matter
    assert!(!seen.iter().any(|e| gs(e, &["event"]) == "sessions_changed"), "{seen:?}");
    std::fs::remove_dir_all(&vault).unwrap();
    assert_eq!(gs(&c.ask("notes", "", &mut seen), &["error", "code"]), "failed");
    w.end();
}
