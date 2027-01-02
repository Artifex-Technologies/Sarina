//! SAR-171: the core's conversation marker (`src/convmark.rs`) in made-up run-time folders: made, refreshed and removed;
//! never through a link (under the marker's name, at `labyrinth-sarina`, at the run-time folder itself) and never on a
//! named pipe; what Heimdall's check counts (its rules copied below from Heimdall's `advisor.rs`, `Conversations`); and
//! the interactive `sarina chat`, which keeps one while it runs and removes it when it ends, at `/exit` and at Ctrl-C.
//! SAR-269: the marker of one turn, which Heimdall does not count, kept by `sarina resume ID PROMPT`, the service and the
//! web console while they go on with a saved conversation; and what the console does not delete.

use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};

use sarina::convmark;

mod common;
use common::Top;

/// Heimdall's check, as its `Conversations::open` makes it: under ROOT (`/run/user`), every account's
/// `labyrinth-sarina` folder, every name that starts with `conv-` and ends with `.session`, the newest of its time and
/// its `.last`'s (links followed, as `std::fs::metadata` does); it counts while that is less than ten minutes old.
fn heimdall_sees(root: &Path) -> Vec<PathBuf> {
    let longest = Duration::from_secs(600);
    let now = SystemTime::now();
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut out = Vec::new();
    for account in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = account.path().join("labyrinth-sarina");
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = f.file_name();
            let Some(name) = name.to_str().filter(|n| n.starts_with("conv-") && n.ends_with(".session")) else { continue };
            let last = modified(&dir.join(name)).max(modified(&dir.join(format!("{name}.last"))));
            let Some(age) = last.map(|t| now.duration_since(t).unwrap_or_default()) else { continue };
            if age < longest {
                out.push(dir.join(name));
            }
        }
    }
    out
}

/// A made-up `/run/user` with one account's run-time folder in it.
fn runtime(top: &Top) -> (PathBuf, PathBuf) {
    let root = top.dir("runuser");
    // SAFETY: getuid has no preconditions.
    let rt = top.dir(&format!("runuser/{}", unsafe { libc::getuid() }));
    (root, rt)
}

fn age(p: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::symlink_metadata(p).unwrap().modified().unwrap()
}

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_owned()
}

/// Made empty and private, counted by Heimdall's check; an old one is made fresh again; removed; a name Heimdall would
/// not read, or one with a folder in it, is refused.
#[test]
fn a_marker_is_made_refreshed_and_removed_and_heimdall_counts_it() {
    let top = Top::new("convmark-basic");
    let (root, rt) = runtime(&top);
    assert!(heimdall_sees(&root).is_empty());
    assert!(convmark::keep(&s(&rt), convmark::HOST));
    let m = rt.join("labyrinth-sarina").join(convmark::HOST);
    let md = std::fs::symlink_metadata(&m).unwrap();
    assert!(md.file_type().is_file() && md.len() == 0);
    assert_eq!(md.mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(rt.join("labyrinth-sarina")).unwrap().mode() & 0o777, 0o700);
    assert_eq!(heimdall_sees(&root), vec![m.clone()]);
    // ten minutes and more without a refresh: Heimdall stops counting it; kept again, it counts
    age(&m, 601);
    assert!(heimdall_sees(&root).is_empty());
    assert!(convmark::keep(&s(&rt), convmark::HOST));
    assert_eq!(heimdall_sees(&root), vec![m.clone()]);
    assert_eq!(std::fs::read(&m).unwrap(), b"", "a refresh wrote into the marker");
    convmark::remove(&s(&rt), convmark::HOST);
    assert!(!m.exists());
    assert!(heimdall_sees(&root).is_empty());
    for bad in ["app.session", "conv-.session", "conv-x.sessions", "conv-../x.session", "conv-a/b.session"] {
        assert!(!convmark::keep(&s(&rt), bad), "{bad}");
    }
    assert_eq!(common::names(&rt.join("labyrinth-sarina")), Vec::<String>::new());
    // removing where there is no folder makes none
    let bare = top.dir("bare");
    convmark::remove(&s(&bare), convmark::HOST);
    assert_eq!(common::names(&bare), Vec::<String>::new(), "removing made a folder");
    assert!(!convmark::keep("relative/run", convmark::HOST));
    assert!(!convmark::keep("", convmark::HOST));
}

/// What the markers say about one conversation (SAR-236): in it, perhaps in it, or not; only fresh ones of this account,
/// never the app host's own, and never read through a link.
#[test]
fn elsewhere_reads_the_other_programs_markers() {
    use convmark::{elsewhere, Elsewhere::*};
    let top = Top::new("convmark-elsewhere");
    let (_, rt) = runtime(&top);
    let run = s(&rt);
    assert_eq!(elsewhere(&run, "one", None), Free, "no folder");
    let dir = top.dir(&format!("{}/labyrinth-sarina", rt.strip_prefix(&top.0).unwrap().display()));
    let put = |name: &str, held: &str| {
        let _ = std::fs::remove_file(dir.join(name));
        std::fs::write(dir.join(name), held).unwrap();
        dir.join(name)
    };
    // the asking program's own says nothing; to another program the app host's is one like any other
    put(convmark::HOST, "one");
    assert_eq!((elsewhere(&run, "one", Some(convmark::HOST)), elsewhere(&run, "one", None)), (Free, InUse));
    std::fs::remove_file(dir.join(convmark::HOST)).unwrap();
    let m = put("conv-voice.session", "one\n");
    assert_eq!((elsewhere(&run, "one", None), elsewhere(&run, "two", None)), (InUse, Free));
    // no conversation named yet, or not an id: it may be any
    for held in ["", "../one", "one\ntwo"] {
        put("conv-voice.session", held);
        assert_eq!(elsewhere(&run, "one", None), Unknown, "{held:?}");
    }
    std::fs::write(&m, b"\xff\xfe").unwrap();
    assert_eq!(elsewhere(&run, "one", None), Unknown, "not text");
    // another marker that does name it decides
    put("conv-chat.1-0.session", "one");
    assert_eq!(elsewhere(&run, "one", None), InUse);
    std::fs::remove_file(dir.join("conv-chat.1-0.session")).unwrap();
    // an old one counts no more, unless its `.last` is fresh
    put("conv-voice.session", "one");
    age(&m, 601);
    assert_eq!(elsewhere(&run, "one", None), Free);
    let last = put("conv-voice.session.last", "{}");
    assert_eq!(elsewhere(&run, "one", None), InUse);
    age(&last, 601);
    assert_eq!(elsewhere(&run, "one", None), Free);
    std::fs::remove_file(&last).unwrap();
    // a link, a folder: no marker of a program's
    std::fs::remove_file(&m).unwrap();
    std::os::unix::fs::symlink(top.write("outside/marker", "one"), &m).unwrap();
    assert_eq!(elsewhere(&run, "one", None), Free, "read through a link");
    std::fs::remove_file(&m).unwrap();
    std::fs::create_dir(&m).unwrap();
    assert_eq!(elsewhere(&run, "one", None), Free, "a folder");
}

/// A program that is one saved conversation names it in its own marker, and not through a link put there.
#[test]
fn a_marker_names_its_conversation() {
    let top = Top::new("convmark-note");
    let (_, rt) = runtime(&top);
    let run = s(&rt);
    let once = convmark::Once::start(&run, "chat", Duration::from_secs(60)).unwrap();
    let dir = rt.join("labyrinth-sarina");
    let m = dir.join(common::names(&dir).pop().unwrap());
    once.note("a-longer-id");
    once.note("one");
    assert_eq!(std::fs::read_to_string(&m).unwrap(), "one");
    assert_eq!(convmark::elsewhere(&run, "one", None), convmark::Elsewhere::InUse);
    once.note("");
    assert_eq!(convmark::elsewhere(&run, "one", None), convmark::Elsewhere::Unknown);
    once.note(convmark::NONE);
    assert_eq!(convmark::elsewhere(&run, "one", None), convmark::Elsewhere::Free);
    let target = top.write("outside/target", "keep me");
    std::fs::remove_file(&m).unwrap();
    std::os::unix::fs::symlink(&target, &m).unwrap();
    once.note("one");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
}

/// A link under the marker's name: not followed, not written, not removed; what it points at keeps its content and time.
#[test]
fn a_link_at_the_marker_is_refused() {
    let top = Top::new("convmark-link");
    let (root, rt) = runtime(&top);
    let target = top.write("outside/target", "keep me");
    age(&target, 1200);
    let before = mtime(&target);
    std::fs::create_dir(rt.join("labyrinth-sarina")).unwrap();
    let m = rt.join("labyrinth-sarina").join(convmark::HOST);
    std::os::unix::fs::symlink(&target, &m).unwrap();
    assert!(!convmark::keep(&s(&rt), convmark::HOST));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
    assert_eq!(mtime(&target), before, "the link's target was touched");
    convmark::remove(&s(&rt), convmark::HOST);
    assert!(std::fs::symlink_metadata(&m).unwrap().file_type().is_symlink(), "the link was removed");
    assert!(heimdall_sees(&root).is_empty());
    // a dangling link: nothing is made where it points
    std::fs::remove_file(&m).unwrap();
    let nowhere = top.0.join("outside/made-through-the-link");
    std::os::unix::fs::symlink(&nowhere, &m).unwrap();
    assert!(!convmark::keep(&s(&rt), convmark::HOST));
    assert!(!nowhere.exists(), "a file was made through a dangling link");
    // a named pipe: not waited on, left as it is
    std::fs::remove_file(&m).unwrap();
    let c = std::ffi::CString::new(s(&m)).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let t = Instant::now();
    assert!(!convmark::keep(&s(&rt), convmark::HOST));
    convmark::remove(&s(&rt), convmark::HOST);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(std::os::unix::fs::FileTypeExt::is_fifo(&std::fs::symlink_metadata(&m).unwrap().file_type()));
}

/// The markers' folder or the run-time folder named through a link: no marker, and nothing is made where it points.
#[test]
fn a_linked_folder_is_refused() {
    let top = Top::new("convmark-folders");
    let (_, rt) = runtime(&top);
    let elsewhere = top.dir("outside/folder");
    std::os::unix::fs::symlink(&elsewhere, rt.join("labyrinth-sarina")).unwrap();
    assert!(!convmark::keep(&s(&rt), convmark::HOST));
    assert!(convmark::Once::start(&s(&rt), "chat", Duration::from_secs(60)).is_none());
    assert_eq!(common::names(&elsewhere), Vec::<String>::new(), "a marker was made through the linked folder");

    let real = top.dir("realrun");
    let linked = top.0.join("runlink");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    assert!(!convmark::keep(&s(&linked), convmark::HOST));
    assert!(convmark::Once::start(&s(&linked), "chat", Duration::from_secs(60)).is_none());
    assert_eq!(common::names(&real), Vec::<String>::new(), "something was made through the linked run-time folder");
    // the same folder named directly is fine
    assert!(convmark::keep(&s(&real), convmark::HOST));
}

/// A program's own marker: a name of its own Heimdall counts, kept fresh by its thread, removed when dropped.
#[test]
fn a_once_marker_lives_as_long_as_it_is_held() {
    let top = Top::new("convmark-once");
    let (root, rt) = runtime(&top);
    let once = convmark::Once::start(&s(&rt), "chat", Duration::from_millis(100)).unwrap();
    let name = once.name().to_owned();
    assert!(name.starts_with(&format!("conv-chat.{}-", std::process::id())) && name.ends_with(".session"), "{name}");
    let m = rt.join("labyrinth-sarina").join(&name);
    assert_eq!(heimdall_sees(&root), vec![m.clone()]);
    age(&m, 1200);
    assert!(heimdall_sees(&root).is_empty());
    let until = Instant::now() + Duration::from_secs(10);
    while heimdall_sees(&root).is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(heimdall_sees(&root), vec![m.clone()], "not refreshed");
    drop(once);
    assert!(!m.exists());
    assert!(heimdall_sees(&root).is_empty());
}

/// The interactive `sarina chat` in a made-up home and run-time folder: a marker of its own while it waits for a line,
/// counted by Heimdall's check, gone after `/exit`; the same after Ctrl-C at the prompt.
#[test]
fn the_interactive_chat_keeps_a_marker_while_it_runs() {
    for how in ["exit", "ctrl-c"] {
        let top = Top::new(&format!("convmark-chat-{how}"));
        let (root, rt) = runtime(&top);
        let more = [
            ("XDG_RUNTIME_DIR", s(&rt)),
            ("OPENAI_BASE_URL", "http://127.0.0.1:9/v1".to_owned()),
            ("OPENAI_MODEL", "made-up-model".to_owned()),
        ];
        let more: Vec<(&str, &str)> = more.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let mut child = common::sarina(&top, &["chat", "--no-auto-memory-review"], &more)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while heimdall_sees(&root).is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = heimdall_sees(&root);
        assert_eq!(seen.len(), 1, "{how}: no marker while the chat runs");
        let name = seen[0].file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with(&format!("conv-chat.{}-", child.id())), "{name}");
        // the input stays open until the program has ended: its end would end the chat too
        let mut input = child.stdin.take().unwrap();
        if how == "exit" {
            input.write_all(b"/exit\n").unwrap();
        } else {
            // SAFETY: kill on our own child's pid.
            unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        }
        let out = child.wait_with_output().unwrap();
        drop(input);
        let code = out.status.code();
        assert_eq!(code, Some(if how == "exit" { 0 } else { 130 }), "{how}: {}", common::shown(&out.stderr));
        assert_eq!(common::names(&rt.join("labyrinth-sarina")), Vec::<String>::new(), "{how}: the marker was left");
    }
}

/// The interactive chat's marker names its conversation (SAR-236): none before the first question, the saved session's id
/// after it, so the app host does not delete that one while the chat is open.
#[test]
fn the_interactive_chat_names_its_conversation() {
    use convmark::{elsewhere, Elsewhere};
    let top = Top::new("convmark-chat-names");
    let (root, rt) = runtime(&top);
    let body = serde_json::json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hello"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
    .to_string();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let answer = || vec![common::Step::Send(format!("{head}{body}").into_bytes())];
    let srv = common::raw_seq((0..4).map(|_| answer()).collect(), None);
    let sessions = top.dir("sessions");
    let (run, url, dir) = (s(&rt), format!("http://{}/v1", srv.addr), s(&sessions));
    let more = [
        ("XDG_RUNTIME_DIR", run.as_str()),
        ("OPENAI_BASE_URL", &url),
        ("OPENAI_MODEL", "made-up-model"),
        ("SARINA_CONTEXT_DISCOVERY", "0"),
        ("SARINA_SESSION_NOTES", "0"),
    ];
    let mut child = common::sarina(&top, &["chat", "--no-auto-memory-review", "--session-dir", &dir], &more)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let wait = |ok: &dyn Fn(&str) -> bool| {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let held = heimdall_sees(&root).first().and_then(|m| std::fs::read_to_string(m).ok()).unwrap_or_default();
            if ok(&held) || Instant::now() > until {
                return held;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(wait(&|h| !h.is_empty()), convmark::NONE);
    assert_eq!(elsewhere(&run, "one", None), Elsewhere::Free, "an open chat without a conversation holds up no other");
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"hello\n").unwrap();
    let id = wait(&|h| h.len() > 1);
    assert!(sessions.join(format!("{id}.json")).is_file(), "{id:?}: {:?}", common::names(&sessions));
    assert_eq!((elsewhere(&run, &id, None), elsewhere(&run, "one", None)), (Elsewhere::InUse, Elsewhere::Free));
    input.write_all(b"/exit\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", common::shown(&out.stderr));
    assert_eq!(elsewhere(&run, &id, None), Elsewhere::Free);
}

/// The marker of one turn names its conversation and is not counted by Heimdall's check; the one of a program that was
/// killed counts for nothing and is removed by the next.
#[test]
fn a_turns_marker_is_for_deletions_and_not_for_heimdall() {
    use convmark::{elsewhere, Elsewhere, Once};
    let top = Top::new("convmark-turn");
    let (root, rt) = runtime(&top);
    let (run, dir) = (s(&rt), rt.join("labyrinth-sarina"));
    let turn = Once::turn(&run, "service", "one").unwrap();
    let name = turn.name().to_owned();
    assert!(name.starts_with(&format!("turn-service.{}-", std::process::id())) && name.ends_with(".session"), "{name}");
    assert_eq!(common::names(&dir), vec![name.clone()]);
    assert_eq!(std::fs::symlink_metadata(dir.join(&name)).unwrap().mode() & 0o777, 0o600);
    assert!(heimdall_sees(&root).is_empty(), "Heimdall's own question would hold up its advisories");
    assert_eq!((elsewhere(&run, "one", None), elsewhere(&run, "two", None)), (Elsewhere::InUse, Elsewhere::Free));
    // old, it counts no more, as any marker
    age(&dir.join(&name), 601);
    assert_eq!(elsewhere(&run, "one", None), Elsewhere::Free);
    // a program that is gone
    let mut gone = std::process::Command::new("/bin/true").spawn().unwrap();
    let pid = gone.id();
    gone.wait().unwrap();
    let left = dir.join(format!("turn-resume.{pid}-7.session"));
    std::fs::write(&left, "two").unwrap();
    assert_eq!(elsewhere(&run, "two", None), Elsewhere::Free, "a killed program holds its conversation");
    let second = Once::turn(&run, "console", "one").unwrap();
    assert!(!left.exists() && dir.join(&name).exists(), "{:?}", common::names(&dir));
    drop(second);
    drop(turn);
    assert_eq!(common::names(&dir), Vec::<String>::new());
    // no usable folder: no marker, and nothing is made
    assert!(Once::turn("", "service", "one").is_none() && Once::turn("relative", "service", "one").is_none());
}

/// The markers' names, each with what it holds.
type Held = Vec<(String, String)>;

/// A stand-in for the model that says what the markers were while it was asked: for every request the names in the
/// markers' folder with what each holds, and whether Heimdall's check counted one.
struct Watched {
    url: String,
    seen: std::sync::Arc<std::sync::Mutex<Vec<(Held, bool)>>>,
}

fn watched(root: &Path, rt: &Path) -> Watched {
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", ln.local_addr().unwrap());
    let seen = std::sync::Arc::<std::sync::Mutex<Vec<_>>>::default();
    let (root, dir, out) = (root.to_owned(), rt.join("labyrinth-sarina"), seen.clone());
    let body = serde_json::json!({"id": "c", "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hello"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
    .to_string();
    std::thread::spawn(move || {
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            let (head, _) = request(&mut c);
            if head.starts_with("POST") {
                let names = if dir.exists() { common::names(&dir) } else { Vec::new() };
                let held = names.iter().map(|n| (n.clone(), std::fs::read_to_string(dir.join(n)).unwrap())).collect();
                out.lock().unwrap().push((held, !heimdall_sees(&root).is_empty()));
            }
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n";
            let _ = c.write_all(format!("{head}Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    Watched { url, seen }
}

impl Watched {
    /// The one request made since the last look: its markers, none of them counted by Heimdall.
    fn one(&self) -> Held {
        let mut seen = std::mem::take(&mut *self.seen.lock().unwrap());
        assert_eq!(seen.len(), 1, "{seen:?}");
        let (held, counted) = seen.pop().unwrap();
        assert!(!counted, "Heimdall would hold its advisories: {held:?}");
        held
    }
}

/// An HTTP request's head and body.
fn request(c: &mut std::net::TcpStream) -> (String, String) {
    use std::io::{BufRead, Read};
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut r = std::io::BufReader::new(c);
    let (mut head, mut n) = (String::new(), 0usize);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            n = v.trim().parse().unwrap_or_else(|_| panic!("{k}: {v}"));
        }
        head.push_str(&line);
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

/// The service or the console as a program of its own, ended with the test.
struct Running {
    child: std::process::Child,
    addr: String,
    /// the console's, from the address it prints
    token: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn running(top: &Top, args: &[&str], env: &[(&str, &str)], says: &str) -> Running {
    use std::io::BufRead;
    let mut child = common::sarina(top, args, env).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut err = std::io::BufReader::new(child.stderr.take().unwrap());
    let rest = loop {
        let mut line = String::new();
        assert!(err.read_line(&mut line).unwrap() > 0, "ended before it said where it listens");
        if let Some(rest) = line.strip_prefix(says) {
            break rest.trim_end().to_owned();
        }
    };
    // what it writes later is read, so that it never waits for that
    std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
    let (addr, more) = rest.split_once(['/', ' ']).unwrap();
    Running { child, addr: addr.to_owned(), token: more.strip_prefix("?t=").unwrap_or_default().to_owned() }
}

impl Running {
    /// A request's status and answer (HTTP/1.0: not in chunks, and the connection closed after it).
    fn ask(&self, method: &str, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let mut c = std::net::TcpStream::connect(&self.addr).unwrap();
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let (addr, token, n) = (&self.addr, &self.token, body.len());
        let head = format!("{method} {path} HTTP/1.0\r\nHost: {addr}\r\nX-Sarina-Token: {token}\r\n");
        c.write_all(format!("{head}Content-Type: application/json\r\nContent-Length: {n}\r\n\r\n{body}").as_bytes()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut answer = String::new();
        std::io::Read::read_to_string(&mut c, &mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap())
    }
}

/// The one marker a turn of `kind` in the conversation `id` keeps.
fn assert_turn(held: &[(String, String)], kind: &str, id: &str) {
    assert_eq!(held.len(), 1, "{kind}: {held:?}");
    assert!(held[0].0.starts_with(&format!("turn-{kind}.")) && held[0].1 == id, "{kind}: {held:?}, not {id}");
}

/// `sarina resume ID PROMPT`, the service and the web console name the saved conversation they are in while the model is
/// asked, without holding up Heimdall, and leave nothing behind (SAR-269). A new conversation needs no marker: its file is
/// written when the turn is over.
#[test]
fn every_turn_in_a_saved_conversation_names_it() {
    let top = Top::new("convmark-turns");
    let (root, rt) = runtime(&top);
    let dir = rt.join("labyrinth-sarina");
    let model = watched(&root, &rt);
    let (run, sessions, scratch) = (s(&rt), s(&top.dir("sessions")), s(&top.dir("scratch")));
    let env = [
        ("XDG_RUNTIME_DIR", run.as_str()),
        ("OPENAI_BASE_URL", &model.url),
        ("OPENAI_MODEL", "made-up-model"),
        ("SARINA_CONTEXT_DISCOVERY", "0"),
        ("SARINA_SESSION_NOTES", "0"),
    ];
    let once = |args: &[&str]| {
        let out = common::sarina(&top, args, &env).stdin(Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", common::shown(&out.stderr));
    };
    once(&["chat", "--session-dir", &sessions, "hello"]);
    assert_eq!(model.one(), [], "a new conversation");
    let id = common::names(Path::new(&sessions)).pop().unwrap().strip_suffix(".json").unwrap().to_owned();
    once(&["resume", "--session-dir", &sessions, &id, "and then?"]);
    assert_turn(&model.one(), "resume", &id);
    assert_eq!(common::names(&dir), Vec::<String>::new(), "resume left its marker");

    let args = ["service", "--port", "0", "--session-dir", &sessions, "--scratchpad-root", &scratch];
    let service = running(&top, &args, &env, "sarina service listening on http://");
    let (code, made) = service.ask("POST", "/v1/sessions", serde_json::json!({"cwd": top.s("ws"), "tool_allowlist": []}));
    assert_eq!(code, 200, "{made}");
    let chat = format!("/v1/sessions/{}/chat", made["session_id"].as_str().unwrap());
    let (code, first) = service.ask("POST", &chat, serde_json::json!({"prompt": "hello"}));
    assert_eq!((code, model.one()), (200, vec![]), "{first}");
    // the same session goes on, and then another conversation is named
    let (code, _) = service.ask("POST", &chat, serde_json::json!({"prompt": "and then?"}));
    assert_eq!(code, 200);
    assert_turn(&model.one(), "service", first["session_id"].as_str().unwrap());
    let (code, _) = service.ask("POST", &chat, serde_json::json!({"prompt": "and then?", "resume_session_id": id}));
    assert_eq!(code, 200);
    assert_turn(&model.one(), "service", &id);
    assert_eq!(common::names(&dir), Vec::<String>::new(), "the service left its marker");

    let args = ["gui", "--port", "0", "--no-browser", "--session-dir", &sessions];
    let console = running(&top, &args, &env, "sarina gui: http://");
    let (code, answer) = console.ask("POST", "/api/chat", serde_json::json!({"prompt": "hello"}));
    assert_eq!((code, model.one()), (200, vec![]), "{answer}");
    let (code, answer) = console.ask("POST", "/api/chat", serde_json::json!({"prompt": "and then?", "resume_session_id": id}));
    assert_eq!(code, 200, "{answer}");
    assert_turn(&model.one(), "console", &id);
    assert_eq!(common::names(&dir), Vec::<String>::new(), "the console left its marker");
}

/// The console does not delete a conversation another program is in, nor any while one of them names none, nor through a
/// link; the app host's own marker counts like any other (SAR-269).
#[test]
fn the_console_deletes_no_conversation_in_use() {
    let top = Top::new("convmark-console");
    let (_, rt) = runtime(&top);
    let run = s(&rt);
    let sessions = top.dir("sessions");
    let srv = common::raw_seq(vec![vec![common::Step::Hold]], None);
    let url = format!("http://{}/v1", srv.addr);
    let env = [("XDG_RUNTIME_DIR", run.as_str()), ("OPENAI_BASE_URL", &url), ("OPENAI_MODEL", "made-up-model")];
    let console = running(&top, &["gui", "--port", "0", "--no-browser", "--session-dir", &s(&sessions)], &env, "sarina gui: http://");
    let file = top.write("sessions/one.json", "{}");
    let notes = top.write("sessions/one.notes.md", "notes");
    let two = top.write("sessions/two.json", "{}");
    let delete = |id: &str| console.ask("DELETE", &format!("/api/sessions/{id}"), serde_json::Value::Null);
    let marker =
        |name: &str, held: &str| top.write(&format!("{}/labyrinth-sarina/{name}", rt.strip_prefix(&top.0).unwrap().display()), held);
    // the console's own run is in a new conversation, which has no name yet
    std::thread::scope(|sc| {
        let chat = sc.spawn(|| console.ask("POST", "/api/chat", serde_json::json!({"prompt": "hello"})));
        let until = Instant::now() + Duration::from_secs(20);
        while srv.seen.lock().unwrap().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (code, why) = delete("one");
        assert_eq!((code, file.exists()), (409, true), "{why}");
        assert!(why["detail"].as_str().unwrap().contains("just starting a conversation"), "{why}");
        console.ask("POST", "/api/chat/cancel", serde_json::json!({}));
        chat.join().unwrap();
    });
    for name in ["conv-voice.session", convmark::HOST, &format!("turn-service.{}-1.session", std::process::id())] {
        let m = marker(name, "one");
        let (code, why) = delete("one");
        assert_eq!(code, 409, "{name}: {why}");
        assert!(why["detail"].as_str().unwrap().starts_with("that conversation is open somewhere else"), "{name}: {why}");
        marker(name, "");
        assert_eq!((delete("one").0, delete("two").0), (409, 409), "{name}");
        assert!(file.exists() && notes.exists() && two.exists(), "{name}");
        std::fs::remove_file(m).unwrap();
    }
    let m = marker("conv-voice.session", "one");
    assert_eq!((delete("one").0, delete("two").0), (409, 200));
    assert!(file.exists() && !two.exists());
    std::fs::remove_file(m).unwrap();
    // a link under the notes' name: nothing of the conversation goes, and what it points at stays
    let target = top.write("outside/notes", "keep me");
    std::fs::remove_file(&notes).unwrap();
    std::os::unix::fs::symlink(&target, &notes).unwrap();
    assert_eq!(delete("one").0, 409);
    assert!(file.exists() && target.exists());
    std::fs::remove_file(&notes).unwrap();
    assert_eq!((delete("one").0, delete("one").0), (200, 404));
    assert!(!file.exists());
}
