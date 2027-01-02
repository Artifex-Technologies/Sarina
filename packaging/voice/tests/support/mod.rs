//! A made-up computer for the tests that run the programs whole: a folder under the temporary folder with a home, a run
//! folder, a sessions folder and a `bin` that is the whole PATH, holding stand-ins written by the test. Nothing of the real
//! computer is on that PATH, so the real sarina, sarina-tone, player or model can never be started; the embedding address
//! points at a port nothing listens on unless a test gives its own stand-in.
#![allow(dead_code)] // each test file uses its own part of this

pub mod terminal;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const VOICE: &str = env!("CARGO_BIN_EXE_sarina-voice");

pub struct World {
    pub root: PathBuf,
}

/// `text` as one single-quoted word of a shell script.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The `sleep` program by its full name (the stand-ins' PATH holds nothing of the system).
pub fn sleep_program() -> &'static str {
    ["/usr/bin/sleep", "/bin/sleep"].into_iter().find(|p| Path::new(p).exists()).expect("a sleep program")
}

impl World {
    pub fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("sarina-voice-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["bin", "home/.config/labyrinth", "run/labyrinth-sarina", "sessions", "work"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        World { root }
    }

    pub fn path(&self, rel: &str) -> String {
        self.root.join(rel).to_str().unwrap().to_string()
    }

    pub fn write(&self, rel: &str, text: &str) {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn read(&self, rel: &str) -> Option<String> {
        std::fs::read(self.root.join(rel)).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// A stand-in program `bin/NAME`: a shell script that first writes down how it was called (calls.log) and then runs
    /// `body`. Only what the shell has built in may be used in it, or a program by its full name.
    pub fn stand_in(&self, name: &str, body: &str) {
        let log = quoted(&self.path("calls.log"));
        let script = format!(
            "#!/bin/sh\n{{ printf '%s' {name}; for a in \"$@\"; do printf '\\037%s' \"$a\"; done; printf '\\036'; }} >> {log}\n{body}\n",
            name = quoted(name)
        );
        let p = self.root.join("bin").join(name);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A stand-in `sarina`: `cases` is the body of a `case "$1" in`, one arm per subcommand it answers.
    pub fn sarina(&self, cases: &str) {
        self.stand_in("sarina", &format!("case \"$1\" in\n{cases}\nesac"));
    }

    /// Every call of a stand-in so far: the program's name, then its arguments.
    pub fn calls(&self) -> Vec<Vec<String>> {
        let text = self.read("calls.log").unwrap_or_default();
        text.split('\u{1e}').filter(|c| !c.is_empty()).map(|c| c.split('\u{1f}').map(str::to_string).collect()).collect()
    }

    /// The calls of `sarina SUB`: their arguments after the subcommand.
    pub fn sarina_calls(&self, sub: &str) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|c| c[0] == "sarina" && c.get(1).map(String::as_str) == Some(sub))
            .map(|c| c[2..].to_vec())
            .collect()
    }

    /// The environment of a run: nothing of the test's own, every folder inside the made-up computer.
    pub fn env(&self, more: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = [
            ("PATH", self.path("bin")),
            ("HOME", self.path("home")),
            ("XDG_CONFIG_HOME", self.path("home/.config")),
            ("XDG_RUNTIME_DIR", self.path("run")),
            ("XDG_STATE_HOME", self.path("home/.local/state")),
            ("SARINA_SESSION_DIR", self.path("sessions")),
            ("SARINA_EMBED_URL", "http://127.0.0.1:1/api/embed".to_string()),
            ("LABYRINTH_VOICE_RULES", String::new()),
            ("TZ", "UTC".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (k, v) in more {
            env.retain(|(name, _)| name != k);
            env.push((k.to_string(), v.replace("<D>", self.root.to_str().unwrap())));
        }
        env
    }

    pub fn command(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut c = Command::new(VOICE);
        c.arg(program).args(args).env_clear().envs(self.env(env)).current_dir(self.root.join("work")).stdin(Stdio::null());
        c
    }

    /// labyrinth-ask-sarina, run to its end: (exit status, what it printed).
    pub fn ask(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        let out: Output = self.command("ask-sarina", args, env).output().expect("sarina-voice starts");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// ---- the real core (tests/real_core.rs, tests/addon_turn.rs)

/// A stand-in model server: every connection is counted, the body of every chat completion asked is kept, and each is
/// answered with the next of its replies (the last one again when they run out), as a stream when the request asks for
/// one. Anything else is a 404.
pub struct Model {
    pub url: String,
    connections: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<String>>>,
}

/// `text` as a JSON string.
fn json_str(text: &str) -> String {
    sarina_voice::json::dumps(&sarina_voice::json::s(text))
}

impl Model {
    pub fn answering(text: &str) -> Model {
        Model::replying(&[(text, "stop")])
    }

    /// Each reply's text with the finish reason it ends with ("length": cut off at the output limit).
    pub fn replying(replies: &[(&str, &'static str)]) -> Model {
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

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// The bodies of the chat completions asked so far.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// The core to run, or None when none was named (a failure where skips are).
pub fn core() -> Option<std::path::PathBuf> {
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
pub const LOCK_REASON: &str = "the lock of the real-core test, made up";

/// Whether `core` stops at a lock that SARINA_CONTAINED_PATH names, asked of the program itself: only a build with the test
/// hooks reads the variable, and the installed build would ask Heimdall's own lock (a name in its bytes proves neither).
/// It is started with a command that does not exist, in a made-up home with nothing on PATH, so a build that does not
/// stop runs nothing. Err: what it did instead.
pub fn reads_a_made_up_lock(core: &std::path::Path) -> Result<(), String> {
    // a folder of its own for each check: the tests of one binary run at once, and World::new empties a folder of the same
    // name, which took the lock from under another test's check (its core then ran the unknown command instead)
    static CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = CHECKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let w = World::new(&format!("hook-check-{n}-{}", core.file_name().and_then(|n| n.to_str()).unwrap_or("core")));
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
    if out.status.code() == Some(3) && out.stdout.is_empty() && err.contains(&format!("Heimdall has contained Sarina ({LOCK_REASON})")) {
        return Ok(());
    }
    Err(format!(
        "it does not stop at the lock SARINA_CONTAINED_PATH names (built without `--features testhook`?): exit status {:?}, {err:?}",
        out.status.code()
    ))
}
