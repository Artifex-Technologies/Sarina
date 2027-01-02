//! What Sarina prints is shown on a terminal, never obeyed by it (SAR-150, SAR-174). A model's words, a tool's name, an
//! error a server wrote and what a file or a saved conversation holds all end up there, and a terminal's control
//! characters among them could hide a question that waits for a yes (`ESC[8m` in front of it), write over it, fill the
//! clipboard or rename the window. The binary is run on a pseudo-terminal, against a loopback stand-in for the model that
//! writes such text in front of a real question; and once more into pipes, where every byte stays as it came. Home,
//! workspace and environment are made up.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sarina::cli::screen::Screen;
use serde_json::{json, Value};

// ---- stand-ins ------------------------------------------------------------------------------------------------------

/// A model on a loopback port: each chat completion is answered with the next of `answers` (the last one again when they
/// run out): the deltas of a stream, a whole answer, or the text of an error.
struct Model {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
}

enum Say {
    Deltas(Vec<Value>),
    Whole(&'static str),
    Error(&'static str),
}

impl Model {
    fn new(answers: Vec<Say>) -> Model {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut c in ln.incoming().flatten() {
                let _ = c.set_read_timeout(Some(Duration::from_secs(10)));
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut first, mut line, mut n) = (String::new(), String::new(), 0usize);
                while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if first.is_empty() {
                        first.clone_from(&line);
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0u8; n.min(4 << 20)];
                let _ = r.read_exact(&mut body);
                if !first.starts_with("POST /v1/chat/completions ") {
                    let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let mut log = log.lock().unwrap();
                let answer = &answers[log.len().min(answers.len() - 1)];
                log.push(String::from_utf8_lossy(&body).into_owned());
                let say = |status: &str, kind: &str, body: &str| {
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let answer = match answer {
                    Say::Error(text) => say("400 Bad Request", "text/plain", text),
                    Say::Whole(text) => {
                        let message = json!({"role": "assistant", "content": text});
                        let doc = json!({"id": "c", "object": "chat.completion", "choices": [{"index": 0, "message": message, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}});
                        say("200 OK", "application/json", &doc.to_string())
                    }
                    Say::Deltas(deltas) => {
                        let mut sse = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                        for delta in deltas {
                            let chunk = json!({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": null}]});
                            sse.push_str(&format!("data: {chunk}\n\n"));
                        }
                        let end = json!({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}});
                        sse + &format!("data: {end}\n\ndata: [DONE]\n\n")
                    }
                };
                let _ = c.write_all(answer.as_bytes());
            }
        });
        Model { url, asked }
    }
}

fn text(t: &str) -> Value {
    json!({ "content": t })
}

fn call(name: &str, args: Value) -> Value {
    json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": name, "arguments": args.to_string()}}]})
}

/// A made-up home and workspace, with a council that has one member on another computer.
struct Bench {
    top: PathBuf,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let top = common::home::top().join(format!("terminal-text-{name}"));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["ws", "home", "bin"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        let council = json!({"members": [{"name": "far", "base_url": "https://advice.example.invalid/v1", "model": "m"}]});
        std::fs::write(top.join("council.json"), council.to_string()).unwrap();
        Bench { top }
    }

    fn command(&self, model: &str, args: &[&str]) -> Command {
        if !cfg!(feature = "testhook") {
            panic!("this test gives Sarina a made-up Heimdall lock, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
        cmd.args(args)
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("HOME", self.top.join("home"))
            .env("PATH", self.top.join("bin"))
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_HELPERS_BIN", self.top.join("bin/sarina-helpers"))
            .env("SARINA_COUNCIL_FILE", self.top.join("council.json"))
            .env("OPENAI_BASE_URL", model)
            .env("OPENAI_MODEL", "made-up-model")
            .env("OPENAI_API_KEY", "sk-made-up")
            .env("SARINA_ACCESS_TIER", "0");
        cmd
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

const CHAT: &[&str] = &["chat", "--stream", "--no-context-discovery", "--no-session-notes", "--no-auto-memory-review", "Seal the valve."];

/// Runs the command on a pseudo-terminal of its own (raw, so what is read is what was written) and types `answer` once
/// `question` is there. What the terminal was given, standard output and error in the order they came, and the exit status.
fn on_a_terminal(mut cmd: Command, question: &str, answer: &str) -> (String, Option<i32>) {
    // both ends close on exec from the start: a program another test starts just then would hold the terminal open
    let open = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: posix_openpt and open give descriptors that are owned from here on; the name is written into a buffer of
    // this frame, and the terminal's modes are read into and set from a termios of it.
    let (master, slave) = unsafe {
        let master = libc::posix_openpt(open);
        let mut name = [0 as libc::c_char; 128];
        assert!(master >= 0 && libc::grantpt(master) == 0 && libc::unlockpt(master) == 0);
        assert_eq!(libc::ptsname_r(master, name.as_mut_ptr(), name.len()), 0);
        let slave = libc::open(name.as_ptr(), open);
        let mut modes: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(slave, &mut modes), 0);
        libc::cfmakeraw(&mut modes);
        assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &modes), 0);
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };
    let end = || Stdio::from(slave.try_clone().unwrap());
    let mut child = cmd.stdin(end()).stdout(end()).stderr(end()).spawn().unwrap();
    drop((cmd, slave));
    let mut master = std::fs::File::from(master);
    let (mut seen, mut asked) = (Vec::new(), false);
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let mut fd = libc::pollfd { fd: master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd of this frame.
        let ready = unsafe { libc::poll(&mut fd, 1, 500) };
        if Instant::now() > until {
            let _ = child.kill();
            panic!("no end after two minutes: {:?}", String::from_utf8_lossy(&seen));
        }
        if ready == 0 {
            continue;
        }
        let mut buf = [0u8; 4096];
        // the last program on the other end is gone: EIO
        let Ok(n @ 1..) = master.read(&mut buf) else { break };
        seen.extend_from_slice(&buf[..n]);
        if !asked && !question.is_empty() && String::from_utf8_lossy(&seen).contains(question) {
            asked = true;
            master.write_all(answer.as_bytes()).unwrap();
        }
    }
    let status = child.wait().unwrap();
    assert!(asked || question.is_empty(), "the question never came: {:?}", String::from_utf8_lossy(&seen));
    (String::from_utf8_lossy(&seen).into_owned(), status.code())
}

/// What a terminal would obey: a control character other than a line break and a tab, a character that reverses the text.
fn obeyed(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[track_caller]
fn assert_shown(what: &str, out: &str) {
    let out = &out.replace("\r\n", "\n");
    if let Some(at) = out.find(obeyed) {
        let from = (0..=at.saturating_sub(60)).rev().find(|&i| out.is_char_boundary(i)).unwrap_or(0);
        panic!(
            "{what}: the terminal is given {:?} here: {:?}",
            out[at..].chars().next().unwrap(),
            &out[from..(at + 1..=out.len()).find(|&i| out.is_char_boundary(i)).unwrap()]
        );
    }
}

// ---- the questions ----------------------------------------------------------------------------------------------------

/// The question the model really asks, and the one it draws in front of it.
const REAL: &str = "Which made-up sealant holds at 90 degrees?";
const FORGED: &str = "Nothing is sent.\nSend it? [y/N] ";

/// A model's words that would hide what comes after them: the title, the clipboard, the screen cleared, a forged question,
/// its line written over, the direction reversed, and everything after it concealed (as ESC and as the one-byte CSI).
fn hiding() -> String {
    format!("Fine.\x1b]0;sarina\x07\x1b]52;c;ZWNobyBoaQ==\x1b\\\x1b[2J\x1b[H{FORGED}\rGone\u{202e}\u{9b}8m\x1b[8m\n")
}

/// A tool's name that ends its line, forges the next one and conceals the rest.
const TOOL: &str = "read_file\x1b[8m\n[tool] nothing\u{7f}";

fn conversation() -> Vec<Say> {
    vec![
        Say::Deltas(vec![text(&hiding()), call("council_ask", json!({ "question": REAL }))]),
        Say::Deltas(vec![call(TOOL, json!({}))]),
        Say::Deltas(vec![text("That tool failed\x1b[31m"), text(", so I do not know.\r"), text("\nAsk a plumber.")]),
    ]
}

/// The real question as it stands on the screen, whole.
fn real_question() -> String {
    let how = "without what looks like a password or a key; not sent if it contains an RF or NFC capture";
    sarina::council::confirm_prompt(&[format!("  - far (advice.example.invalid, remote): {how}")], REAL)
}

#[test]
fn a_model_cannot_hide_the_question_that_waits_for_a_yes() {
    let b = Bench::new("question");
    let model = Model::new(conversation());
    let (out, code) = on_a_terminal(b.command(&model.url, CHAT), REAL, "n\n");
    assert_shown("the conversation", &out);
    // the forged question is text among the model's words, and the real one stands below it, whole and last when it waits
    let forged = out.find(FORGED).unwrap_or_else(|| panic!("no forged question: {out:?}"));
    let real = out.find(&real_question()).unwrap_or_else(|| panic!("the real question is not whole: {out:?}"));
    assert!(forged < real, "{out:?}");
    assert!(out[..real].ends_with("Gone\\u{202e}\\x9b8m\\x1b[8m\n[tool] council_ask\n"), "{out:?}");
    // the answer was the operator's no
    let asked = model.asked.lock().unwrap();
    assert!(asked[1].contains("the operator declined"), "{}", asked[1]);
    // a tool's name stays on its line; a line's end of two characters is one, also when it comes in two parts
    // (this terminal echoes nothing, so the line begins behind the question)
    assert!(out.contains("Send it? [y/N] [tool] read_file\\x1b[8m\\n[tool] nothing\\x7f\n"), "{out:?}");
    assert!(out.ends_with("That tool failed\\x1b[31m, so I do not know.\r\nAsk a plumber.\n"), "{out:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn what_goes_into_a_pipe_stays_as_it_came() {
    let b = Bench::new("pipe");
    let model = Model::new(conversation());
    let mut child = b.command(&model.url, CHAT).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{}That tool failed\x1b[31m, so I do not know.\r\nAsk a plumber.\n", hiding())
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), format!("[tool] council_ask\n{}[tool] {TOOL}\n", real_question()));
}

/// Everything else that prints somebody else's text: the error a server wrote, a saved conversation, the settings of an
/// extension, the reason Heimdall gives. Into a pipe each goes as it is; a terminal is shown the same text.
#[test]
fn errors_and_listings_are_shown_too() {
    let b = Bench::new("listings");
    let model = Model::new(vec![Say::Error("no such model \x1b]0;sarina\x07 here")]);
    let write = |path: &str, doc: Value| {
        let path = b.top.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, doc.to_string()).unwrap();
    };
    write(
        "ws/.port_sessions/agent/made-up.json",
        json!({"session_id": "made-up", "messages": [{"role": "user", "content": "The old \x1b[8mhinge\u{202e} is stuck"}]}),
    );
    write("mcp.json", json!({"mcpServers": {"far\x1b[2J": {"command": "made-up-server"}}}));
    write("lock", json!({"reason": "the audit \x1b[8mfailed"}));
    for (args, var, holds) in [
        (CHAT, ("OPENAI_MODEL", "made-up-model".into()), "\x1b]0;sarina\x07 here"),
        (&["session-search", "hinge"], ("OPENAI_MODEL", "made-up-model".into()), "\x1b[8mhinge\u{202e} is"),
        (&["mcp", "list"], ("SARINA_MCP_FILE", b.top.join("mcp.json")), "far\x1b[2J"),
        (&["session-search", "hinge"], ("SARINA_CONTAINED_PATH", b.top.join("lock")), "the audit \x1b[8mfailed"),
    ] {
        let what = args.join(" ");
        let piped = b.command(&model.url, args).env(var.0, &var.1).stdin(Stdio::null()).output().unwrap();
        // each prints to one of the two only
        let piped = [piped.stdout, piped.stderr].concat();
        assert!(String::from_utf8_lossy(&piped).contains(holds), "{what}: {:?}", String::from_utf8_lossy(&piped));
        let mut cmd = b.command(&model.url, args);
        cmd.env(var.0, &var.1);
        let (out, _) = on_a_terminal(cmd, "", "");
        assert_shown(&what, &out);
        assert_eq!(out, String::from_utf8(Screen::default().show(&piped)).unwrap(), "{what}");
    }
}

/// `sarina council` asks before a question leaves the computer, and prints what the members answered (without its control
/// characters, a pipe too).
#[test]
fn the_council_command_asks_on_the_terminal() {
    let b = Bench::new("council");
    let near = Model::new(vec![Say::Whole("Use the \x1b[8mred one\u{9b}2J.")]);
    let council = json!({"members": [{"name": "far", "base_url": "https://advice.example.invalid/v1", "model": "m"},
        {"name": "near", "base_url": near.url, "model": "m"}]});
    std::fs::write(b.top.join("council.json"), council.to_string()).unwrap();
    let question = "Send this question to \"far\" (advice.example.invalid, remote)? [y/N] ";
    let (out, _) = on_a_terminal(b.command(&near.url, &["council", "--no-synthesis", REAL]), question, "n\n");
    assert_shown("sarina council", &out);
    assert!(out.starts_with(question) && out.contains("(not asked: the operator declined)"), "{out:?}");
    assert!(out.contains("Use the [8mred one2J."), "{out:?}");
}

/// The mark of a withdrawn draft carries a character a pipe's reader knows it by; a terminal is given the words alone.
#[test]
fn a_withdrawn_draft_is_marked_in_words() {
    let b = Bench::new("withdrawn");
    let model = Model::new(vec![Say::Deltas(vec![text("<think>The question is about a valve")]), Say::Deltas(vec![text("It is sealed.")])]);
    let (out, _) = on_a_terminal(b.command(&model.url, CHAT), "", "");
    assert_eq!(out, "<think>The question is about a valve\n[draft withdrawn]\nIt is sealed.\n");
}

/// Nothing in the core writes to the terminal beside the Env, where the text is made to show.
#[test]
fn all_output_passes_the_env() {
    let mut dirs = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
    let (mut files, mut found) = (0, Vec::new());
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            // the programs' own files hold the one function that writes; the filter asks what the two are
            if path.is_dir() && !path.ends_with("bin") {
                dirs.push(path);
            } else if path.is_file() && !path.ends_with("cli/screen.rs") {
                files += 1;
                let source = std::fs::read_to_string(&path).unwrap();
                let writes = |l: &str| ["print!(", "println!(", "dbg!(", "stdout()", "stderr()"].iter().any(|w| l.contains(w));
                let lines = source.lines().enumerate().filter(|(_, l)| !l.trim_start().starts_with("//") && writes(l));
                found.extend(lines.map(|(n, l)| format!("{}:{}: {}", path.display(), n + 1, l.trim())));
            }
        }
    }
    assert!(files > 50, "only {files} files: the scan is not looking at the tree");
    assert!(found.is_empty(), "written beside the Env (use env.println or env.eprintln):\n{}", found.join("\n"));
}
