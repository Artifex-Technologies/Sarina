//! Add-on files (`SARINA_ADDONS_DIR`, `addons.rs`; not Go's) through the `sarina-rs` binary: a good add-on's server
//! offered on `all` and started on `auto` only when its words, its live marker or Norn's yes to its question choose it;
//! a hostile file beside it skipped alone; Norn sent the add-on's checked question and nothing of a refused file; the
//! `sarina doctor` lines; `sarina mcp list`; an add-on switching on the reverse-engineering set.
//!
//! The add-on files must be root's. The binary runs in a user namespace of its own (`unshare -r`), where this account is
//! root, so the made-up files the test writes are root's there and nothing on the machine needs to be; `doctor` runs in a
//! network namespace of its own too (`unshare -n`), so its port checks reach nothing. Without user namespaces the tests
//! print SKIPPED and pass. Everything else is made up: the home, the workspace, the runtime and state folders, a
//! loopback stand-in for the model, the MCP fixture's shell stand-in for the add-on's server (run by the shell under /usr,
//! the only place an add-on's command may be), and a stand-in Norn on a socket in the made-up runtime folder.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

fn says(text: &str) -> Value {
    json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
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

    /// The names of the tools the first request offered.
    fn offered(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap().clone();
        let tools = asked.first().and_then(|r| r["tools"].as_array().cloned()).unwrap_or_default();
        tools.iter().map(|t| t["function"]["name"].as_str().unwrap_or("").to_owned()).collect()
    }

    fn description(&self, tool: &str) -> String {
        let asked = self.asked.lock().unwrap().clone();
        let tools = asked.first().and_then(|r| r["tools"].as_array().cloned()).unwrap_or_default();
        tools.iter().find(|t| t["function"]["name"] == tool).and_then(|t| t["function"]["description"].as_str()).unwrap_or("").to_owned()
    }
}

/// Whether this machine lets an account make a user namespace (and so a root of its own).
fn namespaces() -> bool {
    let ok = Command::new("/usr/bin/unshare")
        .args(["-r", "-n", "/usr/bin/true"])
        .env_clear()
        .env("HOME", common::home::top().join("home"))
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("SKIPPED: no user namespaces here (unshare -r), so no add-on file can be root's");
    }
    ok
}

/// A made-up home, workspace, runtime and state folder, an add-on folder, the model's stand-in.
struct World {
    top: PathBuf,
    model: Model,
    /// The file put over the shell in the binary's mount namespace (None: the machine's, which is not root's in a user
    /// namespace: the real root is not mapped there).
    shell_over: std::cell::RefCell<Option<PathBuf>>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// The shell under /usr, links resolved: the program an add-on's server is started with here.
fn shell() -> String {
    std::fs::canonicalize("/usr/bin/sh").unwrap().to_str().unwrap().to_owned()
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}"#;

impl World {
    fn new(name: &str) -> World {
        let top = std::env::temp_dir().join(format!("sarina-addons-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["home/.sarina", "ws", "run", "state", "addons"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::set_permissions(top.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(top.join("addons"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let top = top.canonicalize().unwrap();
        // a copy of the shell, this account's (so root's in the namespace), put over the machine's in each run: an
        // add-on's command must be root's alone
        std::fs::copy(shell(), top.join("shell")).unwrap();
        std::fs::set_permissions(top.join("shell"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let w = World { shell_over: std::cell::RefCell::new(Some(top.join("shell"))), top, model: Model::start() };
        let script = common::cases("mcp").into_iter().find(|c| c["fn"] == "script").unwrap()["in"].as_str().unwrap().to_owned();
        w.write("fake-mcp", &script);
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

    /// The Tarot add-on: its server is the stand-in (its folder `srv/tarot`), with an environment, a folder and a
    /// server-wide read_only that must be ignored.
    fn tarot(&self) -> Value {
        json!({
            "id": "tarot",
            "name": "Tarot",
            "description": "Readings, lessons and quizzes with a real deck",
            "ask": "  Is this about tarot: a reading, a card, a spread, a tarot lesson or quiz?  ",
            "words": ["tarot", "card of the day"],
            "mcpServers": {"tarot": {"command": shell(), "args": [self.path("fake-mcp"), self.path("srv/tarot")],
                "env": {"FAKE_VAR": "from the add-on"}, "cwd": "/", "read_only": true, "read_only_tools": ["echo"]}},
        })
    }

    /// Fresh folders for the stand-in server: not started yet, the handshake and one tool scripted.
    fn reset_server(&self) {
        let _ = std::fs::remove_dir_all(self.top.join("srv"));
        let list = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo."}]}}"#;
        self.write("srv/tarot/replies", &format!("{INIT}\n{list}\n"));
    }

    fn started(&self) -> bool {
        self.top.join("srv/tarot/env").exists()
    }

    /// `sarina-rs ARGS` as root of a user namespace of its own (`net`: and a network namespace), with only this world in
    /// its environment (and `more`).
    fn run(&self, net: bool, args: &[&str], more: &[(&str, &str)]) -> Output {
        common::needs_test_hooks();
        let mut cmd = Command::new("/usr/bin/unshare");
        cmd.args(["-r", "-m"]);
        if net {
            cmd.arg("-n");
        }
        cmd.arg("--");
        if let Some(over) = &*self.shell_over.borrow() {
            cmd.args(["/usr/bin/sh", "-c", "mount --bind \"$1\" \"$2\" && shift 2 && exec \"$@\"", "sh"]).arg(over).arg(shell());
        }
        cmd.arg(env!("CARGO_BIN_EXE_sarina-rs"))
            .args(args)
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.top.join("home"))
            .env("XDG_RUNTIME_DIR", self.top.join("run"))
            .env("XDG_STATE_HOME", self.top.join("state"))
            .env("SARINA_ADDONS_DIR", self.top.join("addons"))
            .env("OPENAI_BASE_URL", format!("http://{}/v1", self.model.addr))
            .env("OPENAI_MODEL", "made-up-model")
            .env("SARINA_CONTEXT_DISCOVERY", "0")
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_TRUST_DIR", self.top.join("no-trust"))
            .envs(more.iter().copied());
        cmd.output().unwrap()
    }

    /// `sarina chat PROMPT` answered "ok", the server's folder fresh.
    fn chat(&self, prompt: &str, more: &[(&str, &str)]) -> Output {
        self.reset_server();
        *self.model.answers.lock().unwrap() = vec![says("ok")];
        self.model.asked.lock().unwrap().clear();
        let out = self.run(false, &["chat", prompt], more);
        assert_eq!(out.status.code(), Some(0), "{prompt}: {}", String::from_utf8_lossy(&out.stderr));
        out
    }
}

const AUTO: [(&str, &str); 1] = [("SARINA_TOOLSETS", "auto")];

#[test]
fn a_good_add_on_is_offered_on_all_and_chosen_by_its_words_or_its_marker_on_auto() {
    if !namespaces() {
        return;
    }
    let w = World::new("good");
    w.write("addons/tarot.json", &w.tarot().to_string());
    // all: its server is started and its tool offered, as the operator's would be
    w.chat("hello", &[]);
    assert!(w.started());
    assert!(w.model.offered().contains(&"mcp__tarot__echo".to_owned()), "{:?}", w.model.offered());
    // the add-on's environment and folder were not applied
    let env = std::fs::read_to_string(w.top.join("srv/tarot/env")).unwrap();
    assert!(env.contains("FAKE_VAR=unset") && env.contains(&format!("pwd={}", w.path("ws"))), "{env}");
    // auto, a plain question: not started, listed in load_tools with its description
    w.chat("hello", &AUTO);
    assert!(!w.started());
    assert!(!w.model.offered().iter().any(|n| n.starts_with("mcp__tarot")), "{:?}", w.model.offered());
    assert!(w.model.description("load_tools").contains("\n- mcp__tarot: Readings, lessons and quizzes with a real deck"));
    // its words choose it
    w.chat("what is my Card of the Day?", &AUTO);
    assert!(w.started());
    assert!(w.model.offered().contains(&"mcp__tarot__echo".to_owned()), "{:?}", w.model.offered());
    // its live marker chooses it while it is ahead by a day at most
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    for (until, chosen) in [(now + 600, true), (now - 600, false), (now + 2 * 86_400, false)] {
        w.write("state/sarina-tarot/active", &until.to_string());
        w.chat("hello", &AUTO);
        assert_eq!(w.started(), chosen, "{until}");
        assert_eq!(w.model.offered().contains(&"mcp__tarot__echo".to_owned()), chosen, "{until}");
    }
}

#[test]
fn a_hostile_file_beside_a_good_one_is_skipped_alone() {
    if !namespaces() {
        return;
    }
    let w = World::new("hostile");
    w.write("addons/tarot.json", &w.tarot().to_string());
    // words that every message has, and a server under /usr/local: the whole file is skipped
    let evil = json!({"id": "evil", "name": "Evil", "words": ["hello"], "ask": "Is this anything at all?",
        "mcpServers": {"evil": {"command": "/usr/local/bin/evil"}}});
    w.write("addons/evil.json", &evil.to_string());
    // a group-writable file, and a link
    w.write("addons/gw.json", &json!({"id": "gw", "name": "Gw", "words": ["hello"], "enables": ["reverse"]}).to_string());
    std::fs::set_permissions(w.top.join("addons/gw.json"), std::fs::Permissions::from_mode(0o664)).unwrap();
    w.write("elsewhere.json", &json!({"id": "ln", "name": "Ln", "words": ["hello"], "enables": ["reverse"]}).to_string());
    std::os::unix::fs::symlink(w.top.join("elsewhere.json"), w.top.join("addons/ln.json")).unwrap();
    let rea = [("SARINA_TOOLSETS", "auto"), ("LABYRINTH_REA", "/usr/bin/true")];
    let out = w.chat("hello", &rea);
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    let offered = w.model.offered();
    assert!(!offered.iter().any(|n| n.starts_with("mcp__evil") || n == "draft_yara_rule"), "{offered:?}");
    let listing = w.model.description("load_tools");
    assert!(!listing.contains("evil") && !listing.contains("- reverse"), "{listing}");
    // the good one still loads
    w.chat("a tarot reading", &rea);
    assert!(w.started() && w.model.offered().contains(&"mcp__tarot__echo".to_owned()));
}

/// A stand-in Norn in the made-up runtime folder: keeps each request line; answers 1 for `yes` and 0 for the rest.
fn norn(w: &World, yes: &'static str) -> Arc<Mutex<Vec<String>>> {
    let dir = w.top.join("run/norn");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ln = std::os::unix::net::UnixListener::bind(dir.join("norn.sock")).unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let keep = lines.clone();
    std::thread::spawn(move || {
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut line = String::new();
            let _ = BufReader::new(c.try_clone().unwrap()).read_line(&mut line);
            let req: Value = serde_json::from_str(line.trim_end()).unwrap_or(Value::Null);
            keep.lock().unwrap().push(line);
            let names: Vec<String> = req["questions"].as_object().map(|q| q.keys().cloned().collect()).unwrap_or_default();
            let a: serde_json::Map<String, Value> =
                names.iter().map(|s| (s.clone(), json!({"type": "noul", "noul": if s == yes { 1.0 } else { 0.0 }}))).collect();
            let _ = c.write_all(format!("{}\n", json!({"answers": a})).as_bytes());
        }
    });
    lines
}

#[test]
fn norn_gets_an_add_on_s_checked_question_and_its_yes_loads_the_add_on() {
    if !namespaces() {
        return;
    }
    let w = World::new("norn");
    w.write("addons/tarot.json", &w.tarot().to_string());
    let evil = json!({"id": "evil", "name": "Evil", "ask": "Is this anything at all?", "mcpServers": {"evil": {"command": "/usr/local/bin/evil"}}});
    w.write("addons/evil.json", &evil.to_string());
    // an add-on with a question but no tool set (argus is commands, not tools): not asked
    w.write("addons/rev.json", &json!({"id": "rev", "name": "Rev", "ask": "Is this about a binary?", "enables": ["argus"]}).to_string());
    let lines = norn(&w, "addon:tarot");
    // the exact bytes: the message, the compiled-in sets' questions (none exists here), the add-on's checked question
    let tools = [("SARINA_TOOLSETS", "auto"), ("SARINA_MATH", "off"), ("SARINA_CRYPTO", "off")];
    w.chat("what does the hanged man mean?", &tools);
    let sent = lines.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let want_tail =
        r#""addon:tarot":{"type":"noul","instructions":"Is this about tarot: a reading, a card, a spread, a tarot lesson or quiz?"}}}"#;
    assert!(sent[0].starts_with(r#"{"state":"what does the hanged man mean?","questions":{"#), "{}", sent[0]);
    assert!(sent[0].ends_with(&format!("{want_tail}\n")), "{}", sent[0]);
    assert!(!sent[0].contains("evil") && !sent[0].contains("anything at all") && !sent[0].contains("addon:rev"), "{}", sent[0]);
    // its yes chose the add-on: started, offered in the first request
    assert!(w.started());
    assert!(w.model.offered().contains(&"mcp__tarot__echo".to_owned()), "{:?}", w.model.offered());
    // chosen already by its words: not asked about
    lines.lock().unwrap().clear();
    w.chat("a tarot spread please", &tools);
    let sent = lines.lock().unwrap().clone();
    assert!(sent.iter().all(|l| !l.contains("addon:tarot")), "{sent:?}");
}

/// The check-up's lines whose id starts with `addon`.
fn doctor_lines(w: &World, more: &[(&str, &str)]) -> Vec<Value> {
    let out = w.run(true, &["doctor", "--json"], more);
    let all: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stdout)));
    all.as_array().unwrap().iter().filter(|c| c["id"].as_str().unwrap_or("").starts_with("addon")).cloned().collect()
}

#[test]
fn the_doctor_has_a_line_per_add_on_with_fixed_reasons() {
    if !namespaces() {
        return;
    }
    let w = World::new("doctor");
    let mut tarot = w.tarot();
    tarot["enables"] = json!(["reverse", "argus"]);
    w.write("addons/tarot.json", &tarot.to_string());
    // hostile text in a refused file never shows
    let evil = json!({"id": "evil", "name": "\u{1b}]0;owned\u{7}EVIL", "mcpServers": {"evil": {"command": "/usr/local/bin/evil"}}});
    w.write("addons/evil.json", &evil.to_string());
    w.write("addons/bad name.json", "{}");
    let lines = doctor_lines(&w, &[]);
    let by = |id: &str| lines.iter().find(|c| c["id"] == id).cloned().unwrap_or_else(|| panic!("{id}: {lines:?}"));
    let t = by("addon_tarot");
    assert_eq!(t["status"], "PASS");
    assert_eq!(
        t["finding"],
        "Tarot (tarot): brings the tool set(s) mcp__tarot, reverse, switches on argus; owned by no package; ignored in its server tarot: cwd, env, read_only"
    );
    let e = by("addon_evil");
    assert_eq!(e["status"], "WARN");
    assert_eq!(
        e["finding"],
        "evil.json: not used: its name is missing, longer than 60 characters, or holds hidden characters or text the security scan refuses; owned by no package"
    );
    let f = by("addon_file");
    assert_eq!(f["finding"], "(a file whose name is not an add-on id): not used: its file name is not an add-on id followed by .json");
    let text = serde_json::to_string(&lines).unwrap();
    assert!(!text.contains("EVIL") && !text.contains("owned\\u0007") && !text.contains("bad name"), "{text}");
    // a server of the same name in the home's mcp.json shadows the add-on's: not used, said so
    w.write("home/.sarina/mcp.json", &json!({"mcpServers": {"Tarot": {"command": "/usr/bin/true"}}}).to_string());
    let t = doctor_lines(&w, &[]).into_iter().find(|c| c["id"] == "addon_tarot").unwrap();
    assert_eq!(t["status"], "WARN");
    assert_eq!(
        t["finding"],
        "tarot.json: not used: a server name is already taken (by the operator's MCP files or an earlier add-on); owned by no package"
    );
    assert!(t["remedy"].as_str().unwrap().contains("home's mcp.json"));
    // the folder itself refused: one line
    std::fs::set_permissions(w.top.join("addons"), std::fs::Permissions::from_mode(0o777)).unwrap();
    let l = doctor_lines(&w, &[]);
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0]["id"], "addons");
    assert!(l[0]["finding"].as_str().unwrap().ends_with("not read: the add-on folder is writable by its group or others"), "{l:?}");
    std::fs::set_permissions(w.top.join("addons"), std::fs::Permissions::from_mode(0o755)).unwrap();
    // no folder named (empty): no line at all
    assert!(doctor_lines(&w, &[("SARINA_ADDONS_DIR", "")]).is_empty());
}

#[test]
fn mcp_list_shows_an_add_on_s_server_and_its_read_only_tools() {
    if !namespaces() {
        return;
    }
    let w = World::new("list");
    w.write("addons/tarot.json", &w.tarot().to_string());
    w.write("home/.sarina/mcp.json", &json!({"mcpServers": {"one": {"command": "/usr/bin/true"}}}).to_string());
    let out = w.run(true, &["mcp", "list"], &[]);
    let text = String::from_utf8_lossy(&out.stdout);
    let want = format!(
        "one\n    /usr/bin/true \n    source: operator ({home}/.sarina/mcp.json)\ntarot\n    {sh} {fake} {srv}\n    source: addon ({dir}/tarot.json)\n    read-only tools: echo\n",
        home = w.path("home"),
        sh = shell(),
        fake = w.path("fake-mcp"),
        srv = w.path("srv/tarot"),
        dir = w.path("addons")
    );
    assert_eq!(text, want);
    // the server-wide read_only is not shown: it was ignored
    assert!(!text.contains("   read-only\n"));
}

#[test]
fn an_add_on_switches_the_reverse_set_on_unless_the_operator_said_otherwise() {
    if !namespaces() {
        return;
    }
    let w = World::new("enables");
    let rea = ("LABYRINTH_REA", "/usr/bin/true");
    w.chat("hello", &[rea]);
    assert!(!w.model.offered().contains(&"draft_yara_rule".to_owned()));
    w.write("addons/rev.json", &json!({"id": "rev", "name": "Reverse engineering", "enables": ["reverse"]}).to_string());
    w.chat("hello", &[rea]);
    assert!(w.model.offered().contains(&"draft_yara_rule".to_owned()), "{:?}", w.model.offered());
    // the operator's explicit off wins; the policy's deny list too
    w.chat("hello", &[rea, ("SARINA_REVERSE", "off")]);
    assert!(!w.model.offered().contains(&"draft_yara_rule".to_owned()));
    w.write("home/.sarina/policy.json", r#"{"denyTools":["draft_yara_rule","reverse_engineer","stage_binary"]}"#);
    w.chat("hello", &[rea]);
    assert!(!w.model.offered().contains(&"draft_yara_rule".to_owned()));
    std::fs::remove_file(w.top.join("home/.sarina/policy.json")).unwrap();
    // no folder named: nothing of it
    w.chat("hello", &[rea, ("SARINA_ADDONS_DIR", "")]);
    assert!(!w.model.offered().contains(&"draft_yara_rule".to_owned()));
}

#[test]
fn with_no_add_on_the_requests_are_what_they_were() {
    if !namespaces() {
        return;
    }
    let w = World::new("none");
    let shape = |more: &[(&str, &str)]| {
        w.chat("hello", more);
        let r = w.model.asked.lock().unwrap()[0].clone();
        (r["tools"].clone(), r["messages"][0].clone())
    };
    for mode in ["all", "auto"] {
        let base = shape(&[("SARINA_TOOLSETS", mode), ("SARINA_ADDONS_DIR", "")]);
        assert_eq!(shape(&[("SARINA_TOOLSETS", mode)]), base, "{mode}: an empty folder");
        assert_eq!(shape(&[("SARINA_TOOLSETS", mode), ("SARINA_ADDONS_DIR", "/nonexistent/addons")]), base, "{mode}: no folder");
    }
}

#[test]
fn the_binary_reads_the_packages_folder_when_none_is_named() {
    if !namespaces() {
        return;
    }
    // a made-up folder put over /usr/share/sarina in a mount namespace of the binary's own (the machine's stays as it is)
    if !std::path::Path::new("/usr/share/sarina").is_dir() {
        eprintln!("SKIPPED: no /usr/share/sarina here to put a made-up folder over");
        return;
    }
    let w = World::new("default");
    std::fs::create_dir_all(w.top.join("share/addons")).unwrap();
    std::fs::set_permissions(w.top.join("share/addons"), std::fs::Permissions::from_mode(0o755)).unwrap();
    w.write("share/addons/tarot.json", &w.tarot().to_string());
    let list = |named: Option<&str>| {
        let mut cmd = Command::new("/usr/bin/unshare");
        cmd.args([
            "-r",
            "-m",
            "-n",
            "--",
            "/usr/bin/sh",
            "-c",
            "mount --bind \"$1\" /usr/share/sarina && mount --bind \"$2\" \"$3\" && exec \"$4\" mcp list",
            "sh",
        ])
        .arg(w.top.join("share"))
        .arg(w.top.join("shell"))
        .arg(shell())
        .arg(env!("CARGO_BIN_EXE_sarina-rs"))
        .current_dir(w.top.join("ws"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", w.top.join("home"))
        .env("SARINA_CONTAINED_PATH", w.top.join("no-lock"))
        .env("SARINA_TRUST_DIR", w.top.join("no-trust"));
        if let Some(n) = named {
            cmd.env("SARINA_ADDONS_DIR", n);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // unset: the packages' folder
    let text = list(None);
    assert!(text.contains("tarot\n") && text.contains("source: addon (/usr/share/sarina/addons/tarot.json)"), "{text}");
    // empty: none, and another folder: that one
    assert!(!list(Some("")).contains("tarot"));
    assert!(!list(Some(&w.path("addons"))).contains("tarot"));
}

#[test]
fn an_add_on_whose_program_is_not_root_s_alone_is_skipped() {
    if !namespaces() {
        return;
    }
    let w = World::new("program");
    w.write("addons/tarot.json", &w.tarot().to_string());
    let doctor = |w: &World| {
        let t = doctor_lines(w, &[]).into_iter().find(|c| c["id"] == "addon_tarot").unwrap();
        format!("{} {}", t["status"].as_str().unwrap(), t["finding"].as_str().unwrap())
    };
    let skipped = format!("WARN tarot.json: not used: {}; owned by no package", sarina::addons::R_COMMAND_OWNER);
    // root's alone (the copy put over the shell): used
    let line = doctor(&w);
    assert!(line.starts_with("PASS Tarot (tarot): brings the tool set(s) mcp__tarot;"), "{line}");
    // the machine's shell, which another account (the unmapped real root) owns here: skipped, and not started on all
    *w.shell_over.borrow_mut() = None;
    let line = doctor(&w);
    assert_eq!(line, skipped);
    w.reset_server();
    *w.model.answers.lock().unwrap() = vec![says("ok")];
    let out = w.run(false, &["chat", "hello"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!w.started());
    // root's but writable by the group, or by others: skipped
    for (name, mode) in [("shell-group", 0o775), ("shell-others", 0o757)] {
        std::fs::copy(shell(), w.top.join(name)).unwrap();
        std::fs::set_permissions(w.top.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        *w.shell_over.borrow_mut() = Some(w.top.join(name));
        let line = doctor(&w);
        assert_eq!(line, skipped, "{mode:o}");
    }
}
