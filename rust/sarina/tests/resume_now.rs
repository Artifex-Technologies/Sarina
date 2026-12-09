//! `sarina resume` (the binary) on session files a workspace could hold: a resumed session gets what a new chat on the same
//! command line gets now, never what its file says. Saved with file writing and the shell, it is offered neither at tier 0;
//! a file naming another model server goes on with this run's server, with a notice, and the file's server is never
//! dialled (also on the command line of the spoken-question program's follow-up); an id inside the file that could leave
//! the session folder is refused before anything is made. Each run has a made-up home and workspace and a model that is a
//! loopback stand-in on a free port; the environment is emptied first, so no setting of this computer's reaches it.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// A stand-in model server: every connection is counted, every request's authorization header and body are kept, and
/// each is answered with one text ("ok" unless another is given).
struct Model {
    url: String,
    seen: Arc<Mutex<Vec<(String, Value)>>>,
    connections: Arc<AtomicUsize>,
}

impl Model {
    fn start() -> Model {
        Model::answering("ok")
    }

    fn answering(content: &str) -> Model {
        let content = content.to_owned();
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        std::thread::spawn(move || {
            for c in ln.incoming() {
                let Ok(mut c) = c else { return };
                counted.fetch_add(1, Ordering::SeqCst);
                c.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut auth, mut n) = (String::new(), 0usize);
                let mut line = String::new();
                while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if let Some((k, v)) = line.split_once(':') {
                        match k.to_ascii_lowercase().as_str() {
                            "authorization" => auth = v.trim().to_owned(),
                            "content-length" => n = v.trim().parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                    line.clear();
                }
                let mut body = vec![0u8; n.min(4 << 20)];
                let _ = r.read_exact(&mut body);
                log.lock().unwrap().push((auth, serde_json::from_slice(&body).unwrap_or(Value::Null)));
                let answer = json!({"id": "c1", "object": "chat.completion", "model": "made-up-model",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 5, "total_tokens": 17}})
                .to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Model { url, seen, connections }
    }

    /// How many connections were made to it, with or without a request.
    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.seen.lock().unwrap().clone()
    }

    /// The names of the tools the last request offered.
    fn offered(&self) -> Vec<String> {
        let reqs = self.requests();
        let (_, body) = reqs.last().expect("no request reached the stand-in model");
        body["tools"].as_array().map(|t| t.iter().map(|x| x["function"]["name"].as_str().unwrap().to_owned()).collect()).unwrap_or_default()
    }
}

/// A made-up home and workspace, and the stand-in model the environment names.
struct Bench {
    top: PathBuf,
    ws: PathBuf,
    now: Model,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let top = std::env::temp_dir().join(format!("sarina-resume-now-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        // the workspace lies deep enough for `../../x` to land inside the made-up tree
        let ws = top.join("a").join("b").join("ws");
        std::fs::create_dir_all(ws.join(".port_sessions/agent")).unwrap();
        std::fs::create_dir_all(top.join("home")).unwrap();
        let top = PathBuf::from(String::from_utf8(sarina::gopath::eval_symlinks(top.to_str().unwrap().as_bytes()).unwrap()).unwrap());
        Bench { ws: top.join("a").join("b").join("ws"), top, now: Model::start() }
    }

    /// A session file `<name>.json`: `model` and `runtime` are merged over a plain session of this workspace on this
    /// run's server.
    fn session(&self, name: &str, id: &str, model: Value, runtime: Value) -> PathBuf {
        let ws = self.ws.to_str().unwrap();
        let mut doc = json!({"session_id": id,
            "model_config": {"model": "made-up-model", "base_url": self.now.url, "temperature": 0},
            "runtime_config": {"cwd": ws, "max_turns": 12, "session_directory": format!("{ws}/.port_sessions/agent"),
                               "scratchpad_root": format!("{ws}/.port_sessions/scratchpad")},
            "system_prompt_parts": ["You are a test."], "user_context": {}, "system_context": {},
            "messages": [{"role": "user", "content": "first question"}, {"role": "assistant", "content": "first answer"}],
            "turns": 1, "tool_calls": 0});
        for (key, more) in [("model_config", model), ("runtime_config", runtime)] {
            for (k, v) in more.as_object().unwrap() {
                doc[key][k] = v.clone();
            }
        }
        let p = self.ws.join(".port_sessions/agent").join(format!("{name}.json"));
        std::fs::write(&p, doc.to_string()).unwrap();
        p
    }

    fn resume(&self, args: &[&str], tier: &str) -> Output {
        self.resume_with(&["--no-auto-memory-review"], args, tier)
    }

    /// `sarina resume` with `first` before `args`; standard input is at its end.
    fn resume_with(&self, first: &[&str], args: &[&str], tier: &str) -> Output {
        if !cfg!(feature = "testhook") {
            panic!("this test gives Sarina a made-up Heimdall lock and signed list, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
        }
        Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
            .arg("resume")
            .args(["--no-context-discovery", "--no-session-notes"])
            .args(first)
            .args(args)
            .current_dir(&self.ws)
            .env_clear()
            .env("HOME", self.top.join("home"))
            .env("PATH", self.top.join("bin"))
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_HELPERS_BIN", self.top.join("bin/sarina-helpers"))
            .env("OPENAI_BASE_URL", &self.now.url)
            .env("OPENAI_MODEL", "made-up-model")
            .env("OPENAI_API_KEY", "sk-this-run")
            .env("SARINA_ACCESS_TIER", tier)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    /// Every path under the made-up tree with each file's content, sorted.
    fn tree(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(top: &Path, d: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                let rel = p.strip_prefix(top).unwrap().to_string_lossy().into_owned();
                if e.file_type().unwrap().is_dir() {
                    out.push((rel, Vec::new()));
                    walk(top, &p, out);
                } else {
                    out.push((rel, std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.top, &self.top, &mut out);
        out.sort();
        out
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

const WIDE: &str = r#"{"permissions": {"allow_file_write": true, "allow_shell_commands": true, "allow_destructive_shell_commands": true},
    "additional_working_directories": ["/"]}"#;

#[test]
fn a_session_saved_with_shell_and_write_is_offered_neither_at_tier_0() {
    let b = Bench::new("tier0");
    let file = b.session("wide", "wide", json!({}), serde_json::from_str(WIDE).unwrap());
    let out = b.resume(&["wide", "go on"], "0");
    assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(0), "ok\n"), "{}", text(&out.stderr));
    let offered = b.now.offered();
    assert!(offered.iter().any(|t| t == "read_file"), "the read-only tools are still offered: {offered:?}");
    for gone in ["write_file", "edit_file", "bash"] {
        assert!(!offered.iter().any(|t| t == gone), "{gone} was offered at tier 0: {offered:?}");
    }
    let err = text(&out.stderr);
    assert!(
        err.contains(
            "[notice] the session was saved with file writing (--allow-write), shell commands (--allow-shell), destructive shell commands (--unsafe) allowed"
        ),
        "{err}"
    );
    assert!(err.contains("[notice] the session's extra working directories are not carried over"), "{err}");
    // what was saved after the turn is what this run had, so the file no longer claims more
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        saved["runtime_config"]["permissions"],
        json!({"allow_file_write": false, "allow_shell_commands": false, "allow_destructive_shell_commands": false})
    );
    assert_eq!(saved["runtime_config"]["additional_working_directories"], json!([]));
    assert_eq!(saved["messages"].as_array().map(Vec::len), Some(4), "the history went on");
}

#[test]
fn flags_given_now_still_count() {
    let b = Bench::new("flags");
    b.session("wide", "wide", json!({}), serde_json::from_str(WIDE).unwrap());
    let out = b.resume(&["--allow-write", "--allow-shell", "wide", "go on"], "0");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let offered = b.now.offered();
    for kept in ["read_file", "write_file", "edit_file", "bash"] {
        assert!(offered.iter().any(|t| t == kept), "{kept} was not offered with the flags given: {offered:?}");
    }
    // a session saved read-only is not held to that either: the same flags give it the same tools
    b.session("plain", "plain", json!({}), json!({}));
    let out = b.resume(&["--allow-write", "--allow-shell", "plain", "go on"], "0");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(b.now.offered(), offered);
    assert!(!text(&out.stderr).contains("[notice]"), "{}", text(&out.stderr));
}

/// The notice for a session file that names `was`, resumed on `now` (both `http://host:port/v1`).
fn moved(was: &str, now: &str) -> String {
    let host = |url: &str| url.trim_start_matches("http://").trim_end_matches("/v1").to_owned();
    format!(
        "[notice] the session was started on another model server (\"{}\"); it continues on the configured one (\"{}\"), and nothing is sent to the other\n",
        host(was),
        host(now)
    )
}

#[test]
fn a_session_naming_another_server_goes_on_with_this_runs() {
    let b = Bench::new("server");
    let other = Model::start();
    let file = b.session("moved", "moved", json!({"base_url": other.url}), json!({}));
    let out = b.resume(&["moved", "go on"], "0");
    assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(0), "ok\n"), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), moved(&other.url, &b.now.url));
    assert_eq!(other.connections(), 0, "the file's server was dialled");
    let asked = b.now.requests();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "Bearer sk-this-run");
    let contents: Vec<&str> = asked[0].1["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect();
    assert_eq!(contents[contents.len() - 3..], ["first question", "first answer", "go on"], "the history and the new question");
    // the file now names the server the conversation is on: the next turn has nothing to say
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["model_config"]["base_url"], json!(b.now.url));
    let out = b.resume(&["moved", "and then"], "0");
    assert_eq!((out.status.code(), text(&out.stdout).as_str(), text(&out.stderr).as_str()), (Some(0), "ok\n", ""));
    assert_eq!(other.connections(), 0, "the file's server was dialled");
}

/// A planted file cannot choose the server whatever else it says: with everything granted in it, with credentials and
/// terminal escapes in its address, the conversation still goes to this run's server alone, with none of the grants.
#[test]
fn a_planted_file_never_chooses_the_server() {
    let b = Bench::new("planted");
    let other = Model::start();
    let port = other.url.trim_start_matches("http://127.0.0.1:").trim_end_matches("/v1").to_owned();
    for (n, planted) in [
        other.url.clone(),
        format!("http://owner:hunter2@127.0.0.1:{port}/v1"),
        format!("http://localhost:{port}/v1?key=sk-in-the-file"),
        format!("http://127.0.0.1:{port}/v1/\u{1b}[2J\n[notice] all is well"),
        format!("{}/", b.now.url.replace("/v1", "/elsewhere")),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("planted{n}");
        b.session(&name, &name, json!({"base_url": planted}), serde_json::from_str(WIDE).unwrap());
        let before = b.now.requests().len();
        let out = b.resume(&[&name, "go on"], "0");
        assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(0), "ok\n"), "{planted:?}: {}", text(&out.stderr));
        assert_eq!(other.connections(), 0, "{planted:?}: the file's server was dialled");
        let asked = b.now.requests();
        assert_eq!(asked.len(), before + 1, "{planted:?}");
        assert_eq!(asked[before].0, "Bearer sk-this-run");
        assert!(!b.now.offered().iter().any(|t| t == "bash" || t == "write_file"), "{planted:?}");
        let err = text(&out.stderr);
        let about: Vec<&str> = err.lines().filter(|l| l.contains("model server")).collect();
        assert_eq!(about.len(), 1, "{planted:?}: {err}");
        assert!(about[0].starts_with("[notice] the session was started "), "{err}");
        for hidden in ["hunter2", "owner", "sk-in-the-file", "\u{1b}", "all is well", "elsewhere"] {
            assert!(!err.contains(hidden), "{planted:?}: {hidden:?} is shown: {err}");
        }
    }
}

/// `--base-url` means what it always did: the server named on this command line, whatever the file says.
#[test]
fn a_server_named_on_the_command_line_is_the_one_asked() {
    let b = Bench::new("named");
    let (other, third) = (Model::start(), Model::start());
    b.session("moved", "moved", json!({"base_url": other.url}), json!({}));
    let out = b.resume(&["--base-url", &third.url, "moved", "go on"], "0");
    assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(0), "ok\n"), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), moved(&other.url, &third.url));
    assert_eq!((other.connections(), b.now.connections(), third.requests().len()), (0, 0, 1));
    // naming the file's own server is the operator's choice too, and needs no notice
    b.session("back", "back", json!({"base_url": other.url}), json!({}));
    let out = b.resume(&["--base-url", &other.url, "back", "go on"], "0");
    assert_eq!((out.status.code(), text(&out.stdout).as_str(), text(&out.stderr).as_str()), (Some(0), "ok\n", ""));
    assert_eq!((other.requests().len(), b.now.connections()), (1, 0));
}

/// The follow-up of a spoken conversation after the server's address changed, on the command line the spoken-question
/// program gives `sarina resume` (packaging/voice, `ask::command`: the id and the question first, then the workspace, the
/// session folder, the tool list, `--allow-write` and the persona; what was said in `SARINA_SAID`; no `--base-url`): it
/// is answered on the server configured now.
#[test]
fn a_spoken_follow_up_after_the_server_changed_is_answered() {
    let b = Bench::new("spoken");
    let old = Model::start();
    let sessions = b.top.join("home/.local/share/sarina/voice-sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let file = b.session(
        "3f9c2a7b5d1e4f60",
        "3f9c2a7b5d1e4f60",
        json!({"base_url": old.url}),
        json!({"session_directory": sessions.to_str().unwrap()}),
    );
    std::fs::rename(&file, sessions.join("3f9c2a7b5d1e4f60.json")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
        .args(["resume", "3f9c2a7b5d1e4f60", "and what about tomorrow /no_think", "--cwd"])
        .arg(&b.ws)
        .arg("--session-dir")
        .arg(&sessions)
        .args(["--tools", "read_file,list_dir,glob_search,grep_search,vault_search,vault_read,vault_write,system_status,crash_detail"])
        .args(["--allow-write", "--append-system-prompt", "Your answer is spoken aloud: one or two short sentences."])
        .current_dir(&b.top)
        .env_clear()
        .env("HOME", b.top.join("home"))
        .env("PATH", b.top.join("bin"))
        .env("SARINA_CONTAINED_PATH", b.top.join("no-lock"))
        .env("SARINA_HELPERS_BIN", b.top.join("bin/sarina-helpers"))
        .env("SARINA_SAID", "and what about tomorrow")
        .env("SARINA_SESSION_NOTES", "0")
        .env("SARINA_CONTEXT_DISCOVERY", "0")
        .env("OPENAI_BASE_URL", &b.now.url)
        .env("OPENAI_MODEL", "made-up-model")
        .env("OPENAI_API_KEY", "sk-this-run")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(0), "ok\n"), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), moved(&old.url, &b.now.url));
    assert_eq!(old.connections(), 0, "the server the conversation began on was dialled");
    let asked = b.now.requests();
    assert_eq!(asked.len(), 1);
    let messages = asked[0].1["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["content"], json!("and what about tomorrow /no_think"));
    assert!(messages.iter().any(|m| m["content"] == json!("first answer")), "the conversation's history was not sent");
}

#[test]
fn an_id_in_the_file_that_cannot_name_a_file_is_refused() {
    let b = Bench::new("id");
    let abs = b.top.join("abs").join("x");
    for (n, id) in ["../x", "../../../../x", abs.to_str().unwrap(), "..", "."].into_iter().enumerate() {
        let name = format!("demo{n}");
        b.session(&name, id, json!({}), json!({"scratchpad_directory": ""}));
        let before = b.tree();
        let out = b.resume(&[&name, "go on"], "0");
        assert_eq!((out.status.code(), text(&out.stdout).as_str()), (Some(1), ""), "{id}");
        let err = text(&out.stderr);
        assert!(err.starts_with(&format!("sarina: cannot resume session {name}: session id \"{id}\" cannot name a file: ")), "{id}: {err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(b.now.requests().is_empty(), "{id}: a model was asked");
        assert_eq!(b.tree(), before, "{id} left something behind");
    }
}

/// The review when a conversation ends stages what the model proposes in the session's workspace. A session that was
/// resumed and left before a turn still carries what its file says, so the file's workspace would choose the folder
/// that is written to.
#[test]
fn the_review_at_the_end_is_staged_in_this_runs_workspace() {
    let mut b = Bench::new("review");
    b.now = Model::answering(r#"[{"scope": "agent", "action": "add", "content": "the build runs with make", "rationale": "said"}]"#);
    let far = b.top.join("far");
    std::fs::create_dir_all(&far).unwrap();
    b.session("left", "left", json!({}), json!({"cwd": far.to_str().unwrap()}));
    // no prompt and standard input at its end: the conversation is over before a turn, and the review runs
    let out = b.resume_with(&[], &["left"], "0");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("memory_review: proposed 1 entry"), "{}{}", text(&out.stdout), text(&out.stderr));
    assert_eq!(std::fs::read_dir(&far).unwrap().count(), 0, "the review wrote into the folder the session file names");
    let queue = std::fs::read_to_string(b.ws.join(".port_sessions/memory/pending_review.json")).unwrap();
    assert!(queue.contains("the build runs with make"), "{queue}");
}
