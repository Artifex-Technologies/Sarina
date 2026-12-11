//! What `sarina service` and `sarina gui` start has no signal blocked. Both block SIGINT and SIGTERM in every thread
//! so that one thread takes them, and std's spawn keeps that mask in a child: a command would ignore the SIGTERM of a
//! stop. The binary runs in a made-up home and workspace, on a loopback port the kernel picks, with a stand-in model
//! that has the shell tool write the command's own signal mask to a file. (`sarina app-host`: tests/app_host.rs.)

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};

mod common;
mod standin;
use standin::{json, results, stand_in, Say};

/// A process ended with the test however the test ends.
struct Ends(Child);

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn top(name: &str) -> PathBuf {
    let t = std::env::temp_dir().join(format!("sarina-child-signals-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    for d in ["home", "run", "ws"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    t
}

/// The binary with `args` under `t`, its model the stand-in at `url`, the shell's tier.
fn sarina(t: &Path, url: &str, args: &[&str]) -> Ends {
    if !cfg!(feature = "testhook") {
        panic!("this test gives Sarina a made-up Heimdall lock and signed list, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
    }
    let child = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
        .args(args)
        .current_dir(t.join("ws"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_TRUST_DIR", t.join("no-trust"))
        .env("SARINA_ACCESS_TIER", "3")
        .env("OPENAI_BASE_URL", url)
        .env("OPENAI_API_KEY", "sk-made-up-key-for-the-test")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    Ends(child)
}

/// The rest of the first line of the process's error output that starts with `prefix`.
fn banner(err: &mut BufReader<ChildStderr>, prefix: &str) -> String {
    loop {
        let mut line = String::new();
        assert!(err.read_line(&mut line).unwrap() > 0, "the process ended before its banner");
        if let Some(rest) = line.strip_prefix(prefix) {
            return rest.trim().to_owned();
        }
    }
}

/// One request on a connection of its own: the status and the body.
fn request(addr: &str, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
    let mut c = TcpStream::connect(addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{headers}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    c.write_all(head.as_bytes()).unwrap();
    c.write_all(body.as_bytes()).unwrap();
    let mut got = Vec::new();
    let _ = c.read_to_end(&mut got);
    let text = String::from_utf8_lossy(&got).into_owned();
    let status = text.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default())
}

/// A stand-in model whose first answer has the shell tool write the command's signal lines to `out`.
fn model_writing_the_mask(out: &Path) -> String {
    let command = format!("grep -E '^Sig(Blk|Ign):' /proc/self/status > {}", out.display());
    stand_in(move |body| match results(body) {
        0 => Say::Call("bash", format!(r#"{{"command":{}}}"#, json(&command))),
        _ => Say::Text("Done."),
    })
    .0
}

/// The file once it ends with a line break (what it holds after 20 s otherwise).
fn written(p: &Path) -> String {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let got = std::fs::read_to_string(p).unwrap_or_default();
        if got.ends_with('\n') || Instant::now() > until {
            return got;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_command_the_service_starts_has_no_signal_blocked() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("service");
    let out = t.join("ws/sigblk.txt");
    let url = model_writing_the_mask(&out);
    let (sessions, scratch) = (t.join("sessions"), t.join("scratch"));
    let mut svc = sarina(
        &t,
        &url,
        &[
            "service",
            "--port",
            "0",
            "--permit-shell",
            "--session-dir",
            sessions.to_str().unwrap(),
            "--scratchpad-root",
            scratch.to_str().unwrap(),
        ],
    );
    let mut err = BufReader::new(svc.0.stderr.take().unwrap());
    let addr = banner(&mut err, "sarina service listening on http://");
    let addr = addr.split_whitespace().next().unwrap().to_owned();
    let ws = t.join("ws");
    let (status, body) =
        request(&addr, "POST", "/v1/sessions", "", &format!(r#"{{"cwd":{},"allow_shell":true}}"#, json(ws.to_str().unwrap())));
    assert_eq!(status, 200, "{body}");
    let id = body.split(r#""session_id":""#).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_owned();
    let (status, body) = request(&addr, "POST", &format!("/v1/sessions/{id}/chat"), "", r#"{"prompt":"run it"}"#);
    assert_eq!(status, 200, "{body}");
    let got = written(&out);
    assert!(got.contains("SigBlk:\t0000000000000000\n"), "{got:?} ({body})");
    drop(svc);
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn a_command_the_console_starts_has_no_signal_blocked() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("gui");
    let out = t.join("ws/sigblk.txt");
    let url = model_writing_the_mask(&out);
    let (ws, sessions) = (t.join("ws"), t.join("sessions"));
    let mut gui = sarina(
        &t,
        &url,
        &[
            "gui",
            "--port",
            "0",
            "--no-browser",
            "--allow-shell",
            "--auto-approve",
            "--cwd",
            ws.to_str().unwrap(),
            "--session-dir",
            sessions.to_str().unwrap(),
        ],
    );
    let mut err = BufReader::new(gui.0.stderr.take().unwrap());
    let link = banner(&mut err, "sarina gui: http://");
    let (addr, token) = link.split_once("/?t=").unwrap();
    let (status, body) = request(addr, "POST", "/api/chat", &format!("X-Sarina-Token: {token}\r\n"), r#"{"prompt":"run it"}"#);
    assert_eq!(status, 200, "{body}");
    let got = written(&out);
    assert!(got.contains("SigBlk:\t0000000000000000\n"), "{got:?} ({body})");
    drop(gui);
    let _ = std::fs::remove_dir_all(&t);
}
