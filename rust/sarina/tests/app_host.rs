//! `sarina app-host`, the binary, in a made-up home and run-time folder: under a umask that would leave everything open
//! the folder is 0700 and the socket 0600; the hello is answered; the process never listens on TCP; it ends by itself
//! when idle and takes its socket with it; a link at the socket's path is refused and left alone. No model is asked.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

mod common;
mod standin;
use standin::{json, results, stand_in, Say};

fn top(name: &str) -> PathBuf {
    let t = std::env::temp_dir().join(format!("sarina-app-host-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    for d in ["home", "run", "ws", "sessions"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    t
}

fn start(t: &Path, idle: &str) -> Child {
    if !cfg!(feature = "testhook") {
        panic!("this test gives Sarina a made-up Heimdall lock, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
    cmd.args(["app-host", "--idle-exit", idle, "--cwd"])
        .arg(t.join("ws"))
        .arg("--session-dir")
        .arg(t.join("sessions"))
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("OPENAI_BASE_URL", "http://127.0.0.1:9/v1")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: umask only changes the child's mask before it runs the program.
    unsafe {
        cmd.pre_exec(|| {
            libc::umask(0);
            Ok(())
        });
    }
    cmd.spawn().unwrap()
}

fn sock(t: &Path) -> PathBuf {
    t.join("run/labyrinth-sarina/app.sock")
}

/// The inodes of the sockets the process holds.
fn socket_inodes(pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten() {
        if let Ok(l) = std::fs::read_link(e.path()) {
            let l = l.to_string_lossy().into_owned();
            if let Some(n) = l.strip_prefix("socket:[").and_then(|x| x.strip_suffix(']')) {
                out.push(n.to_owned());
            }
        }
    }
    out
}

/// The inodes of the TCP sockets in the process's network namespace, with their state.
fn tcp_inodes(pid: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for f in ["tcp", "tcp6"] {
        let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/net/{f}")) else { continue };
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 9 {
                out.push((cols[9].to_owned(), cols[3].to_owned()));
            }
        }
    }
    out
}

#[test]
fn the_binary_listens_on_its_socket_only_and_ends_when_idle() {
    let t = top("idle");
    let mut child = start(&t, "2");
    let until = Instant::now() + Duration::from_secs(20);
    let s = sock(&t);
    while !s.exists() && Instant::now() < until {
        assert!(child.try_wait().unwrap().is_none(), "the host ended early");
        std::thread::sleep(Duration::from_millis(20));
    }
    let dir = std::fs::symlink_metadata(t.join("run/labyrinth-sarina")).unwrap();
    assert_eq!(dir.mode() & 0o7777, 0o700, "the folder under umask 0");
    let m = std::fs::symlink_metadata(&s).unwrap();
    assert_eq!(m.mode() & 0o777, 0o600, "the socket under umask 0");
    let me = unsafe { libc::geteuid() };
    assert_eq!((dir.uid(), m.uid()), (me, me));
    let c = UnixStream::connect(&s).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut hello = String::new();
    r.read_line(&mut hello).unwrap();
    assert!(hello.starts_with(r#"{"hello":"sarina","protocol":"1.0""#), "{hello}");
    (&c).write_all(b"{\"hello\":\"test\",\"protocol\":\"1.0\"}\n{\"id\":1,\"op\":\"state\"}\n").unwrap();
    let mut state = String::new();
    r.read_line(&mut state).unwrap();
    assert!(state.starts_with(r#"{"id":1,"ok":true,"result":{"#) && state.contains(r#""access_tier":0"#), "{state}");
    // no TCP socket of the host's, listening or not
    let mine = socket_inodes(child.id());
    let tcp = tcp_inodes(child.id());
    assert!(!mine.is_empty());
    let held: Vec<_> = tcp.iter().filter(|(ino, _)| mine.contains(ino)).collect();
    assert!(held.is_empty(), "the host holds TCP sockets: {held:?}");
    // a client connected: no idle end
    std::thread::sleep(Duration::from_secs(3));
    assert!(child.try_wait().unwrap().is_none(), "the host ended while a client was connected");
    drop(r);
    drop(c);
    let until = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    assert!(err.contains("nothing to do, stopping"), "{err}");
    assert!(!s.exists(), "the socket was left behind");
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn a_link_at_the_socket_path_is_refused() {
    let t = top("link");
    std::fs::create_dir_all(t.join("run/labyrinth-sarina")).unwrap();
    std::fs::write(t.join("target"), "keep").unwrap();
    std::os::unix::fs::symlink(t.join("target"), sock(&t)).unwrap();
    let out = start(&t, "1").wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("symbolic link"), "{err}");
    assert_eq!(std::fs::read_to_string(t.join("target")).unwrap(), "keep");
    assert!(std::fs::symlink_metadata(sock(&t)).unwrap().file_type().is_symlink());
    // a run-time folder that is not set: refused before anything is made
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
    let out = cmd
        .args(["app-host"])
        .env_clear()
        .env("HOME", t.join("home"))
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_SESSION_DIR", t.join("sessions"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("XDG_RUNTIME_DIR"));
    let _ = std::fs::remove_dir_all(&t);
}

/// A host started as a socket unit starts it: a listening socket in a folder of its own, handed over as descriptor 3
/// with LISTEN_PID and LISTEN_FDS; the host, the socket's path and the listener (kept open by the caller).
fn activated(t: &Path, idle: &str) -> (Child, PathBuf, std::os::unix::net::UnixListener) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    let dir = t.join("unit");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("app.sock");
    let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let fd = l.as_raw_fd();
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", r#"LISTEN_PID=$$ LISTEN_FDS=1 exec "$0" app-host --idle-exit "$1""#])
        .arg(env!("CARGO_BIN_EXE_sarina-rs"))
        .arg(idle)
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("SARINA_SESSION_DIR", t.join("sessions"))
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: dup2 and fcntl are async-signal-safe; they put the listener at descriptor 3 in the child only.
    unsafe {
        cmd.pre_exec(move || {
            // when the listener already is 3, dup2 does nothing and its close-on-exec stays: cleared here
            if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    (cmd.spawn().unwrap(), path, l)
}

/// Started by a socket unit: the socket handed over as descriptor 3 is used (nothing is bound), its variables do not
/// reach the run's children, and it is left in place when the host ends (the unit owns it).
#[test]
fn a_socket_handed_over_is_used_and_left_to_the_unit() {
    let t = top("activated");
    let (child, path, l) = activated(&t, "1");
    let c = UnixStream::connect(&path).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut hello = String::new();
    r.read_line(&mut hello).unwrap();
    assert!(hello.starts_with(r#"{"hello":"sarina""#), "{hello}");
    drop(r);
    drop(c);
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success() && err.contains("nothing to do, stopping"), "{err}");
    assert!(path.exists(), "the unit's socket was removed");
    assert!(!t.join("run/labyrinth-sarina").exists(), "a socket of its own was bound");
    drop(l);
    let _ = std::fs::remove_dir_all(&t);
}

/// A connection after the hello, and the lines it reads.
struct Conn {
    w: UnixStream,
    r: BufReader<UnixStream>,
}

impl Conn {
    fn open(sock: &Path) -> Conn {
        let w = UnixStream::connect(sock).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let mut r = BufReader::new(w.try_clone().unwrap());
        let mut hello = String::new();
        r.read_line(&mut hello).unwrap();
        assert!(hello.starts_with(r#"{"hello":"sarina""#), "{hello}");
        (&w).write_all(b"{\"hello\":\"test\",\"protocol\":\"1.0\"}\n").unwrap();
        Conn { w, r }
    }

    fn send(&mut self, line: &str) {
        self.w.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    /// Lines read until one holds `needle` (that one returned); the lines before it in the failure, if it never comes.
    fn until(&mut self, needle: &str) -> String {
        let mut seen = Vec::new();
        loop {
            let mut l = String::new();
            match self.r.read_line(&mut l) {
                Ok(n) if n > 0 => {}
                other => panic!("waiting for {needle}: {other:?} after {seen:#?}"),
            }
            if l.contains(needle) {
                return l;
            }
            seen.push(l);
        }
    }
}

/// The approval id in an `approval_request` line.
fn approval_id(line: &str) -> String {
    let at = line.find(r#""approval_id":""#).unwrap() + r#""approval_id":""#.len();
    line[at..].split('"').next().unwrap().to_owned()
}

/// What a process says it got from the socket: its first line, or its error.
const PEEK: &str =
    "import socket,sys\ns=socket.socket(socket.AF_UNIX)\ns.settimeout(10)\ns.connect(sys.argv[1])\nprint(s.makefile().readline().strip())";

/// A run's own processes cannot talk to the host, even when they leave their parent (a double fork and setsid; the
/// host is a subreaper, so they stay its descendants): their connection is refused before the hello. A process the
/// host did not start still connects.
#[test]
fn what_a_run_starts_cannot_answer_its_own_cards() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("descendants");
    let s = sock(&t);
    let ws = t.join("ws");
    let peek = |out: &str| format!("python3 -I -c {} {} > {} 2>&1", sh_quote(PEEK), s.display(), ws.join(out).display());
    let first = peek("direct.txt");
    // the double fork and setsid, from a script (the shell tool refuses a command whose name is built at run time);
    // the command waits until the process has its own session, as the shell tool kills its own group when it ends
    let marker = ws.join("left");
    let script = t.join("detach.sh");
    std::fs::write(&script, format!(": > {}\nexec {}\n", marker.display(), peek("detached.txt"))).unwrap();
    let second = format!("( setsid sh {} & ) ; until test -e {}; do sleep 0.05; done", script.display(), marker.display());
    let (url, _) = stand_in(move |body| match results(body) {
        0 => Say::Call("bash", format!("{{\"command\":{}}}", json(&first))),
        1 => Say::Call("bash", format!("{{\"command\":{}}}", json(&second))),
        _ => Say::Text("Done."),
    });
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
    cmd.args(["app-host", "--idle-exit", "0", "--cwd"])
        .arg(&ws)
        .arg("--session-dir")
        .arg(t.join("sessions"))
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_ACCESS_TIER", "3")
        .env("OPENAI_BASE_URL", &url)
        .env("OPENAI_API_KEY", "sk-made-up-key-for-the-test")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let host = Ends(cmd.spawn().unwrap());
    let until = Instant::now() + Duration::from_secs(20);
    while !s.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"try the socket"}"#);
    for n in 0..2 {
        let card = c.until(r#""event":"approval_request""#);
        assert!(card.contains(r#""tool_name":"bash""#), "{card}");
        let id = approval_id(&card);
        c.send(&format!(r#"{{"id":{},"op":"approve","approval_id":"{id}","decision":"allow_once"}}"#, 10 + n));
    }
    let done = c.until(r#""event":"done""#);
    let read = |name: &str| {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let got = std::fs::read_to_string(ws.join(name)).unwrap_or_default();
            if got.ends_with('\n') || Instant::now() > until {
                return got;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    for name in ["direct.txt", "detached.txt"] {
        let got = read(name);
        assert!(got.starts_with(r#"{"closing":"#) && got.contains("nothing the host started"), "{name}: {got} ({done})");
    }
    // a process the host did not start
    let out = Command::new("python3").args(["-I", "-c", PEEK]).arg(&s).output().unwrap();
    let got = String::from_utf8_lossy(&out.stdout);
    assert!(got.starts_with(r#"{"hello":"sarina""#), "{got}");
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&t);
}

/// A host that is stopped (SIGTERM, then waited for) when the test ends, passed or not.
struct Ends(Child);

impl Drop for Ends {
    fn drop(&mut self) {
        // SAFETY: SIGTERM to our own child.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let _ = self.0.wait();
    }
}

/// A string single-quoted for sh.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Two hosts started at once on one run-time folder: one listens, the other says another is already listening and
/// ends; the one listening still answers.
#[test]
fn two_hosts_started_at_once() {
    use std::io::Read;
    let t = top("two");
    let mut hosts = [Ends(start(&t, "0")), Ends(start(&t, "0"))];
    let until = Instant::now() + Duration::from_secs(20);
    let ended = loop {
        let done: Vec<usize> = (0..2).filter(|&i| hosts[i].0.try_wait().unwrap().is_some()).collect();
        match done.as_slice() {
            [i] => break *i,
            [] if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            [] => panic!("neither host ended"),
            _ => panic!("both hosts ended"),
        }
    };
    let status = hosts[ended].0.try_wait().unwrap().unwrap();
    let mut err = String::new();
    hosts[ended].0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(status.code(), Some(1), "{err}");
    assert!(err.contains("another app host is already listening"), "{err}");
    assert!(hosts[1 - ended].0.try_wait().unwrap().is_none(), "the one listening ended");
    let until = Instant::now() + Duration::from_secs(20);
    while !sock(&t).exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(Conn::open(&sock(&t)));
    drop(hosts);
    let _ = std::fs::remove_dir_all(&t);
}

/// A council asked in an app run (SAR-159): its requests, to each member and for the comparison, are the session's
/// model calls, counted with its own in the conversation's file. The host builds no tool context of its own; the agent
/// gives each call what is left of the budget, as in a chat.
#[test]
fn a_councils_requests_are_the_sessions_model_calls() {
    let t = top("council");
    let (url, asked) = stand_in(|body| {
        if body.contains("Ask the council") && results(body) == 0 {
            Say::Call("council_ask", r#"{"question":"Which sort is stable?"}"#.into())
        } else if body.contains("Ask the council") {
            Say::Text("Done.")
        } else {
            Say::Text("merge sort")
        }
    });
    let council = t.join("council.json");
    let member = |name: &str| format!(r#"{{"name":"{name}","kind":"openai_compat","base_url":"{url}","model":"made-up"}}"#);
    std::fs::write(&council, format!(r#"{{"members":[{},{}],"synthesizer":"one","timeout_seconds":5}}"#, member("one"), member("two")))
        .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
    cmd.args(["app-host", "--idle-exit", "0", "--cwd"])
        .arg(t.join("ws"))
        .arg("--session-dir")
        .arg(t.join("sessions"))
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_COUNCIL_FILE", &council)
        .env("OPENAI_BASE_URL", &url)
        .env("OPENAI_API_KEY", "sk-made-up-key-for-the-test")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let host = Ends(cmd.spawn().unwrap());
    let s = sock(&t);
    let until = Instant::now() + Duration::from_secs(20);
    while !s.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"Ask the council."}"#);
    let done = c.until(r#""event":"done""#);
    assert!(done.contains(r#""tool_calls":1"#), "{done}");
    // the session's two, the two members and the comparison
    assert_eq!(asked.load(Ordering::SeqCst), 5, "{done}");
    let file = std::fs::read_dir(t.join("sessions"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap();
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains(r#""model_calls": 5"#) || saved.contains(r#""model_calls":5"#), "{saved}");
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&t);
}

/// How long a host may take to end after a signal: the serve loop's quarter second, the run's cancel and the process
/// manager's close (a foreground command is killed at once on the cancel; a background one has two seconds after
/// SIGTERM), with room for a loaded machine.
const SIGNAL_BOUND: Duration = Duration::from_secs(15);

/// Waits for the host's socket (the host must not end first).
fn wait_for_socket(child: &mut Child, s: &Path) {
    let until = Instant::now() + Duration::from_secs(20);
    while !s.exists() {
        assert!(child.try_wait().unwrap().is_none(), "the host ended before it listened");
        assert!(Instant::now() < until, "the host never listened on {}", s.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `sig` sent to the host; its exit code (None: killed by a signal) and how long it took, or a failure past the bound.
fn signal_and_wait(child: &mut Child, sig: i32) -> (Option<i32>, Duration, String) {
    use std::io::Read;
    let t = Instant::now();
    // SAFETY: a signal to our own child.
    unsafe { libc::kill(child.id() as i32, sig) };
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if t.elapsed() > SIGNAL_BOUND {
            // SAFETY: as above.
            unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
            let _ = child.wait();
            panic!("the host did not end within {SIGNAL_BOUND:?} of signal {sig}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let took = t.elapsed();
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    eprintln!("signal {sig}: exit {:?} after {} ms", status.code(), took.as_millis());
    (status.code(), took, err)
}

/// Whether a process is alive: it exists and is not a zombie (a killed child of the host may be one for a moment
/// after the host ends, until init takes it).
fn alive(pid: i32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
    let state = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().next()).unwrap_or("");
    state != "Z" && state != "X"
}

/// Whether `pid` is still alive two seconds from now at the latest (gone or a zombie by then: not alive).
fn still_alive(pid: i32) -> bool {
    let until = Instant::now() + Duration::from_secs(2);
    while alive(pid) {
        if Instant::now() > until {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A host for the signal tests, with the stand-in model at `url` and the access tier `tier`.
fn host_with_model(t: &Path, url: &str, tier: &str) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-rs"));
    cmd.args(["app-host", "--idle-exit", "0", "--cwd"])
        .arg(t.join("ws"))
        .arg("--session-dir")
        .arg(t.join("sessions"))
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_ACCESS_TIER", tier)
        .env("OPENAI_BASE_URL", url)
        .env("OPENAI_API_KEY", "sk-made-up-key-for-the-test")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.spawn().unwrap()
}

/// SIGTERM, SIGINT and SIGHUP end an idle host as its idle end does: exit status 0, its own socket removed.
#[test]
fn a_signal_ends_an_idle_host_as_the_idle_end_does() {
    for (name, sig) in [("term", libc::SIGTERM), ("int", libc::SIGINT), ("hup", libc::SIGHUP)] {
        let t = top(&format!("sig-{name}"));
        let mut host = Ends(start(&t, "0"));
        let s = sock(&t);
        wait_for_socket(&mut host.0, &s);
        let (code, _, err) = signal_and_wait(&mut host.0, sig);
        assert_eq!(code, Some(0), "signal {name}: {err}");
        assert!(!s.exists(), "signal {name}: the socket was left behind");
        let _ = std::fs::remove_dir_all(&t);
    }
}

/// SIGTERM while a run waits on a card: the run is cancelled (the write it asked for never happens), the host ends
/// with status 0 and takes its socket with it.
#[test]
fn sigterm_while_a_run_waits_on_a_card() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs writes (tier 1) in a made-up home");
        return;
    }
    let t = top("sig-card");
    let (url, _) = stand_in(|body| match results(body) {
        0 => Say::Call("write_file", r#"{"path":"a.txt","content":"never"}"#.into()),
        _ => Say::Text("Done."),
    });
    let mut host = Ends(host_with_model(&t, &url, "1"));
    let s = sock(&t);
    wait_for_socket(&mut host.0, &s);
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"write it"}"#);
    let card = c.until(r#""event":"approval_request""#);
    assert!(card.contains(r#""tool_name":"write_file""#), "{card}");
    let (code, _, err) = signal_and_wait(&mut host.0, libc::SIGTERM);
    assert_eq!(code, Some(0), "{err}");
    assert!(!s.exists(), "the socket was left behind");
    assert!(!t.join("ws/a.txt").exists(), "the write the card asked about happened");
    let _ = std::fs::remove_dir_all(&t);
}

/// SIGTERM while an approved command runs, one that ignores SIGTERM (and a child of it that does too): both are
/// gone when the host has ended with status 0, and the socket with them.
#[test]
fn sigterm_while_an_approved_command_ignores_it() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("sig-cmd");
    let ws = t.join("ws");
    let (shell_pid, sleep_pid) = (ws.join("shell.pid"), ws.join("sleep.pid"));
    let command = format!("trap '' TERM; echo $$ > {}; sleep 300 & echo $! > {}; wait", shell_pid.display(), sleep_pid.display());
    let (url, _) = stand_in(move |body| match results(body) {
        0 => Say::Call("bash", format!(r#"{{"command":{},"timeout_seconds":600}}"#, json(&command))),
        _ => Say::Text("Done."),
    });
    let mut host = Ends(host_with_model(&t, &url, "3"));
    let s = sock(&t);
    wait_for_socket(&mut host.0, &s);
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"run it"}"#);
    let card = c.until(r#""event":"approval_request""#);
    assert!(card.contains(r#""tool_name":"bash""#), "{card}");
    c.send(&format!(r#"{{"id":3,"op":"approve","approval_id":"{}","decision":"allow_once"}}"#, approval_id(&card)));
    let pid = |p: &Path| -> i32 {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let got = std::fs::read_to_string(p).unwrap_or_default();
            if got.ends_with('\n') {
                return got.trim().parse().unwrap();
            }
            assert!(Instant::now() < until, "the command never wrote {}", p.display());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let (sh, sl) = (pid(&shell_pid), pid(&sleep_pid));
    assert!(alive(sh) && alive(sl));
    let (code, _, err) = signal_and_wait(&mut host.0, libc::SIGTERM);
    assert_eq!(code, Some(0), "{err}");
    assert!(!s.exists(), "the socket was left behind");
    assert!(!still_alive(sh), "the command's shell ({sh}) outlived the host");
    assert!(!still_alive(sl), "the command's child ({sl}) outlived the host");
    let _ = std::fs::remove_dir_all(&t);
}

/// Started by a socket unit and stopped with SIGTERM: status 0, and the unit's socket left in place.
#[test]
fn sigterm_leaves_a_handed_over_socket_to_the_unit() {
    let t = top("sig-activated");
    let (child, path, l) = activated(&t, "0");
    let mut host = Ends(child);
    drop(Conn::open(&path));
    let (code, _, err) = signal_and_wait(&mut host.0, libc::SIGTERM);
    assert_eq!(code, Some(0), "{err}");
    assert!(path.exists(), "the unit's socket was removed");
    assert!(!t.join("run/labyrinth-sarina").exists(), "a socket of its own was bound");
    drop(l);
    let _ = std::fs::remove_dir_all(&t);
}

/// Lines read until the run's `done` event (returned), each approval card on the way allowed once.
fn allow_until_done(c: &mut Conn) -> String {
    let mut n = 100;
    loop {
        let mut l = String::new();
        match c.r.read_line(&mut l) {
            Ok(k) if k > 0 => {}
            other => panic!("waiting for the run's end: {other:?}"),
        }
        if l.contains(r#""event":"done""#) {
            return l;
        }
        if l.contains(r#""event":"approval_request""#) {
            n += 1;
            c.send(&format!(r#"{{"id":{n},"op":"approve","approval_id":"{}","decision":"allow_once"}}"#, approval_id(&l)));
        }
    }
}

/// A file a command writes, once it ends with a line break (empty after 20 s).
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

/// A command a run starts has no signal blocked: the host blocks SIGINT, SIGTERM and SIGHUP in every thread to take
/// them in one, and a child would keep that mask.
#[test]
fn a_command_the_host_starts_has_no_signal_blocked() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("sigblk");
    let out = t.join("ws/sigblk.txt");
    let command = format!("grep -E '^Sig(Blk|Ign):' /proc/self/status > {}", out.display());
    let (url, _) = stand_in(move |body| match results(body) {
        0 => Say::Call("bash", format!(r#"{{"command":{}}}"#, json(&command))),
        _ => Say::Text("Done."),
    });
    let mut host = Ends(host_with_model(&t, &url, "3"));
    let s = sock(&t);
    wait_for_socket(&mut host.0, &s);
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"run it"}"#);
    let done = allow_until_done(&mut c);
    let got = written(&out);
    assert!(got.contains("SigBlk:\t0000000000000000\n"), "{got:?} ({done})");
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&t);
}

/// When the stand-in model asked for TaskStop and when it got its result; the background process's pid.
#[derive(Clone, Copy, Default)]
struct Stop {
    asked: Option<Instant>,
    answered: Option<Instant>,
    pid: i32,
}

/// TaskStop on a background command that does not ignore SIGTERM (`sleep 300`) ends it at the SIGTERM, well inside the
/// two seconds a command has before SIGKILL, and the process is gone.
#[test]
fn a_stopped_command_ends_at_its_sigterm() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs the shell (tier 3) in a made-up home");
        return;
    }
    let t = top("sigstop");
    let times: std::sync::Arc<std::sync::Mutex<Stop>> = Default::default();
    let seen = times.clone();
    let (url, _) = stand_in(move |body| match results(body) {
        0 => Say::Call("bash", r#"{"command":"sleep 300","run_in_background":true}"#.into()),
        1 => {
            let after = |key: &str| body.split(key).nth(1).unwrap_or_default().to_owned();
            let id: String = after("background process ").chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            let pid: String = after("(pid ").chars().take_while(char::is_ascii_digit).collect();
            let mut g = seen.lock().unwrap();
            g.pid = pid.parse().unwrap_or(0);
            g.asked = Some(Instant::now());
            Say::Call("TaskStop", format!(r#"{{"task_id":{}}}"#, json(&id)))
        }
        _ => {
            seen.lock().unwrap().answered.get_or_insert_with(Instant::now);
            Say::Text("Done.")
        }
    });
    let mut host = Ends(host_with_model(&t, &url, "3"));
    let s = sock(&t);
    wait_for_socket(&mut host.0, &s);
    let mut c = Conn::open(&s);
    c.send(r#"{"id":1,"op":"events"}"#);
    c.until(r#""id":1"#);
    c.send(r#"{"id":2,"op":"start","prompt":"start it, then stop it"}"#);
    let done = allow_until_done(&mut c);
    let Stop { asked, answered, pid } = *times.lock().unwrap();
    assert!(pid > 0, "no background process was started ({done})");
    let took = answered.expect("TaskStop never answered") - asked.expect("TaskStop was never called");
    eprintln!("TaskStop took {} ms", took.as_millis());
    assert!(took < Duration::from_secs(1), "TaskStop took {took:?}: the command did not end at its SIGTERM ({done})");
    assert!(!still_alive(pid), "the stopped command ({pid}) is still running");
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&t);
}

// ---- the workspace (SAR-172) ---------------------------------------------------------------------------------------

/// `sarina-rs app-host --idle-exit 1 ARGS` in the world at `t` (HOME `t/home`), under umask 0, at access tier `tier`
/// with the stand-in model at `url` ("" none); `wrap` is put before the binary (a user namespace's set-up).
fn workspace_host(t: &Path, wrap: &[&str], args: &[&std::ffi::OsStr], url: &str, tier: &str) -> Child {
    common::needs_test_hooks();
    let mut cmd = Command::new(wrap.first().copied().unwrap_or(env!("CARGO_BIN_EXE_sarina-rs")));
    if !wrap.is_empty() {
        cmd.args(&wrap[1..]).arg(env!("CARGO_BIN_EXE_sarina-rs"));
    }
    cmd.args(["app-host", "--idle-exit", "1", "--session-dir"])
        .arg(t.join("sessions"))
        .args(args)
        .env_clear()
        .env("HOME", t.join("home"))
        .env("XDG_RUNTIME_DIR", t.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("SARINA_CONTAINED_PATH", t.join("no-lock"))
        .env("SARINA_ACCESS_TIER", tier)
        .env("OPENAI_BASE_URL", if url.is_empty() { "http://127.0.0.1:9/v1" } else { url })
        .env("OPENAI_API_KEY", "sk-made-up-key-for-the-test")
        .env("OPENAI_MODEL", "made-up-model")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: umask only changes the child's mask before it runs the program.
    unsafe {
        cmd.pre_exec(|| {
            libc::umask(0);
            Ok(())
        });
    }
    cmd.spawn().unwrap()
}

/// The host's `workspace` (from `state`), and what it wrote to stderr once it ended idle.
fn workspace_of(mut child: Child, t: &Path) -> (String, String) {
    wait_for_socket(&mut child, &sock(t));
    let ws = {
        let mut c = Conn::open(&sock(t));
        c.send(r#"{"id":1,"op":"state"}"#);
        let state = c.until(r#""id":1"#);
        let at = state.find(r#""workspace":""#).expect(&state) + r#""workspace":""#.len();
        state[at..].split('"').next().unwrap().to_owned()
    };
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success() && err.contains("nothing to do, stopping"), "{err}");
    (ws, err)
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().mode() & 0o7777
}

/// With no `--cwd`, the host works in ~/Documents/Sarina, made (with ~/Documents) 0700 under umask 0, and says
/// nothing about it; named with `--cwd` it is the same folder, used as it is.
#[test]
fn the_default_workspace_is_made_0700_and_used() {
    let t = top("ws-default");
    let ws = t.join("home/Documents/Sarina");
    let (got, err) = workspace_of(workspace_host(&t, &[], &[], "", "0"), &t);
    assert_eq!(got, ws.to_string_lossy());
    assert_eq!((mode(&t.join("home/Documents")), mode(&ws)), (0o700, 0o700));
    assert!(!err.contains("couldn't use"), "{err}");
    let (got, err) = workspace_of(workspace_host(&t, &[], &["--cwd".as_ref(), ws.as_os_str()], "", "0"), &t);
    assert_eq!(got, ws.to_string_lossy());
    assert!(!err.contains("couldn't use"), "{err}");
    let _ = std::fs::remove_dir_all(&t);
}

/// The desktop's documents folder is followed, and a start of the host leaves nothing in ~/Documents/Sarina that would
/// keep the workspace there; a folder that can't be used is named in one line.
#[test]
fn the_default_workspace_follows_the_desktops_documents_folder() {
    let t = top("ws-desktop");
    let (got, _) = workspace_of(workspace_host(&t, &[], &[], "", "0"), &t);
    assert_eq!(got, t.join("home/Documents/Sarina").to_string_lossy());
    std::fs::create_dir_all(t.join("home/.config")).unwrap();
    let dirs = |value: &str| std::fs::write(t.join("home/.config/user-dirs.dirs"), format!("XDG_DOCUMENTS_DIR=\"{value}\"\n")).unwrap();
    dirs("$HOME/Dokumente");
    let (got, err) = workspace_of(workspace_host(&t, &[], &[], "", "0"), &t);
    assert_eq!(got, t.join("home/Dokumente/Sarina").to_string_lossy());
    assert_eq!((mode(&t.join("home/Dokumente")), mode(&t.join("home/Dokumente/Sarina"))), (0o700, 0o700));
    assert!(!err.contains("couldn't use"), "{err}");
    dirs("$HOME/.config");
    let (got, err) = workspace_of(workspace_host(&t, &[], &[], "", "0"), &t);
    assert_eq!(got, t.join("home/Documents/Sarina").to_string_lossy());
    assert_eq!(err.lines().filter(|l| l.contains("couldn't use") && l.contains("home/Documents/Sarina instead")).count(), 1, "{err}");
    let _ = std::fs::remove_dir_all(&t);
}

/// A documents folder outside the home folder, a disk's say, is used too (in a mount namespace of the test's own, with a
/// file system of this account's at /mnt).
#[test]
fn a_documents_folder_on_another_disk_is_used() {
    let mount = "mount -t tmpfs -o mode=755 tmpfs /mnt && mkdir -m 755 /mnt/disk && exec \"$@\"";
    let wrap = ["/usr/bin/unshare", "-r", "-m", "--", "/usr/bin/sh", "-c", mount, "sh"];
    let probe = Command::new(wrap[0]).args(&wrap[1..]).arg("/usr/bin/true").env_clear().env("HOME", common::home::top()).output();
    if !probe.is_ok_and(|o| o.status.success()) {
        eprintln!("SKIPPED: no user namespaces here (unshare -r -m), so there is no other disk");
        return;
    }
    let t = top("ws-disk");
    std::fs::create_dir_all(t.join("home/.config")).unwrap();
    std::fs::write(t.join("home/.config/user-dirs.dirs"), "XDG_DOCUMENTS_DIR=\"/mnt/disk/Papers\"\n").unwrap();
    let (got, err) = workspace_of(workspace_host(&t, &wrap, &[], "", "0"), &t);
    assert_eq!(got, "/mnt/disk/Papers/Sarina", "{err}");
    assert!(!t.join("home/Documents").exists() && !err.contains("couldn't use"), "{err}");
    let _ = std::fs::remove_dir_all(&t);
}

/// A link at ~/Documents/Sarina is refused and left alone: the host works in the home folder and says why in one line.
#[test]
fn a_link_at_the_default_workspace_falls_back_to_the_home_folder() {
    let t = top("ws-link");
    std::fs::create_dir_all(t.join("home/Documents")).unwrap();
    std::os::unix::fs::symlink(t.join("ws"), t.join("home/Documents/Sarina")).unwrap();
    let (got, err) = workspace_of(workspace_host(&t, &[], &[], "", "0"), &t);
    assert_eq!(got, t.join("home").to_string_lossy());
    let lines: Vec<&str> = err.lines().filter(|l| l.contains("couldn't use")).collect();
    assert_eq!(lines.len(), 1, "{err}");
    assert!(lines[0].contains("Documents/Sarina is a symbolic link") && lines[0].contains("asks before every change to a file"), "{err}");
    assert!(std::fs::symlink_metadata(t.join("home/Documents/Sarina")).unwrap().file_type().is_symlink());
    let _ = std::fs::remove_dir_all(&t);
}

/// A folder of another account at ~/Documents/Sarina, or at ~/Documents, is refused: in a user namespace of its own
/// (where this account is root), a root-owned folder of the machine is mounted there, which is nobody's in it.
#[test]
fn another_accounts_folder_falls_back_to_the_home_folder() {
    let probe = Command::new("/usr/bin/unshare")
        .args(["-r", "-m", "/usr/bin/true"])
        .env_clear()
        .env("HOME", common::home::top().join("home"))
        .output();
    if !probe.is_ok_and(|o| o.status.success()) {
        eprintln!("SKIPPED: no user namespaces here (unshare -r -m), so no folder can be another account's");
        return;
    }
    for at in ["Documents/Sarina", "Documents"] {
        let t = top("ws-foreign");
        let target = t.join("home").join(at);
        std::fs::create_dir_all(&target).unwrap();
        let mount = "mount --bind /usr/share \"$1\" && shift && exec \"$@\"";
        let target_s = target.to_str().unwrap();
        let wrap = ["/usr/bin/unshare", "-r", "-m", "--", "/usr/bin/sh", "-c", mount, "sh", target_s];
        let (got, err) = workspace_of(workspace_host(&t, &wrap, &[], "", "0"), &t);
        assert_eq!(got, t.join("home").to_string_lossy(), "{at}: {err}");
        assert!(
            err.contains(&format!("/{at} belongs to another account")) && err.contains("Sarina works in your home folder"),
            "{at}: {err}"
        );
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0, "{at}: something was made in the mount point");
        let _ = std::fs::remove_dir_all(&t);
    }
}

/// `--cwd` the home folder is still possible, and a write there offers no grant for the rest of the task (the
/// production host has no home folder of its own in its settings: the scope must use the account's); nothing is made
/// in ~/Documents.
#[test]
fn an_explicit_home_workspace_offers_no_task_grant() {
    if Path::new("/etc/heimdall/grants.json").exists() {
        eprintln!("skipped: Heimdall's grant gate is on here, and this test needs writes (tier 1) in a made-up home");
        return;
    }
    let t = top("ws-home");
    let (url, _) = stand_in(|body| match results(body) {
        0 => Say::Call("write_file", r#"{"path":"a.txt","content":"never"}"#.into()),
        _ => Say::Text("Done."),
    });
    let home = t.join("home");
    let mut host = Ends(workspace_host(&t, &[], &["--cwd".as_ref(), home.as_os_str()], &url, "1"));
    wait_for_socket(&mut host.0, &sock(&t));
    let mut c = Conn::open(&sock(&t));
    c.send(r#"{"id":1,"op":"state"}"#);
    let state = c.until(r#""id":1"#);
    assert!(state.contains(&format!(r#""workspace":"{}""#, home.display())), "{state}");
    c.send(r#"{"id":2,"op":"events"}"#);
    c.until(r#""id":2"#);
    c.send(r#"{"id":3,"op":"start","prompt":"write it"}"#);
    let card = c.until(r#""event":"approval_request""#);
    assert!(card.contains(r#""tool_name":"write_file""#), "{card}");
    assert!(card.contains(r#""choices":["allow_once","deny"]"#), "{card}");
    c.send(&format!(r#"{{"id":4,"op":"approve","approval_id":"{}","decision":"deny"}}"#, approval_id(&card)));
    c.until(r#""event":"done""#);
    assert!(!home.join("a.txt").exists());
    assert!(!home.join("Documents").exists(), "the default workspace was made for --cwd ~");
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&t);
}
