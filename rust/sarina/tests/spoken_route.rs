//! What a spoken message is about (`SARINA_SPOKEN_ROUTE`, `spoken::route_of`; not Go's) through the `sarina-rs` binary:
//! on talk the system message starts with what the voice program appends (the persona, the spoken rules) and keeps the
//! safety parts word for word and the owner's lessons; about the computer it is the appended part, then Go's parts
//! without the identity line; without what was said, or with any other value, it is Go's prompt byte for byte. The tool
//! list, the sets and the permissions are the same whatever the route; no program the core starts gets the variable; a
//! resumed session's system message is written again for each message.
//!
//! The binary runs in a made-up home and workspace, against a loopback stand-in for the model and the MCP fixture's shell
//! stand-in for a server; its environment is made from nothing.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use sarina::agent::prompt::{CARE, IDENTITY, NO_TOOLS, OPERATE};
use serde_json::{json, Value};

fn says(text: &str) -> Value {
    json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
}

/// The model asks for one tool.
fn calls(tool: &str, args: Value) -> Value {
    json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": tool, "arguments": args.to_string()}}]}}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
}

/// A loopback stand-in for the model: each chat completion gets the next scripted answer (the last one again when they
/// run out); the request bodies are kept.
struct Model {
    addr: String,
    asked: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn start() -> Model {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap().to_string();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(vec![says("ok")]));
        let (asked2, answers2) = (asked.clone(), answers.clone());
        std::thread::spawn(move || {
            for c in ln.incoming() {
                let Ok(mut c) = c else { return };
                c.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut n = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            n = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; n.min(4 << 20)];
                let _ = r.read_exact(&mut body);
                let answer = if line.starts_with("POST ") && line.contains("/chat/completions") {
                    asked2.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                    let mut a = answers2.lock().unwrap();
                    let next = if a.len() > 1 { a.remove(0) } else { a[0].clone() };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{next}",
                        next.to_string().len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_owned()
                };
                let _ = c.write_all(answer.as_bytes());
            }
        });
        Model { addr, asked, answers }
    }

    /// The answers for the next run, and nothing asked yet.
    fn script(&self, answers: Vec<Value>) {
        *self.answers.lock().unwrap() = answers;
        self.asked.lock().unwrap().clear();
    }

    fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }
}

/// The system message of a request, and how many messages in it are the system's.
fn system(request: &Value) -> (String, usize) {
    let m = request["messages"].as_array().cloned().unwrap_or_default();
    let n = m.iter().filter(|x| x["role"] == "system").count();
    let first = m.first().filter(|x| x["role"] == "system").and_then(|x| x["content"].as_str()).unwrap_or("").to_owned();
    (first, n)
}

/// The persona and spoken rules the voice program appends (made up).
const PERSONA: &str =
    "How you talk: like a friend at the kitchen table, warm and plain.\n\nYour answer is spoken aloud: one or two short sentences.";
/// The owner's lessons file (made up) and the part it makes.
const LESSONS_FILE: &str = "# Lessons\n\n- Say so when you are not sure.\n- Never read a secret aloud.\n";
const LESSONS: &str = "Lessons from your own mistakes (the owner approved each one; follow them):\n- Say so when you are not sure.\n- Never read a secret aloud.";
/// The voice program's tool list here.
const TOOLS: &str = "read_file,list_dir,glob_search,grep_search";
const SAID: &str = "how was your day";
/// What the voice program puts before what was said (made up).
const NOTES: &str = "(Style hint, never mention it: be brief.) ";
const RESTRICTED: &str = "This session is restricted. Blocked, and not offered as tools: running shell commands (the operator must restart with --allow-shell). Do not try to work around this; tell the operator what you need.";

/// A made-up home, workspace and runtime folder, the lessons file, and the model's stand-in.
struct World {
    top: PathBuf,
    model: Model,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

impl World {
    fn new(name: &str) -> World {
        let top = std::env::temp_dir().join(format!("sarina-route-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["home/.sarina", "ws", "run", "kept"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::set_permissions(top.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        let w = World { top: top.canonicalize().unwrap(), model: Model::start() };
        w.write("lessons.md", LESSONS_FILE);
        w
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.top.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn path(&self, rel: &str) -> String {
        self.top.join(rel).to_str().unwrap().to_owned()
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.top.join(rel)).ok()
    }

    /// `sarina-rs ARGS` with only this world in its environment (and `more`); it must end well and quietly.
    fn run(&self, args: &[&str], more: &[(&str, &str)]) -> Output {
        common::needs_test_hooks();
        let out = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
            .args(args)
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.top.join("home"))
            .env("XDG_RUNTIME_DIR", self.top.join("run"))
            .env("OPENAI_BASE_URL", format!("http://{}/v1", self.model.addr))
            .env("OPENAI_MODEL", "made-up-model")
            .env("SARINA_CONTEXT_DISCOVERY", "0")
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_TRUST_DIR", self.top.join("no-trust"))
            .env("SARINA_LESSONS_FILE", self.top.join("lessons.md"))
            .envs(more.iter().copied())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?} {more:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
    }

    /// A question as the voice program asks it (its tool list, `--allow-write`, the persona appended, the notes before
    /// what was said), with `env`: the first request.
    fn ask(&self, env: &[(&str, &str)]) -> Value {
        self.model.script(vec![says("ok")]);
        let prompt = format!("{NOTES}{SAID}");
        let out = self.run(&["chat", "--tools", TOOLS, "--allow-write", "--append-system-prompt", PERSONA, "--", &prompt], env);
        assert!(out.stderr.is_empty(), "{env:?}: {}", String::from_utf8_lossy(&out.stderr));
        let mut first = self.model.asked().first().cloned().unwrap_or(Value::Null);
        // the scratch folder's name is new on every run: its last part is left out of the comparison
        for m in first["messages"].as_array_mut().into_iter().flatten() {
            if let Some(text) = m["content"].as_str() {
                if let Some((head, tail)) = text.split_once("/scratchpad/") {
                    let rest = tail.split_once('.').map_or("", |(_, r)| r);
                    m["content"] = Value::String(format!("{head}/scratchpad/NAME.{rest}"));
                }
            }
        }
        first
    }
}

/// Talk: the persona first, then how Sarina operates, care with actions and the restriction word for word, then the
/// lessons; nothing of the coding assistant, its style or the environment.
#[test]
fn a_spoken_chat_turn_leads_with_the_persona_and_keeps_the_safety_parts_and_the_lessons() {
    let w = World::new("chat");
    let (sys, n) = system(&w.ask(&[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")]));
    assert_eq!(n, 1);
    assert!(sys.starts_with(PERSONA), "{sys}");
    for part in [OPERATE, CARE, RESTRICTED, LESSONS] {
        assert!(sys.contains(part), "{part}: {sys}");
    }
    for gone in ["coding assistant", "path:line", "# Environment", "Doing the work", "Tools:", "Style:"] {
        assert!(!sys.contains(gone), "{gone}: {sys}");
    }
    assert_eq!(sys, [PERSONA, OPERATE, CARE, RESTRICTED, LESSONS].join("\n\n"));
    // with no tools offered the line that she runs nothing stays too, after the restriction
    w.model.script(vec![says("ok")]);
    let prompt = format!("{NOTES}{SAID}");
    w.run(
        &["chat", "--tools", "", "--allow-write", "--append-system-prompt", PERSONA, "--", &prompt],
        &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")],
    );
    let (sys, _) = system(&w.model.asked()[0]);
    assert_eq!(sys, [PERSONA, OPERATE, CARE, RESTRICTED, NO_TOOLS, LESSONS].join("\n\n"));
}

/// Today's system message for the same question, with the identity line taken out and the persona moved first.
fn as_computer(today: &str) -> String {
    let rest = today.strip_prefix(&format!("{IDENTITY}\n\n")).expect("today's starts with the identity line");
    let rest = rest.replacen(&format!("\n\n{PERSONA}\n\n"), "\n\n", 1);
    format!("{PERSONA}\n\n{rest}")
}

/// The computer: the persona first, then every part of today's but the identity line, in today's order.
#[test]
fn a_spoken_computer_turn_is_the_persona_then_today_s_parts_without_the_identity_line() {
    let w = World::new("computer");
    let (today, _) = system(&w.ask(&[("SARINA_SAID", SAID)]));
    assert!(today.contains(LESSONS) && today.contains("# Environment") && today.contains("path:line"));
    let (sys, n) = system(&w.ask(&[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "computer")]));
    assert_eq!(n, 1);
    assert_eq!(sys, as_computer(&today));
    assert!(!sys.contains("coding assistant"));
    assert_eq!(sys.len(), today.len() - IDENTITY.len() - 2);
}

/// Without what was said, or with any value but the two, the request is today's byte for byte.
#[test]
fn without_what_was_said_or_with_another_value_the_request_is_today_s() {
    let w = World::new("today");
    let typed = w.ask(&[]);
    // a typed question: the route alone changes nothing
    for route in ["chat", "computer"] {
        assert_eq!(w.ask(&[("SARINA_SPOKEN_ROUTE", route)]), typed, "{route}");
        assert_eq!(w.ask(&[("SARINA_SAID", ""), ("SARINA_SPOKEN_ROUTE", route)]), typed, "{route}");
        assert_eq!(w.ask(&[("SARINA_SAID", " \t"), ("SARINA_SPOKEN_ROUTE", route)]), typed, "{route}");
    }
    let spoken = w.ask(&[("SARINA_SAID", SAID)]);
    assert_eq!(system(&spoken), system(&typed));
    for route in ["", "Chat", " chat", "computer ", "nonsense", "chat,computer"] {
        assert_eq!(w.ask(&[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", route)]), spoken, "{route:?}");
    }
}

/// The route orders the prompt and nothing else: the same tools offered (on `all` and `auto`, with and without the
/// write permission), and a refused tool refused the same way.
#[test]
fn the_tools_sets_and_permissions_are_the_same_for_chat_computer_and_none() {
    let w = World::new("tools");
    let said = "decode this base64 please";
    for mode in ["all", "auto"] {
        for write in [true, false] {
            let offered = |route: Option<&str>| {
                let mut env = vec![("SARINA_TOOLSETS", mode), ("SARINA_SAID", said), ("SARINA_CRYPTO", "auto")];
                env.extend(route.map(|r| ("SARINA_SPOKEN_ROUTE", r)));
                // the model writes a file: offered or not, allowed or not, the answer must be the same
                w.model.script(vec![calls("write_file", json!({"path": "note.txt", "content": "x"})), says("ok")]);
                let _ = std::fs::remove_file(w.top.join("ws/note.txt"));
                let mut args = vec!["chat", "--tools", "read_file,list_dir,write_file"];
                if write {
                    args.push("--allow-write");
                }
                let prompt = format!("{NOTES}{said}");
                args.extend(["--append-system-prompt", PERSONA, "--", &prompt]);
                let out = w.run(&args, &env);
                let asked = w.model.asked();
                assert!(asked.len() >= 2, "{mode} {write} {route:?}");
                let result = asked[1]["messages"].as_array().unwrap().last().unwrap()["content"].clone();
                let tools: Vec<Value> = asked.iter().map(|r| r["tools"].clone()).collect();
                (tools, result, w.read("ws/note.txt"), out.stderr)
            };
            let none = offered(None);
            assert!(none.0[0].as_array().is_some_and(|t| !t.is_empty()), "{mode} {write}");
            assert_eq!(none.2.is_some(), write, "{mode} {write}: {none:?}");
            for route in ["chat", "computer"] {
                assert_eq!(offered(Some(route)), none, "{mode} {write} {route}");
            }
        }
    }
}

/// No program the core starts gets the variable (as `SARINA_SAID`): an MCP server's own environment, read from /proc.
#[test]
fn the_route_is_in_no_program_the_core_starts() {
    let w = World::new("env");
    let script = common::cases("mcp").into_iter().find(|c| c["fn"] == "script").unwrap()["in"].as_str().unwrap().to_owned();
    w.write("fake-mcp", &script);
    // the server: its environment written down first, then the fixture's stand-in
    w.write("mcp-wrap", "tr '\\000' '\\n' < /proc/$$/environ > \"$2/environ\"\nf=\"$1\"; shift; . \"$f\"\n");
    let server = json!({"command": "/bin/sh", "args": [w.path("mcp-wrap"), w.path("fake-mcp"), w.path("srv/one")]});
    w.write("home/.sarina/mcp.json", &json!({"mcpServers": {"one": server}}).to_string());
    let init = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}"#;
    let list = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo."}]}}"#;
    for env in [
        vec![("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")],
        vec![("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "computer")],
        vec![("SARINA_SPOKEN_ROUTE", "chat")],
    ] {
        let _ = std::fs::remove_dir_all(w.top.join("srv"));
        w.write("srv/one/replies", &format!("{init}\n{list}\n"));
        w.model.script(vec![says("ok")]);
        w.run(&["chat", "--append-system-prompt", PERSONA, "--", SAID], &env);
        assert!(w.model.asked()[0]["tools"].to_string().contains("mcp__one__echo"), "{env:?}: the server was not offered");
        let seen = w.read("srv/one/environ").unwrap_or_else(|| panic!("{env:?}: the server did not start"));
        assert!(seen.lines().any(|l| l.starts_with("HOME=")), "{seen}");
        assert!(!seen.contains("SARINA_SPOKEN_ROUTE") && !seen.contains("SARINA_SAID"), "{env:?}: {seen}");
    }
}

/// A resumed session's system message is this run's: talk, then the computer, then a typed message, each written again
/// where the session's first message stands, and the only one.
#[test]
fn a_resume_rewrites_the_system_message_for_each_route() {
    let w = World::new("resume");
    let dir = w.path("kept");
    let ids = || -> Vec<String> {
        std::fs::read_dir(&dir).unwrap().filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".json").map(str::to_owned)).collect()
    };
    let turn = |sub: &[&str], env: &[(&str, &str)]| {
        w.model.script(vec![says("ok")]);
        let prompt = format!("{NOTES}{SAID}");
        let mut args = vec![sub[0], "--session-dir", &dir, "--tools", TOOLS, "--allow-write", "--append-system-prompt", PERSONA, "--"];
        args.extend(&sub[1..]);
        args.push(&prompt);
        w.run(&args, env);
        system(&w.model.asked()[0])
    };
    let (today, _) = turn(&["chat"], &[("SARINA_SAID", SAID)]);
    let id = ids().pop().expect("the session");
    let talk = [PERSONA, OPERATE, CARE, RESTRICTED, LESSONS].join("\n\n");
    assert_eq!(turn(&["resume", &id], &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")]), (talk.clone(), 1));
    assert_eq!(turn(&["resume", &id], &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "computer")]), (as_computer(&today), 1));
    assert_eq!(turn(&["resume", &id], &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")]), (talk, 1));
    assert_eq!(turn(&["resume", &id], &[]), (today, 1));
    assert_eq!(ids(), [id]);
}
