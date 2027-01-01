//! SAR-171: the core's conversation marker (`src/convmark.rs`) in made-up run-time folders: made, refreshed and removed;
//! never through a link (under the marker's name, at `labyrinth-sarina`, at the run-time folder itself) and never on a
//! named pipe; what Heimdall's check counts (its rules copied below from Heimdall's `advisor.rs`, `Conversations`); and
//! the interactive `sarina chat`, which keeps one while it runs and removes it when it ends, at `/exit` and at Ctrl-C.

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
    assert_eq!(elsewhere(&run, "one"), Free, "no folder");
    let dir = top.dir(&format!("{}/labyrinth-sarina", rt.strip_prefix(&top.0).unwrap().display()));
    let put = |name: &str, held: &str| {
        let _ = std::fs::remove_file(dir.join(name));
        std::fs::write(dir.join(name), held).unwrap();
        dir.join(name)
    };
    // the app host's own says nothing
    put(convmark::HOST, "one");
    assert_eq!(elsewhere(&run, "one"), Free);
    let m = put("conv-voice.session", "one\n");
    assert_eq!((elsewhere(&run, "one"), elsewhere(&run, "two")), (InUse, Free));
    // no conversation named yet, or not an id: it may be any
    for held in ["", "../one", "one\ntwo"] {
        put("conv-voice.session", held);
        assert_eq!(elsewhere(&run, "one"), Unknown, "{held:?}");
    }
    std::fs::write(&m, b"\xff\xfe").unwrap();
    assert_eq!(elsewhere(&run, "one"), Unknown, "not text");
    // another marker that does name it decides
    put("conv-chat.1-0.session", "one");
    assert_eq!(elsewhere(&run, "one"), InUse);
    std::fs::remove_file(dir.join("conv-chat.1-0.session")).unwrap();
    // an old one counts no more, unless its `.last` is fresh
    put("conv-voice.session", "one");
    age(&m, 601);
    assert_eq!(elsewhere(&run, "one"), Free);
    let last = put("conv-voice.session.last", "{}");
    assert_eq!(elsewhere(&run, "one"), InUse);
    age(&last, 601);
    assert_eq!(elsewhere(&run, "one"), Free);
    std::fs::remove_file(&last).unwrap();
    // a link, a folder: no marker of a program's
    std::fs::remove_file(&m).unwrap();
    std::os::unix::fs::symlink(top.write("outside/marker", "one"), &m).unwrap();
    assert_eq!(elsewhere(&run, "one"), Free, "read through a link");
    std::fs::remove_file(&m).unwrap();
    std::fs::create_dir(&m).unwrap();
    assert_eq!(elsewhere(&run, "one"), Free, "a folder");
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
    assert_eq!(convmark::elsewhere(&run, "one"), convmark::Elsewhere::InUse);
    once.note("");
    assert_eq!(convmark::elsewhere(&run, "one"), convmark::Elsewhere::Unknown);
    once.note(convmark::NONE);
    assert_eq!(convmark::elsewhere(&run, "one"), convmark::Elsewhere::Free);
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
    assert_eq!(elsewhere(&run, "one"), Elsewhere::Free, "an open chat without a conversation holds up no other");
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"hello\n").unwrap();
    let id = wait(&|h| h.len() > 1);
    assert!(sessions.join(format!("{id}.json")).is_file(), "{id:?}: {:?}", common::names(&sessions));
    assert_eq!((elsewhere(&run, &id), elsewhere(&run, "one")), (Elsewhere::InUse, Elsewhere::Free));
    input.write_all(b"/exit\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", common::shown(&out.stderr));
    assert_eq!(elsewhere(&run, &id), Elsewhere::Free);
}
