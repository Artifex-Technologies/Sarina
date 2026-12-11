//! The context message a new session starts with (the user message after the system's: the date, the guidance files,
//! the memory block, the git snapshot, the scratch folder), through the `sarina-rs` binary. A spoken message that is
//! talk (`SARINA_SAID` set and not blank, `SARINA_SPOKEN_ROUTE=chat`; not Go's) gets the date and the memory block
//! alone (no memory block when discovery is off, as on every turn); a spoken message
//! about the computer and every typed message get today's message byte for byte.
//!
//! The binary runs in a made-up home and a made-up git workspace, against a loopback stand-in for the model; its
//! environment is made from nothing.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use sarina::agent::prompt::{curated_memory, discover_guidance, git_snapshot, render_user_context};
use sarina::session::OrderedMap;
use serde_json::{json, Value};

/// A loopback stand-in for the model: every chat completion is answered "ok"; the request bodies are kept.
struct Model {
    addr: String,
    asked: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn start() -> Model {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap().to_string();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked2 = asked.clone();
        let ok = json!({"id": "c", "object": "chat.completion",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
        .to_string();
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
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{ok}",
                        ok.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_owned()
                };
                let _ = c.write_all(answer.as_bytes());
            }
        });
        Model { addr, asked }
    }

    /// The first request since the last call, and nothing asked after it.
    fn take_first(&self) -> Value {
        let mut a = self.asked.lock().unwrap();
        let first = a.first().cloned().unwrap_or(Value::Null);
        a.clear();
        first
    }
}

/// The persona and spoken rules the voice program appends (made up).
const PERSONA: &str = "How you talk: warm and plain.\n\nYour answer is spoken aloud: one or two short sentences.";
const TOOLS: &str = "read_file,list_dir,glob_search,grep_search";
const SAID: &str = "how was your day";
/// The workspace's guidance file and the owner's memory entry (made up): each has a part in today's context message.
const GUIDANCE: &str = "Workspace rule: made-up-guidance-line.";
const MEMORY: &str = "The owner likes made-up-memory-tea.";
const SCRATCH_TEXT: &str = "Scratch space for temporary working files";

/// A made-up home and a git workspace with a commit and an untracked file, and the model's stand-in.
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
        let top = std::env::temp_dir().join(format!("sarina-context-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["home/.sarina/memory", "ws", "run"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::set_permissions(top.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        let w = World { top: top.canonicalize().unwrap(), model: Model::start() };
        std::fs::write(w.top.join("ws/CLAUDE.md"), format!("{GUIDANCE}\n")).unwrap();
        std::fs::write(w.top.join("home/.sarina/memory/USER_MEMORY.md"), MEMORY).unwrap();
        std::fs::write(w.top.join("ws/tracked.txt"), "one\n").unwrap();
        w.git(&["init", "-q", "-b", "main"]);
        w.git(&["config", "user.name", "Made Up"]);
        w.git(&["config", "user.email", "made-up@example.invalid"]);
        w.git(&["add", "tracked.txt", "CLAUDE.md"]);
        w.git(&["commit", "-q", "-m", "made-up first commit"]);
        std::fs::write(w.top.join("ws/untracked.txt"), "two\n").unwrap();
        // the session files saved after a run are not in the status the next run's snapshot (and the expected one) sees
        std::fs::write(w.top.join("ws/.git/info/exclude"), ".port_sessions/\n").unwrap();
        w
    }

    fn git(&self, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.top.join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn path(&self, rel: &str) -> String {
        self.top.join(rel).to_str().unwrap().to_owned()
    }

    /// A question as the voice program asks it, with `env`: the first request.
    fn ask(&self, env: &[(&str, &str)]) -> Value {
        self.ask_with(&[], env)
    }

    /// [`World::ask`] with more flags (`extra`) before the question.
    fn ask_with(&self, extra: &[&str], env: &[(&str, &str)]) -> Value {
        common::needs_test_hooks();
        let out = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
            .args(["chat", "--tools", TOOLS, "--allow-write", "--append-system-prompt", PERSONA])
            .args(extra)
            .args(["--", SAID])
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.top.join("home"))
            .env("XDG_RUNTIME_DIR", self.top.join("run"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("OPENAI_BASE_URL", format!("http://{}/v1", self.model.addr))
            .env("OPENAI_MODEL", "made-up-model")
            .env("SARINA_CONTEXT_DISCOVERY", "0")
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_TRUST_DIR", self.top.join("no-trust"))
            .env("SARINA_LESSONS_FILE", "off")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{env:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stderr.is_empty(), "{env:?}: {}", String::from_utf8_lossy(&out.stderr));
        self.model.take_first()
    }

    /// Today's context message for this world: the date, the guidance file, the memory block, the git snapshot and
    /// the scratch folder `scratch`, each made by the library's own functions.
    fn today(&self, date_line: &str, scratch: &str) -> String {
        let (ws, home) = (self.path("ws"), self.path("home"));
        let mut m = OrderedMap::default();
        m.set("currentDate", date_line);
        m.set("claudeMd", &discover_guidance(&ws, &[], &home));
        m.set("curatedMemory", &curated_memory(&ws, &home, SAID));
        m.set("gitStatus", &git_snapshot(&ws));
        m.set(
            "scratchpad",
            &format!("Scratch space for temporary working files you create yourself (use it instead of /tmp): {scratch}. Files the user asks for belong in the workspace, not here."),
        );
        render_user_context(&m)
    }
}

/// The context message of a request (the first user message, right after the system message).
fn context(request: &Value) -> String {
    let m = request["messages"].as_array().cloned().unwrap_or_default();
    assert_eq!(m[0]["role"], "system", "{request}");
    assert_eq!(m[1]["role"], "user", "{request}");
    m[1]["content"].as_str().unwrap().to_owned()
}

/// The date line of a context message ("Today's date is YYYY-MM-DD.").
fn date_line(ctx: &str) -> String {
    let line = ctx.lines().find(|l| l.starts_with("Today's date is ")).unwrap_or_else(|| panic!("no date: {ctx}"));
    let d = line.strip_prefix("Today's date is ").unwrap().strip_suffix('.').unwrap();
    assert!(d.len() == 10 && d.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() }), "{line}");
    line.to_owned()
}

/// The session's scratch folder named in a context message.
fn scratch_of(ctx: &str) -> String {
    let (_, rest) = ctx.split_once("(use it instead of /tmp): ").unwrap_or_else(|| panic!("no scratch folder: {ctx}"));
    rest.split_once(". Files the user asks").unwrap().0.to_owned()
}

/// The context message of a companion turn: the date and, when given, the memory block.
fn talk_context(date_line: &str, memory: Option<&str>) -> String {
    let mut m = OrderedMap::default();
    m.set("currentDate", date_line);
    if let Some(block) = memory {
        m.set("curatedMemory", block);
    }
    render_user_context(&m)
}

/// Talk: the context message is the date and the memory block alone, and nothing of the scratch folder, the git
/// snapshot or the guidance file (no path of the world at all) is anywhere in the request. With discovery off there is
/// no memory block either, as on every other turn.
#[test]
fn a_spoken_chat_turn_s_context_message_is_the_date_and_the_memory_block() {
    let w = World::new("chat");
    let typed = context(&w.ask(&[]));
    // the world gives today's message every part
    for part in [SCRATCH_TEXT, "Current branch: main", "made-up first commit", "untracked.txt", GUIDANCE, "made-up-memory-tea"] {
        assert!(typed.contains(part), "{part}: {typed}");
    }
    let request = w.ask(&[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")]);
    let ctx = context(&request);
    let date = date_line(&ctx);
    let memory = curated_memory(&w.path("ws"), &w.path("home"), SAID);
    assert!(memory.contains("made-up-memory-tea"), "{memory}");
    assert_eq!(ctx, talk_context(&date, Some(&memory)));
    let all = request.to_string();
    let world = w.top.to_str().unwrap().to_owned();
    for gone in [
        world.as_str(),
        SCRATCH_TEXT,
        "scratchpad",
        ".port_sessions",
        "snapshot of the repository",
        "Current branch",
        "made-up first commit",
        "untracked.txt",
        "Made Up",
        "gitStatus",
        GUIDANCE,
        "claudeMd",
    ] {
        assert!(!all.contains(gone), "{gone}: {all}");
    }
    // the scratch folder is still made: the session has one (only the message leaves it out)
    let made: Vec<_> = std::fs::read_dir(w.top.join("ws/.port_sessions/scratchpad")).unwrap().collect();
    assert_eq!(made.len(), 2, "one folder for each session");
    println!("context message: typed {} chars, companion {} chars, saved {}", typed.len(), ctx.len(), typed.len() - ctx.len());
    // discovery off: no guidance and no memory on any turn, so talk is the date alone
    let off = context(&w.ask_with(&["--disable-claude-md"], &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")]));
    assert_eq!(off, talk_context(&date_line(&off), None));
    let typed_off = context(&w.ask_with(&["--disable-claude-md"], &[]));
    assert!(!typed_off.contains("made-up-memory-tea") && typed_off.contains(SCRATCH_TEXT), "{typed_off}");
}

/// The computer: today's context message byte for byte, with the guidance file, the memory block, the git snapshot and
/// the scratch folder.
#[test]
fn a_spoken_computer_turn_s_context_message_is_today_s() {
    let w = World::new("computer");
    let ctx = context(&w.ask(&[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "computer")]));
    let scratch = scratch_of(&ctx);
    assert!(scratch.starts_with(&w.path("ws/.port_sessions/scratchpad/")) && std::path::Path::new(&scratch).is_dir(), "{scratch}");
    assert_eq!(ctx, w.today(&date_line(&ctx), &scratch));
    assert!(ctx.contains("Status:\n?? untracked.txt") && ctx.contains(GUIDANCE) && ctx.contains("made-up-memory-tea"), "{ctx}");
}

/// Typed: no SAID, SAID "" or blank, and the route alone each give today's context message byte for byte, and the
/// whole request is the same for each (the scratch folder's own name aside).
#[test]
fn a_typed_turn_s_context_message_is_today_s() {
    let w = World::new("typed");
    let same_but_scratch = |r: &Value| -> (Value, String) {
        let ctx = context(r);
        let scratch = scratch_of(&ctx);
        assert_eq!(ctx, w.today(&date_line(&ctx), &scratch));
        let name = scratch.rsplit('/').next().unwrap().to_owned();
        (serde_json::from_str(&r.to_string().replace(&name, "NAME")).unwrap(), name)
    };
    let (typed, _) = same_but_scratch(&w.ask(&[]));
    for env in [
        vec![("SARINA_SAID", "")],
        vec![("SARINA_SAID", " \t")],
        vec![("SARINA_SPOKEN_ROUTE", "chat")],
        vec![("SARINA_SPOKEN_ROUTE", "computer")],
        vec![("SARINA_SAID", ""), ("SARINA_SPOKEN_ROUTE", "chat")],
        vec![("SARINA_SAID", " \t"), ("SARINA_SPOKEN_ROUTE", "chat")],
    ] {
        let (got, _) = same_but_scratch(&w.ask(&env));
        assert_eq!(got, typed, "{env:?}");
    }
    // said, with no route or a route that is not exactly `chat`: today's context message too
    for route in [None, Some("Chat"), Some(" chat"), Some("nonsense")] {
        let mut env = vec![("SARINA_SAID", SAID)];
        env.extend(route.map(|r| ("SARINA_SPOKEN_ROUTE", r)));
        same_but_scratch(&w.ask(&env));
    }
}
