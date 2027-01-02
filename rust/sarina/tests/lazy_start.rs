//! What a conversation leaves alone when its tool list cannot use it (not Go's behaviour; docs/RUST_PORT.md
//! "Differences from Go"): an MCP server whose tools the list cannot name is never started, no skill file is opened when
//! the list names no skill tool, and the `skill` tool lists a skill only when the tools it needs are registered (the
//! section tools read and search only those).
//!
//! The `sarina-rs` binary runs in a made-up home and workspace, against a loopback stand-in for the model and the MCP
//! fixture's shell stand-in for the servers (it writes a file when it starts); its environment is made from nothing, so
//! no setting, service, skill folder or trust list of the machine's is used. The machine's /usr/share/sarina/skills is
//! still read when it exists: the checks name only the made-up skills.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// A loopback stand-in for the model: each chat completion asked gets the next scripted answer (the last one again when
/// they run out), anything else a 404. The completions' request bodies are kept.
struct Model {
    addr: String,
    asked: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<Vec<Value>>>,
}

fn says(text: &str) -> Value {
    json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
}

/// The model asks for one tool (each call with an id of its own: the agent runs an id once).
fn calls(tool: &str, args: Value) -> Value {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let id = format!("call_{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": id, "type": "function", "function": {"name": tool, "arguments": args.to_string()}}]}}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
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

    /// The names of the tools the first request offered.
    fn offered(&self) -> Vec<String> {
        let asked = self.asked();
        let tools = asked.first().and_then(|r| r["tools"].as_array().cloned()).unwrap_or_default();
        tools.iter().map(|t| t["function"]["name"].as_str().unwrap_or("").to_owned()).collect()
    }

    /// A tool's description in the first request ("" when it was not offered).
    fn description(&self, tool: &str) -> String {
        let asked = self.asked();
        let tools = asked.first().and_then(|r| r["tools"].as_array().cloned()).unwrap_or_default();
        tools.iter().find(|t| t["function"]["name"] == tool).and_then(|t| t["function"]["description"].as_str()).unwrap_or("").to_owned()
    }
}

/// A made-up home and workspace, and the model's stand-in.
struct World {
    top: PathBuf,
    model: Model,
}

impl World {
    fn new(name: &str) -> World {
        let top = std::env::temp_dir().join(format!("sarina-lazy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["home/.sarina", "ws", "run"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::set_permissions(top.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        World { top: top.canonicalize().unwrap(), model: Model::start() }
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.top.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn path(&self, rel: &str) -> String {
        self.top.join(rel).to_str().unwrap().to_owned()
    }

    /// `sarina-rs ARGS` with only this world in its environment (and `more`), one "ok" from the model unless scripted.
    fn run(&self, args: &[&str], more: &[(&str, &str)]) -> Output {
        common::needs_test_hooks();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
        cmd.args(args)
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
            .envs(more.iter().copied());
        cmd.output().unwrap()
    }

    fn chat(&self, args: &[&str], more: &[(&str, &str)]) -> Output {
        let mut line = vec!["chat"];
        line.extend_from_slice(args);
        line.push("hello");
        let out = self.run(&line, more);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// The last message of a request, read as the tool result it is (JSON: `ok`, `content`, ...).
fn last_result(request: &Value) -> Value {
    let text = request["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_owned();
    serde_json::from_str(&text).unwrap()
}

// ---- SARINA_CRYPTO=auto and SARINA_MATH=auto

#[test]
fn auto_is_decided_from_the_question_alone() {
    let w = World::new("auto");
    let auto = [("SARINA_CRYPTO", "auto"), ("SARINA_MATH", "auto")];
    // which of the two sets a run offered: (crypto, math)
    let sets = |line: &[&str], more: &[(&str, &str)]| {
        w.model.script(vec![says("ok")]);
        let env: Vec<(&str, &str)> = auto.iter().chain(more).copied().collect();
        let out = w.run(line, &env);
        assert_eq!(out.status.code(), Some(0), "{line:?}: {}", String::from_utf8_lossy(&out.stderr));
        let offered = w.model.offered();
        (offered.contains(&"crypto_identify".to_owned()), offered.contains(&"trachtenberg".to_owned()))
    };
    // a spoken question's tool list names the crypto tools, and its persona may talk about anything
    let list = "read_file,crypto_identify,crypto_decode,crypto_classic,crypto_hash,crypto_modern,stego_inspect,trachtenberg";
    let persona = "You decode hashes and tokens gladly, and multiply 12 x 4 in your head.";

    // the question decides
    assert_eq!(sets(&["chat", "hello there"], &[]), (false, false));
    assert_eq!(sets(&["chat", "decode this base64"], &[]), (true, false));
    assert_eq!(sets(&["chat", "what is 23 x 45"], &[]), (false, true));
    // a flag's value does not: the tool list, the persona
    assert_eq!(sets(&["chat", "--tools", list, "--append-system-prompt", persona, "hello there"], &[]), (false, false));
    assert_eq!(sets(&["chat", "hello there", "--tools", list, "--append-system-prompt", persona], &[]), (false, false));
    assert_eq!(sets(&["chat", "--tools", list, "decode this base64"], &[]), (true, false));

    // a session id is 32 hexadecimal characters, which the crypto pattern takes for data: it is not the question
    let sessions = w.top.join("ws/.port_sessions/agent");
    let id = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .next()
        .unwrap();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()), "{id}");
    assert_eq!(sets(&["resume", &id, "hello"], &[]), (false, false));
    assert_eq!(sets(&["resume", "--tools", list, &id, "hello"], &[]), (false, false));
    assert_eq!(sets(&["resume", &id, "decode this base64"], &[]), (true, false));
    assert_eq!(sets(&["resume", &id, "what", "is", "7x8"], &[]), (false, true));

    // what was said wins over every argument: the voice program's question argument carries its notes too
    let noted = "Status: build 0123456789abcdef0123456789abcdef, token refreshed.\n\nWhat they said: how is the weather";
    assert_eq!(sets(&["chat", "--tools", list, noted], &[]), (true, false));
    assert_eq!(sets(&["chat", "--tools", list, noted], &[("SARINA_SAID", "how is the weather")]), (false, false));
    assert_eq!(sets(&["resume", &id, noted], &[("SARINA_SAID", "how is the weather")]), (false, false));
    assert_eq!(sets(&["chat", "hello"], &[("SARINA_SAID", "decode this base64")]), (true, false));
    assert_eq!(sets(&["resume", &id, "hello"], &[("SARINA_SAID", "what is 12 times 3")]), (false, true));
    // empty is not set
    assert_eq!(sets(&["chat", "decode this base64"], &[("SARINA_SAID", "")]), (true, false));

    // a skill's name is part of the question
    w.write("home/.sarina/skills/cryptography/SKILL.md", &skill("cryptography", ""));
    w.write("home/.sarina/skills/greet/SKILL.md", &skill("greet", ""));
    assert_eq!(sets(&["skill", "run", "cryptography", "look at this"], &[]), (true, false));
    assert_eq!(sets(&["skill", "run", "greet", "hello"], &[]), (false, false));
    assert_eq!(sets(&["skill", "run", "--tools", list, "greet", "hello"], &[]), (false, false));

    // a switch that is on or off stays as it is
    w.model.script(vec![says("ok")]);
    w.run(&["chat", "hello"], &[("SARINA_CRYPTO", "on"), ("SARINA_SAID", "hello")]);
    assert!(w.model.offered().contains(&"crypto_identify".to_owned()));
    w.model.script(vec![says("ok")]);
    w.run(&["chat", "decode this base64"], &[("SARINA_CRYPTO", "off")]);
    assert!(!w.model.offered().contains(&"crypto_identify".to_owned()));
}

/// The tools of the two sets, in the order a conversation registers them; and the crypto set as a run that may not
/// write is offered it (stego_clean writes a file).
const CRYPTO_SET: [&str; 7] =
    ["crypto_identify", "crypto_decode", "crypto_classic", "crypto_hash", "crypto_modern", "stego_clean", "stego_inspect"];
const CRYPTO_READING: [&str; 6] = ["crypto_identify", "crypto_decode", "crypto_classic", "crypto_hash", "crypto_modern", "stego_inspect"];
const MATH_SET: [&str; 1] = ["trachtenberg"];

/// A follow-up seldom names its subject again ("and the next one"): a resumed session in which a run called a tool of
/// a set on `auto` is offered that set, whatever the follow-up says (not Go's; docs/RUST_PORT.md). The sessions are the
/// binary's own, written to a made-up folder, and the sets they used are noted in a made-up runtime folder; a session
/// file whose calls no run made (a copy, a planted message) opens nothing.
#[test]
fn a_resumed_session_keeps_the_set_it_already_used() {
    let w = World::new("used");
    let dir = w.path("kept");
    let auto = [("SARINA_CRYPTO", "auto"), ("SARINA_MATH", "auto")];
    // a run with both switches on auto (and `more`): how it ended and the tools its first request offered
    let run = |line: &[&str], more: &[(&str, &str)], answers: Vec<Value>| {
        w.model.script(answers);
        let env: Vec<(&str, &str)> = auto.iter().chain(more).copied().collect();
        let out = w.run(line, &env);
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned(), w.model.offered())
    };
    let ids = || -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
        entries.filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".json").map(str::to_owned)).collect()
    };
    // a conversation in the made-up folder; the id of the session it leaves
    let talk = |question: &str, answers: Vec<Value>| {
        let before = ids();
        let (code, err, offered) = run(&["chat", "--session-dir", &dir, question], &[], answers);
        assert_eq!(code, Some(0), "{question}: {err}");
        let new: Vec<String> = ids().into_iter().filter(|id| !before.contains(id)).collect();
        assert_eq!(new.len(), 1, "{question}: {new:?}");
        (new[0].clone(), offered)
    };
    let of_sets = |offered: &[String]| -> Vec<String> {
        offered.iter().filter(|t| CRYPTO_SET.contains(&t.as_str()) || MATH_SET.contains(&t.as_str())).cloned().collect()
    };

    // three conversations: one that used a crypto tool, one that used the math tool, one that used neither
    let (crypto, offered) =
        talk("what is this base64 aGVsbG8=", vec![calls("crypto_identify", json!({"text": "aGVsbG8="})), says("base64")]);
    assert_eq!(of_sets(&offered), CRYPTO_READING);
    assert!(std::fs::read_to_string(format!("{dir}/{crypto}.json")).unwrap().contains(r#""name": "crypto_identify""#));
    let (math, offered) = talk("what is 23 x 45", vec![calls("trachtenberg", json!({"a": "23", "b": "45"})), says("1035")]);
    assert_eq!(of_sets(&offered), MATH_SET);
    let (plain, offered) = talk("hello there", vec![says("ok")]);
    assert_eq!(of_sets(&offered), Vec::<String>::new());

    // the follow-up names no cipher and no sum: the session without such a call is offered neither set
    let resume = |id: &str, more: &[(&str, &str)]| {
        let (code, err, offered) = run(&["resume", "--session-dir", &dir, id, "and", "the", "next", "one"], more, vec![says("ok")]);
        assert_eq!(code, Some(0), "{id}: {err}");
        offered
    };
    let base = resume(&plain, &[]);
    assert_eq!(of_sets(&base), Vec::<String>::new());
    // the others get the set they used, whole and after every other tool, and nothing else
    let with = |set: &[&str]| -> Vec<String> { base.iter().cloned().chain(set.iter().map(|t| t.to_string())).collect() };
    assert_eq!(resume(&crypto, &[]), with(&CRYPTO_READING));
    assert_eq!(resume(&math, &[]), with(&MATH_SET));
    // again: the set is still noted after a follow-up
    assert_eq!(resume(&crypto, &[]), with(&CRYPTO_READING));
    // what was said (a spoken follow-up) does not take the set away, and still adds one
    assert_eq!(resume(&crypto, &[("SARINA_SAID", "and the next one")]), with(&CRYPTO_READING));
    assert_eq!(of_sets(&resume(&crypto, &[("SARINA_SAID", "what is 12 times 3")])), [&CRYPTO_READING[..], &MATH_SET[..]].concat());
    // a switch that is off stays off, and on stays on
    assert_eq!(resume(&crypto, &[("SARINA_CRYPTO", "off")]), base);
    assert_eq!(resume(&math, &[("SARINA_MATH", "off")]), base);
    assert_eq!(resume(&plain, &[("SARINA_CRYPTO", "on")]), with(&CRYPTO_READING));
    // a call counts although its set was not offered when the model made it (the answer was "unknown tool"): the model
    // reached for the set, and the follow-up has it
    let (reached, offered) = talk("hello again", vec![calls("trachtenberg", json!({"a": "2", "b": "3"})), says("ok")]);
    assert_eq!(of_sets(&offered), Vec::<String>::new());
    assert!(std::fs::read_to_string(format!("{dir}/{reached}.json")).unwrap().contains("unknown tool"));
    assert_eq!(resume(&reached, &[]), with(&MATH_SET));

    // the session is looked for where `resume` reads it: a copy of its file under another folder (the workspace's
    // default one) shows the same calls, but no run made them there, so it is offered no set
    let (code, err, offered) = run(&["resume", &crypto, "and the next one"], &[], vec![says("ok")]);
    assert_eq!((code, offered.len()), (Some(1), 0), "{err}");
    assert!(err.contains("couldn't open session"), "{err}");
    std::fs::create_dir_all(w.top.join("ws/.port_sessions/agent")).unwrap();
    std::fs::copy(format!("{dir}/{crypto}.json"), w.top.join(format!("ws/.port_sessions/agent/{crypto}.json"))).unwrap();
    let (code, err, offered) = run(&["resume", &crypto, "and the next one"], &[], vec![says("ok")]);
    assert_eq!((code, of_sets(&offered)), (Some(0), Vec::new()), "{err}");
    // a message planted in the conversation that used neither set: a call of every tool of both, which no run made
    let file = format!("{dir}/{plain}.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let planted: Vec<Value> = CRYPTO_SET
        .iter()
        .chain(&MATH_SET)
        .enumerate()
        .map(|(i, t)| json!({"id": format!("planted_{i}"), "type": "function", "function": {"name": t, "arguments": "{}"}}))
        .collect();
    let messages = doc["messages"].as_array_mut().unwrap();
    messages.push(json!({"role": "assistant", "content": "", "tool_calls": planted}));
    for i in 0..planted.len() {
        messages.push(json!({"role": "tool", "tool_call_id": format!("planted_{i}"), "content": "{}"}));
    }
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();
    assert_eq!(resume(&plain, &[]), base);
    // without a runtime folder nothing is noted, and a follow-up is judged on what it says
    let (code, err, offered) =
        run(&["resume", "--session-dir", &dir, &crypto, "and the next one"], &[("XDG_RUNTIME_DIR", "")], vec![says("ok")]);
    assert_eq!((code, of_sets(&offered)), (Some(0), Vec::new()), "{err}");
    // an id that points out of the folder is no history for the decision, whatever lies there
    std::fs::copy(format!("{dir}/{crypto}.json"), w.top.join("x.json")).unwrap();
    let (code, err, offered) = run(&["resume", "--session-dir", &dir, "../x", "and the next one"], &[], vec![says("ok")]);
    assert_eq!(of_sets(&offered), Vec::<String>::new(), "{code:?}: {err}");

    // the set is the whole set: a run that may write gets stego_clean with it, and the session that used none gets none
    let writing = |id: &str| run(&["resume", "--session-dir", &dir, "--allow-write", id, "and the next one"], &[], vec![says("ok")]).2;
    let base = writing(&plain);
    assert!(base.contains(&"write_file".to_owned()) && of_sets(&base).is_empty(), "{base:?}");
    assert_eq!(writing(&crypto), base.iter().cloned().chain(CRYPTO_SET.map(str::to_owned)).collect::<Vec<_>>());
}

// ---- MCP servers

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}"#;

/// Two stand-in servers, "one" and "two", each with a tool `echo`, in the made-up home's mcp.json.
fn two_servers(w: &World) {
    let script = common::cases("mcp").into_iter().find(|c| c["fn"] == "script").unwrap()["in"].as_str().unwrap().to_owned();
    w.write("fake-mcp", &script);
    std::fs::set_permissions(w.top.join("fake-mcp"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = |name: &str| json!({"command": w.path("fake-mcp"), "args": [w.path(&format!("srv/{name}"))]});
    w.write("home/.sarina/mcp.json", &json!({"mcpServers": {"one": server("one"), "two": server("two")}}).to_string());
}

/// Fresh folders for both servers: nothing started yet, the handshake and one tool scripted.
fn reset_servers(w: &World) {
    let _ = std::fs::remove_dir_all(w.top.join("srv"));
    let list = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo."}]}}"#;
    let echoed = r#"{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"echoed"}]}}"#;
    for name in ["one", "two"] {
        w.write(&format!("srv/{name}/replies"), &format!("{INIT}\n{list}\n{echoed}\n"));
    }
}

/// Which of the two servers were started (the stand-in writes `env` as its first step).
fn started(w: &World) -> [bool; 2] {
    ["one", "two"].map(|name| w.top.join(format!("srv/{name}/env")).exists())
}

#[test]
fn only_the_mcp_servers_the_tool_list_names_are_started() {
    let w = World::new("mcp");
    two_servers(&w);
    let run = |args: &[&str]| {
        reset_servers(&w);
        w.model.script(vec![says("ok")]);
        w.chat(args, &[]);
        (started(&w), w.model.offered())
    };
    let mcp = |offered: &[String]| offered.iter().filter(|n| n.starts_with("mcp_")).cloned().collect::<Vec<_>>();

    // no list: both, as before
    let (up, offered) = run(&[]);
    assert_eq!(up, [true, true]);
    assert_eq!(mcp(&offered), ["mcp__one__echo", "mcp__two__echo", "mcp_list_resources", "mcp_read_resource"]);
    // the list names a tool of "one": "two" is never spawned
    let (up, offered) = run(&["--tools", "read_file,mcp__one__echo"]);
    assert_eq!(up, [true, false]);
    assert_eq!(offered, ["read_file", "mcp__one__echo"]);
    let (up, offered) = run(&["--tools", "mcp__two__echo"]);
    assert_eq!(up, [false, true]);
    assert_eq!(offered, ["mcp__two__echo"]);
    // a list with no MCP name (a spoken question's), or no tools at all: neither
    let (up, offered) = run(&["--tools", "read_file,vault_search,crypto_identify"]);
    assert_eq!(up, [false, false]);
    assert_eq!(offered, ["read_file"]);
    assert_eq!(run(&["--no-tools"]).0, [false, false]);
    // names that only look like a server's
    assert_eq!(run(&["--tools", "one,mcp__one,mcp__onex__echo,MCP__ONE__echo"]).0, [false, false]);
    // a resource tool reads from every server
    let (up, offered) = run(&["--tools", "mcp_read_resource"]);
    assert_eq!(up, [true, true]);
    assert_eq!(offered, ["mcp_read_resource"]);

    // nothing starts later: the model asks for a tool that is not on the list, by a server's own name and by the
    // resource tool; "two" stays down for the whole session
    reset_servers(&w);
    w.model.script(vec![
        calls("mcp__two__echo", json!({})),
        calls("mcp_read_resource", json!({"server": "two", "uri": "file:///x"})),
        calls("mcp__one__echo", json!({})),
        says("done"),
    ]);
    w.chat(&["--tools", "mcp__one__echo"], &[]);
    assert_eq!(started(&w), [true, false]);
    let asked = w.model.asked();
    assert_eq!(asked.len(), 4);
    assert_eq!(last_result(&asked[1])["ok"], false, "{}", last_result(&asked[1]));
    assert_eq!(last_result(&asked[2])["ok"], false, "{}", last_result(&asked[2]));
    assert_eq!(last_result(&asked[3])["content"], "echoed");
    assert!(!w.top.join("srv/two/requests").exists());

    // the operator's policy narrows as the list does: every MCP name denied, nothing is started
    w.write("home/.sarina/policy.json", r#"{"denyToolPrefixes":["mcp_"]}"#);
    let (up, offered) = run(&[]);
    assert_eq!(up, [false, false]);
    assert_eq!(mcp(&offered), Vec::<String>::new());
    // one server's tools and the resource tools denied: that server is not started, the other is
    w.write("home/.sarina/policy.json", r#"{"denyToolPrefixes":["mcp__one__"],"denyTools":["mcp_list_resources","mcp_read_resource"]}"#);
    let (up, offered) = run(&[]);
    assert_eq!(up, [false, true]);
    assert_eq!(mcp(&offered), ["mcp__two__echo"]);
    // a denied name on the list reaches no server
    assert_eq!(run(&["--tools", "mcp__one__echo,mcp__two__echo"]).0, [false, true]);
    // trusted=false still starts nothing at all
    w.write("home/.sarina/policy.json", r#"{"trusted":false}"#);
    assert_eq!(run(&["--tools", "mcp__one__echo"]).0, [false, false]);
}

// ---- skills

/// Opens and reads under a set of folders, as the kernel reports them (inotify).
struct Watch {
    fd: i32,
    dirs: Vec<(i32, PathBuf)>,
}

impl Watch {
    fn new(dirs: &[PathBuf]) -> Watch {
        // SAFETY: plain system calls on a descriptor this struct owns; the paths are NUL-terminated C strings.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0, "inotify is not available");
        let mut out = Vec::new();
        for d in dirs {
            let c = std::ffi::CString::new(d.to_str().unwrap()).unwrap();
            // SAFETY: as above.
            let wd = unsafe { libc::inotify_add_watch(fd, c.as_ptr(), libc::IN_OPEN | libc::IN_ACCESS) };
            assert!(wd >= 0, "cannot watch {}", d.display());
            out.push((wd, d.clone()));
        }
        Watch { fd, dirs: out }
    }

    /// Every path opened or read since the last call (a folder itself, or an entry of it).
    fn seen(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            // SAFETY: reads into a buffer of the length given.
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let mut at = 0usize;
            while at + 16 <= n as usize {
                let wd = i32::from_ne_bytes(buf[at..at + 4].try_into().unwrap());
                let len = u32::from_ne_bytes(buf[at + 12..at + 16].try_into().unwrap()) as usize;
                let name: Vec<u8> = buf[at + 16..at + 16 + len].iter().copied().take_while(|&b| b != 0).collect();
                if let Some((_, dir)) = self.dirs.iter().find(|(w, _)| *w == wd) {
                    let name = String::from_utf8_lossy(&name).into_owned();
                    out.push(if name.is_empty() { dir.clone() } else { dir.join(name) });
                }
                at += 16 + len;
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the descriptor is this struct's own.
        unsafe { libc::close(self.fd) };
    }
}

fn skill(name: &str, more: &str) -> String {
    format!("---\nname: {name}\ndescription: The {name} skill.\nmodel_invocable: true\n{more}---\nDo the {name} thing with $ARGUMENTS.\n")
}

#[test]
fn no_skill_file_is_opened_when_the_tool_list_names_no_skill_tool() {
    let w = World::new("skills");
    // a skill in each place skills come from: the home's folder, SARINA_SKILLS_DIR, a path in skills.json
    w.write("home/.sarina/skills/homeskill/SKILL.md", &skill("homeskill", ""));
    w.write("more/envskill/SKILL.md", &skill("envskill", ""));
    w.write("listed/listedskill/SKILL.md", &skill("listedskill", ""));
    w.write("home/.sarina/skills.json", &json!({"paths": [w.path("listed")]}).to_string());
    let env = [("SARINA_SKILLS_DIR", w.path("more"))];
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    // what reading them touches: the list of paths, each folder of skills (listed) and each skill's file
    let skill_paths: Vec<PathBuf> = [
        "home/.sarina/skills.json",
        "home/.sarina/skills",
        "home/.sarina/skills/homeskill/SKILL.md",
        "more",
        "more/envskill/SKILL.md",
        "listed",
        "listed/listedskill/SKILL.md",
    ]
    .iter()
    .map(|p| w.top.join(p))
    .collect();
    let dirs: Vec<PathBuf> =
        ["home/.sarina", "home/.sarina/skills", "home/.sarina/skills/homeskill", "more", "more/envskill", "listed", "listed/listedskill"]
            .iter()
            .map(|p| w.top.join(p))
            .collect();
    let watch = Watch::new(&dirs);
    // what a run opened of the skills' files and folders, and what it offered
    let run = |args: &[&str]| {
        watch.seen();
        w.model.script(vec![says("ok")]);
        w.chat(args, &env);
        let opened: Vec<PathBuf> = watch.seen().into_iter().filter(|p| skill_paths.contains(p)).collect();
        (opened, w.model.offered())
    };

    // the watch works: a conversation that may use skills opens every one of them
    let (opened, offered) = run(&[]);
    assert_eq!(opened, {
        let mut all = skill_paths.clone();
        all.sort();
        all
    });
    assert!(offered.contains(&"skill".to_owned()));
    let (opened, offered) = run(&["--tools", "read_file,skill"]);
    assert!(opened.iter().any(|p| p.ends_with("homeskill/SKILL.md")) && opened.iter().any(|p| p.ends_with("skills.json")), "{opened:?}");
    assert_eq!(offered, ["read_file", "skill"]);
    for name in ["homeskill", "envskill", "listedskill"] {
        assert!(w.model.description("skill").contains(&format!("- {name}: The {name} skill.")), "{name}");
    }
    assert!(!run(&["--tools", "skill_search"]).0.is_empty());

    // a list that names no skill tool (a spoken question's): not one of them is opened, not even the folders
    let (opened, offered) = run(&["--tools", "read_file"]);
    assert_eq!(opened, Vec::<PathBuf>::new());
    assert_eq!(offered, ["read_file"]);
    let (opened, _) = run(&["--tools", "read_file,list_dir,vault_search,crypto_identify,skills,Skill"]);
    assert_eq!(opened, Vec::<PathBuf>::new());
    assert_eq!(run(&["--no-tools"]).0, Vec::<PathBuf>::new());
    // nor when the operator's policy denies the three tools
    w.write("home/.sarina/policy.json", r#"{"denyTools":["skill","skill_section","skill_search"]}"#);
    let (opened, offered) = run(&[]);
    assert_eq!(opened, Vec::<PathBuf>::new());
    assert!(!offered.contains(&"skill".to_owned()) && offered.contains(&"read_file".to_owned()));
    std::fs::remove_file(w.top.join("home/.sarina/policy.json")).unwrap();

    // the operator's own `skill run` reads them whatever the list says
    watch.seen();
    w.model.script(vec![says("ok")]);
    let out = w.run(&["skill", "run", "--tools", "read_file", "envskill", "this"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(watch.seen().iter().any(|p| p.ends_with("envskill/SKILL.md")));
    let asked = w.model.asked();
    assert!(asked[0]["messages"].to_string().contains("Do the envskill thing with this."));
}

#[test]
fn the_skill_tool_lists_a_skill_only_when_what_it_needs_is_registered() {
    let w = World::new("needs");
    two_servers(&w);
    for (name, more) in [
        ("plain", ""),
        ("wants-read", "needs: [read_file]\n"),
        ("wants-shell", "needs: [bash]\n"),
        ("wants-write", "needs:\n- write_file\n- read_file\n"),
        ("wants-agent", "needs: agent\n"),
        ("wants-quantum", "needs: [quantum_sim]\n"),
        ("wants-two", "needs: [read_file, quantum_sim]\n"),
        ("wants-nothing-real", "needs: [no_such_tool]\n"),
        ("wants-server", "needs: [mcp__one__echo]\n"),
        ("wants-none", "needs: []\n"),
    ] {
        w.write(&format!("home/.sarina/skills/{name}/SKILL.md"), &skill(name, more));
    }
    w.write("home/.sarina/skills/operators/SKILL.md", &skill("operators", "needs: [quantum_sim]\n").replace("model_invocable: true\n", ""));
    // the made-up skills the tool lists, in the catalog's order
    let listed = |args: &[&str], more: &[(&str, &str)]| {
        reset_servers(&w);
        w.model.script(vec![says("ok")]);
        w.chat(args, more);
        let d = w.model.description("skill");
        let mut names: Vec<String> = d
            .lines()
            .filter_map(|l| l.strip_prefix("- ")?.split_once(": The ").map(|(n, _)| n.to_owned()))
            .filter(|n| n.starts_with("wants-") || n == "plain")
            .collect();
        names.sort();
        names
    };

    // no list, no optional set: a skill is hidden only when a tool it needs does not exist in this session. The shell
    // and write tools exist though this run may not use them (no --allow-shell, no --allow-write)
    assert_eq!(listed(&[], &[]), ["plain", "wants-agent", "wants-none", "wants-read", "wants-server", "wants-shell", "wants-write"]);
    // the quantum set switched on: its skills appear
    assert_eq!(
        listed(&[], &[("SARINA_QUANTUM", "on")]),
        ["plain", "wants-agent", "wants-none", "wants-quantum", "wants-read", "wants-server", "wants-shell", "wants-two", "wants-write"]
    );
    // a tool list is the session's whole set: what it leaves out does not exist here
    assert_eq!(listed(&["--tools", "skill,read_file"], &[("SARINA_QUANTUM", "on")]), ["plain", "wants-none", "wants-read"]);
    assert_eq!(
        listed(&["--tools", "skill,read_file,quantum_sim,mcp__one__echo"], &[("SARINA_QUANTUM", "on")]),
        ["plain", "wants-none", "wants-quantum", "wants-read", "wants-server", "wants-two"]
    );
    // a name on the list that is not registered grants nothing
    assert_eq!(listed(&["--tools", "skill,read_file,quantum_sim"], &[]), ["plain", "wants-none", "wants-read"]);
    // a server that is not there: its skill is hidden
    std::fs::remove_file(w.top.join("home/.sarina/mcp.json")).unwrap();
    assert_eq!(listed(&[], &[]), ["plain", "wants-agent", "wants-none", "wants-read", "wants-shell", "wants-write"]);
    // the operator's policy denies a tool: the skills that need it are hidden
    w.write("home/.sarina/policy.json", r#"{"denyTools":["read_file"]}"#);
    assert_eq!(listed(&[], &[]), ["plain", "wants-agent", "wants-none", "wants-shell"]);
    std::fs::remove_file(w.top.join("home/.sarina/policy.json")).unwrap();

    // a hidden skill is not run for the model either: it is told what there is
    w.model.script(vec![calls("skill", json!({"name": "wants-quantum"})), calls("skill", json!({"name": "wants-read"})), says("done")]);
    w.chat(&[], &[]);
    let asked = w.model.asked();
    assert_eq!(asked.len(), 3);
    let last = |r: &Value| last_result(r)["content"].as_str().unwrap().to_owned();
    assert!(last(&asked[1]).contains("no skill named \"wants-quantum\" is available to you"), "{}", last(&asked[1]));
    assert!(!last(&asked[1]).contains("operators") && last(&asked[1]).contains("wants-read"));
    assert!(last(&asked[2]).contains("Do the wants-read thing with ."), "{}", last(&asked[2]));

    // the operator still runs any skill by name: `needs` only decides what the model is shown
    for name in ["wants-quantum", "operators"] {
        w.model.script(vec![says("ok")]);
        let out = w.run(&["skill", "run", name, "now"], &[]);
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(w.model.asked()[0]["messages"].to_string().contains(&format!("Do the {name} thing with now.")));
    }
}

#[test]
fn the_packaged_skills_name_the_tools_they_are_pointless_without() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/skills");
    let mut got: Vec<(String, Vec<String>)> = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap() {
        let name = e.unwrap().file_name().to_str().unwrap().to_owned();
        let sk = sarina::skills::parse::parse(&std::fs::read(dir.join(&name).join("SKILL.md")).unwrap(), &name).unwrap();
        assert_eq!(sk.name, name);
        // a tool a skill needs is one it may use, and one that exists
        for t in &sk.needs {
            assert!(sarina::tools::defs::definition(t).is_some(), "{name}: no tool named {t}");
            assert!(!sk.has_allowed || sk.allowed_tools.contains(t), "{name}: needs {t} but may not use it");
        }
        got.push((name, sk.needs));
    }
    got.sort();
    let want = [
        ("cryptography", vec!["crypto_identify"]),
        ("desktop-fix", vec!["system_status"]),
        ("ecosystem-troubleshoot", vec![]),
        ("ios-app-builder", vec![]),
        ("labyrinth-engineer", vec![]),
        ("quantum-tutor", vec!["quantum_sim"]),
        ("security-advisor", vec!["system_status"]),
        ("security-audit", vec![]),
        ("static-analysis", vec![]),
        ("steganography", vec!["stego_inspect"]),
        ("trachtenberg", vec!["trachtenberg"]),
    ];
    let want: Vec<(String, Vec<String>)> = want.iter().map(|(n, t)| (n.to_string(), t.iter().map(|x| x.to_string()).collect())).collect();
    assert_eq!(got, want);
}

/// The packaged skills themselves in a conversation (the folder named in SARINA_SKILLS_DIR, which comes before the
/// installed package's): with no optional tool set on, the model is shown only the skills whose tools exist, and the
/// long ones among the others are not read or searched for it either.
#[test]
fn the_packaged_skills_are_shown_only_with_their_tools() {
    let w = World::new("packaged");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/skills").canonicalize().unwrap();
    let packaged: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_str().unwrap().to_owned()).collect();
    assert_eq!(packaged.len(), 11);
    let with = |more: &[(&'static str, &'static str)]| -> Vec<(&'static str, &str)> {
        [("SARINA_SKILLS_DIR", dir.to_str().unwrap())].into_iter().chain(more.iter().copied()).collect()
    };
    // the packaged skills the `skill` tool lists, and the long skills the section tools name
    let shown = |more: &[(&'static str, &'static str)]| {
        w.model.script(vec![says("ok")]);
        w.chat(&[], &with(more));
        let d = w.model.description("skill");
        let mut names: Vec<String> = d
            .lines()
            .filter_map(|l| l.strip_prefix("- ")?.split_once(": ").map(|(n, _)| n.to_owned()))
            .filter(|n| packaged.contains(n))
            .collect();
        names.sort();
        let long = w.model.description("skill_section");
        (names, long.rsplit_once("Long skills: ").unwrap().1.to_owned())
    };
    // static-analysis is the operator's alone (model_invocable: false): the model is never shown it
    let always = ["ecosystem-troubleshoot", "ios-app-builder", "labyrinth-engineer", "security-audit"];
    let sorted = |more: &[&str]| {
        let mut all: Vec<String> = always.iter().chain(more).map(|n| n.to_string()).collect();
        all.sort();
        all
    };

    // nothing switched on: six of the ten the model may invoke are pointless and are not shown
    let (names, long) = shown(&[]);
    assert_eq!(names, sorted(&[]));
    assert!(!long.contains("cryptography") && !long.contains("steganography"), "{long}");
    // each set brings its own
    let (names, long) = shown(&[("SARINA_CRYPTO", "on")]);
    assert_eq!(names, sorted(&["cryptography", "steganography"]));
    assert!(long.contains("cryptography") && long.contains("steganography"), "{long}");
    assert_eq!(shown(&[("SARINA_MATH", "on")]).0, sorted(&["trachtenberg"]));
    assert_eq!(shown(&[("SARINA_QUANTUM", "on")]).0, sorted(&["quantum-tutor"]));
    assert_eq!(shown(&[("SARINA_SYSTEM", "on")]).0, sorted(&["desktop-fix", "security-advisor"]));
    let all = [("SARINA_CRYPTO", "on"), ("SARINA_MATH", "on"), ("SARINA_QUANTUM", "on"), ("SARINA_SYSTEM", "on")];
    assert_eq!(shown(&all).0.len(), 10);

    // the model asks the section tools for a long skill it is not shown, without naming it and by name
    let asks = |more: &[(&'static str, &'static str)]| {
        w.model.script(vec![
            calls("skill_search", json!({"query": "caesar cipher shift"})),
            calls("skill_section", json!({"skill": "cryptography", "section": "1"})),
            says("done"),
        ]);
        w.chat(&[], &with(more));
        let asked = w.model.asked();
        // the second and third requests end with the two results (after a failed call the agent may ask once more)
        assert!(asked.len() >= 3, "{}", asked.len());
        (last_result(&asked[1]), last_result(&asked[2]))
    };
    let (found, section) = asks(&[("SARINA_CRYPTO", "on")]);
    assert!(found["content"].as_str().unwrap().contains("--- cryptography, section "), "{found}");
    assert_eq!(section["ok"], true, "{section}");
    assert!(section["content"].as_str().unwrap().starts_with("cryptography, section 1 of 10: "), "{section}");
    let (found, section) = asks(&[]);
    assert_eq!(found["ok"], true, "{found}");
    assert!(!found["content"].as_str().unwrap().contains("--- cryptography, section "), "{found}");
    assert!(!found["content"].as_str().unwrap().contains("--- steganography, section "), "{found}");
    assert_eq!(section["ok"], false, "{section}");
    assert!(section["content"].as_str().unwrap().starts_with("no long skill named \"cryptography\" that you may read"), "{section}");

    // the operator's own run opens it whatever is switched on
    w.model.script(vec![calls("skill_section", json!({"skill": "cryptography", "section": "1"})), says("done")]);
    let out = w.run(&["skill", "run", "cryptography", "what is a caesar cipher"], &with(&[]));
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let section = last_result(&w.model.asked()[1]);
    assert_eq!(section["ok"], true, "{section}");
}

/// The watch itself: it reports a file that was read and a folder that was listed, and nothing when nothing was.
#[test]
fn the_watch_sees_an_open() {
    let top = std::env::temp_dir().join(format!("sarina-lazy-watch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(top.join("a"), "x").unwrap();
    let watch = Watch::new(std::slice::from_ref(&top));
    assert_eq!(watch.seen(), Vec::<PathBuf>::new());
    let _ = std::fs::read(Path::new(&top).join("a")).unwrap();
    assert_eq!(watch.seen(), [top.join("a")]);
    let _ = std::fs::read_dir(&top).unwrap().count();
    assert_eq!(watch.seen(), std::slice::from_ref(&top));
    let _ = std::fs::remove_dir_all(&top);
}

// ---- SARINA_TOOLSETS (tools::sets): the command's side; the loop's is tests/toolsets.rs

/// The tools and the system message of each request a run made, as text.
fn requests_shape(w: &World) -> Vec<(Value, Value)> {
    w.model.asked().iter().map(|r| (r["tools"].clone(), r["messages"][0].clone())).collect()
}

#[test]
fn toolsets_all_is_what_no_setting_is() {
    let w = World::new("toolsets-all");
    two_servers(&w);
    let line = ["chat", "--allow-write", "decode this base64 aGVsbG8gdGhlcmU= and multiply 3 x 4"];
    let env = [("SARINA_CRYPTO", "auto"), ("SARINA_MATH", "auto"), ("SARINA_SYSTEM", "on")];
    let shape = |more: &[(&str, &str)]| {
        reset_servers(&w);
        w.model.script(vec![calls("load_tools", json!({"set": "memory"})), says("ok")]);
        let all: Vec<(&str, &str)> = env.iter().chain(more).copied().collect();
        let out = w.run(&line, &all);
        assert_eq!(out.status.code(), Some(0), "{more:?}: {}", String::from_utf8_lossy(&out.stderr));
        (requests_shape(&w), started(&w))
    };
    let unset = shape(&[]);
    assert_eq!(shape(&[("SARINA_TOOLSETS", "all")]), unset);
    assert_eq!(shape(&[("SARINA_TOOLSETS", "")]), unset);
    // every set, both servers, no load_tools (a call of it is an unknown tool)
    let names: Vec<String> = unset.0[0].0.as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect();
    for t in ["todo_write", "memory_add", "system_status", "crypto_identify", "trachtenberg", "mcp__one__echo", "mcp__two__echo"] {
        assert!(names.contains(&t.to_owned()), "{t}: {names:?}");
    }
    assert!(!names.contains(&"load_tools".to_owned()), "{names:?}");
    assert_eq!(unset.1, [true, true]);
    assert!(last_result(&w.model.asked()[1])["content"].as_str().unwrap().starts_with("unknown tool"));
}

#[test]
fn toolsets_takes_all_or_auto_only() {
    let w = World::new("toolsets-usage");
    for bad in ["AUTO", "on", "none", " auto", "all,auto"] {
        for line in [&["chat", "hello"][..], &["resume", "0123456789abcdef0123456789abcdef", "hello"]] {
            w.model.script(vec![says("ok")]);
            let out = w.run(line, &[("SARINA_TOOLSETS", bad)]);
            let err = String::from_utf8_lossy(&out.stderr);
            if line[0] == "chat" {
                assert_eq!(out.status.code(), Some(2), "{bad:?}: {err}");
                assert!(err.contains("SARINA_TOOLSETS must be all or auto"), "{bad:?}: {err}");
            }
            assert!(w.model.asked().is_empty(), "{bad:?}: nothing is asked");
        }
    }
}

#[test]
fn toolsets_auto_on_the_command_line() {
    let w = World::new("toolsets-auto");
    let auto = [("SARINA_TOOLSETS", "auto"), ("SARINA_CRYPTO", "auto"), ("SARINA_MATH", "auto")];
    let run = |line: &[&str], more: &[(&str, &str)]| {
        w.model.script(vec![says("ok")]);
        let env: Vec<(&str, &str)> = auto.iter().chain(more).copied().collect();
        let out = w.run(line, &env);
        assert_eq!(out.status.code(), Some(0), "{line:?}: {}", String::from_utf8_lossy(&out.stderr));
        w.model.offered()
    };
    // a plain question: the core and load_tools
    assert_eq!(
        run(&["chat", "hello there"], &[]),
        ["read_file", "list_dir", "glob_search", "grep_search", "git_read", "TaskOutput", "enter_plan_mode", "load_tools"]
    );
    // a spoken question's tool list: what the list names and load_tools, which lists only the sets the list holds
    let list = "read_file,list_dir,vault_search,crypto_identify,crypto_decode,stego_inspect,trachtenberg";
    assert_eq!(run(&["chat", "--tools", list, "how is the weather"], &[]), ["read_file", "list_dir", "load_tools"]);
    let d = w.model.description("load_tools");
    assert!(d.contains("\n- crypto: ") && d.contains("\n- stego: ") && d.contains("\n- math: "), "{d}");
    assert!(!d.contains("- memory") && !d.contains("- vault"), "{d}");
    // the rules judge the question, not a flag's value, and what was said over the notes the voice program put first
    assert_eq!(
        run(&["chat", "--tools", list, "--append-system-prompt", "You decode hashes and multiply 12 x 4.", "how is the weather"], &[]),
        ["read_file", "list_dir", "load_tools"]
    );
    let noted = "Status: build 0123456789abcdef0123456789abcdef, token refreshed.\n\nWhat they said: how is the weather";
    assert_eq!(run(&["chat", "--tools", list, noted], &[("SARINA_SAID", "how is the weather")]), ["read_file", "list_dir", "load_tools"]);
    assert_eq!(
        run(&["chat", "--tools", list, "hello"], &[("SARINA_SAID", "decode this base64 please")]),
        ["read_file", "list_dir", "crypto_identify", "crypto_decode", "stego_inspect", "load_tools"]
    );
    // an explicit off is no set at all
    assert_eq!(run(&["chat", "--tools", list, "decode this base64"], &[("SARINA_CRYPTO", "off")]), ["read_file", "list_dir", "load_tools"]);
    assert!(!w.model.description("load_tools").contains("- crypto"));
}

#[test]
fn toolsets_auto_starts_an_mcp_server_only_when_its_set_is_loaded() {
    let w = World::new("toolsets-mcp");
    two_servers(&w);
    // the operator's definition of "one" has a description: its line in load_tools, cleaned and cut
    let server = |name: &str, description: &str| json!({"command": w.path("fake-mcp"), "args": [w.path(&format!("srv/{name}"))], "description": description});
    let long = format!("Echoes\u{7} text\nback. {}", "x".repeat(200));
    w.write("home/.sarina/mcp.json", &json!({"mcpServers": {"one": server("one", &long), "two": server("two", "")}}).to_string());
    let auto = [("SARINA_TOOLSETS", "auto")];
    // a plain question: neither server starts, both sets are listed
    reset_servers(&w);
    w.model.script(vec![says("ok")]);
    w.chat(&[], &auto);
    assert_eq!(started(&w), [false, false]);
    assert!(w.model.offered().iter().all(|n| !n.starts_with("mcp")), "{:?}", w.model.offered());
    let d = w.model.description("load_tools");
    let line = d.lines().find(|l| l.starts_with("- mcp__one: ")).unwrap_or_else(|| panic!("{d}"));
    assert!(line.starts_with("- mcp__one: Echoes text back. xxx") && line.ends_with("...") && line.len() < 130, "{line:?}");
    assert!(d.contains("\n- mcp__two: the tools of the MCP server \"two\""), "{d}");
    // a call of its tool before the set is loaded starts nothing and says how to load it
    reset_servers(&w);
    w.model.script(vec![
        calls("mcp__one__echo", json!({})),
        calls("mcp_read_resource", json!({"server": "two", "uri": "file:///x"})),
        calls("load_tools", json!({"set": "mcp__one"})),
        calls("mcp__one__echo", json!({})),
        calls("mcp_list_resources", json!({})),
        says("done"),
    ]);
    w.chat(&[], &auto);
    let asked = w.model.asked();
    assert_eq!(asked.len(), 6);
    let r = last_result(&asked[1]);
    assert!(r["content"].as_str().unwrap().contains("Call load_tools with set \"mcp__one\""), "{r}");
    assert!(last_result(&asked[2])["content"].as_str().unwrap().starts_with("unknown tool"));
    let r = last_result(&asked[3]);
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["content"].as_str().unwrap().contains("mcp__one__echo"), "{r}");
    let names = |n: usize| -> Vec<String> {
        asked[n]["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect()
    };
    assert!(names(3).contains(&"mcp__one__echo".to_owned()) && names(3).contains(&"mcp_list_resources".to_owned()), "{:?}", names(3));
    assert!(!names(3).iter().any(|n| n.starts_with("mcp__two")));
    assert_eq!(last_result(&asked[4])["content"], "echoed");
    // the resource tools reach only the server that was started
    assert_eq!(started(&w), [true, false]);
    assert!(!w.top.join("srv/two/requests").exists());
    // a skill that needs a server's tool is listed on `auto` although the server is not started yet (its set exists)
    w.write("home/.sarina/skills/echoer/SKILL.md", &skill("echoer", "needs: [mcp__one__echo]\n"));
    w.write("home/.sarina/skills/ghost/SKILL.md", &skill("ghost", "needs: [mcp__three__echo]\n"));
    reset_servers(&w);
    w.model.script(vec![calls("load_tools", json!({"set": "skills"})), says("ok")]);
    w.chat(&[], &auto);
    let asked = w.model.asked();
    let skill_tool = asked[1]["tools"].as_array().unwrap().iter().find(|t| t["function"]["name"] == "skill").cloned().unwrap();
    let text = skill_tool["function"]["description"].as_str().unwrap();
    assert!(text.contains("echoer") && !text.contains("ghost"), "{text}");
    assert_eq!(started(&w), [false, false]);
    // a set denied by the policy: no line, never started
    w.write("home/.sarina/policy.json", r#"{"denyToolPrefixes":["mcp__one__"],"denyTools":["mcp_list_resources","mcp_read_resource"]}"#);
    reset_servers(&w);
    w.model.script(vec![calls("load_tools", json!({"set": "mcp__one"})), says("ok")]);
    w.chat(&[], &auto);
    assert!(!w.model.description("load_tools").contains("mcp__one"));
    assert_eq!(last_result(&w.model.asked()[1])["ok"], false);
    assert_eq!(started(&w), [false, false]);
}

/// A stand-in Norn at `<world>/run/norn/norn.sock` (the made-up runtime folder; never the real one): each connection on
/// its own thread; `mode` says what it answers: "yes" (P(yes) 1 for every set asked), "memory" (1 for memory, 0 for the
/// rest), "slow" (yes after 3 seconds), "garbage" (a line that is not JSON) or "close" (no answer). It counts the
/// connections.
fn norn(w: &World, mode: Arc<Mutex<&'static str>>) -> Arc<std::sync::atomic::AtomicUsize> {
    let dir = w.top.join("run/norn");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ln = std::os::unix::net::UnixListener::bind(dir.join("norn.sock")).unwrap();
    let conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = conns.clone();
    std::thread::spawn(move || {
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mode = *mode.lock().unwrap();
            std::thread::spawn(move || {
                c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut line = String::new();
                let _ = BufReader::new(c.try_clone().unwrap()).read_line(&mut line);
                let req: Value = serde_json::from_str(line.trim_end()).unwrap_or(Value::Null);
                let sets: Vec<String> = req["questions"].as_object().map(|q| q.keys().cloned().collect()).unwrap_or_default();
                let answer = |yes: &dyn Fn(&str) -> f64| {
                    let a: serde_json::Map<String, Value> =
                        sets.iter().map(|s| (s.clone(), json!({"type": "noul", "noul": yes(s)}))).collect();
                    format!("{}\n", json!({"answers": a}))
                };
                let text = match mode {
                    "yes" => answer(&|_| 1.0),
                    "memory" => answer(&|s| if s == "memory" { 1.0 } else { 0.0 }),
                    "slow" => {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        answer(&|_| 1.0)
                    }
                    "garbage" => "yes, all of them\n".to_owned(),
                    _ => String::new(),
                };
                let _ = c.write_all(text.as_bytes());
            });
        }
    });
    conns
}

#[test]
fn toolsets_auto_asks_norn_quietly_and_all_never_does() {
    let w = World::new("toolsets-norn");
    let mode = Arc::new(Mutex::new("yes"));
    let conns = norn(&w, mode.clone());
    let n = || conns.load(std::sync::atomic::Ordering::SeqCst);
    // unset and `all`: no connection, whatever Norn would say
    for more in [&[][..], &[("SARINA_TOOLSETS", "all")]] {
        w.model.script(vec![says("ok")]);
        let out = w.chat(&["--allow-write"], more);
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!w.model.offered().contains(&"load_tools".to_owned()));
    }
    assert_eq!(n(), 0);
    // `auto`: Norn's yes loads the set, and nothing is written on standard error
    *mode.lock().unwrap() = "memory";
    w.model.script(vec![says("ok")]);
    let out = w.chat(&["--allow-write"], &[("SARINA_TOOLSETS", "auto")]);
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(w.model.offered().contains(&"memory_add".to_owned()), "{:?}", w.model.offered());
    assert_eq!(n(), 1);
    // no answer in time, an answer that is not one, a closed connection: the core, exit 0, nothing on standard error
    for bad in ["slow", "garbage", "close"] {
        *mode.lock().unwrap() = bad;
        w.model.script(vec![says("ok")]);
        let start = std::time::Instant::now();
        let out = w.chat(&["--allow-write"], &[("SARINA_TOOLSETS", "auto")]);
        assert!(start.elapsed() < std::time::Duration::from_millis(2500), "{bad}: {:?}", start.elapsed());
        assert!(out.stderr.is_empty(), "{bad}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!w.model.offered().contains(&"memory_add".to_owned()), "{bad}: {:?}", w.model.offered());
        assert!(w.model.offered().contains(&"load_tools".to_owned()), "{bad}");
    }
    assert_eq!(n(), 4);
}
