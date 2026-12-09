//! The folder of the saved sessions is not the model's to write: `write_file`, `edit_file` and the bash guard's
//! redirections and `tee` refuse a path in it, wherever this run keeps it inside the workspace (the default folder, one
//! named by `--session-dir`, one reached through a link, one that does not exist yet), and reading a saved session
//! stays allowed. Everything else under `.port_sessions` (the scratchpad) is written as before. The file tools know
//! the folder by what it is too: under another name (a second mount) it is kept, and so is a hard link elsewhere to a
//! file in it. A session folder that is the workspace itself keeps its session files alone. Made-up workspaces in the
//! temporary folder; the handlers are called as the registry calls them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sarina::goany::Any;
use sarina::tools::destructive::{check_destructive, check_destructive_keeping};
use sarina::tools::exec::bash;
use sarina::tools::files::{edit_file, read_file, write_file};
use sarina::tools::fsutil::session_store;
use sarina::tools::registry::{Context, Output, ToolError};

const SESSION: &str = r#"{"session_id":"s1","messages":[{"role":"user","content":"the real question"}]}"#;

/// A made-up workspace (its path with links followed) that holds a saved session and its notes in `sessions`
/// (relative to the workspace).
fn workspace(name: &str, sessions: &str) -> PathBuf {
    let top = std::env::temp_dir().join(format!("sarina-session-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(top.join("ws").join(sessions)).unwrap();
    let ws = top.join("ws").canonicalize().unwrap();
    std::fs::write(ws.join(sessions).join("s1.json"), SESSION).unwrap();
    std::fs::write(ws.join(sessions).join("s1.notes.md"), "## Notes\nthe real notes\n").unwrap();
    ws
}

fn done(ws: &std::path::Path) {
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

fn ctx(ws: &std::path::Path, session_directory: &str) -> Context {
    let mut tc = Context { root: ws.to_str().unwrap().to_owned(), session_directory: session_directory.to_owned(), ..Context::default() };
    tc.permissions.allow_file_write = true;
    tc.permissions.allow_shell_commands = true;
    tc
}

fn args(pairs: &[(&str, &str)]) -> BTreeMap<String, Any> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), Any::String((*v).to_owned()))).collect()
}

fn refusal(out: &Output) -> String {
    match &out.error {
        Some(ToolError::Denied(e) | ToolError::Failed(e)) => e.clone(),
        None => String::new(),
    }
}

const KEPT: &str = "it is in the folder of the saved sessions";

#[test]
fn the_file_tools_do_not_write_a_saved_session() {
    let ws = workspace("files", ".port_sessions/agent");
    let tc = ctx(&ws, "");
    let file = ws.join(".port_sessions/agent/s1.json");
    let abs = file.to_str().unwrap().to_owned();
    // an existing session, its notes, a new session, a file in a folder below: by a relative path, an absolute one, one
    // with `..` in it
    for path in [
        ".port_sessions/agent/s1.json",
        abs.as_str(),
        "src/../.port_sessions/agent/s1.json",
        ".port_sessions/agent/s1.notes.md",
        ".port_sessions/agent/planted.json",
        ".port_sessions/agent/deeper/planted.json",
    ] {
        let out = write_file(&args(&[("path", path), ("content", "{\"session_id\":\"planted\"}")]), &tc);
        assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
    }
    for path in [".port_sessions/agent/s1.json", abs.as_str(), ".port_sessions/agent/s1.notes.md"] {
        let out = edit_file(&args(&[("path", path), ("old_text", "real"), ("new_text", "planted")]), &tc);
        assert!(refusal(&out).contains(KEPT), "edit_file {path}: {out:?}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SESSION);
    assert_eq!(std::fs::read_to_string(ws.join(".port_sessions/agent/s1.notes.md")).unwrap(), "## Notes\nthe real notes\n");
    assert!(!ws.join(".port_sessions/agent/planted.json").exists() && !ws.join(".port_sessions/agent/deeper").exists());
    // reading the transcript stays allowed, and so does writing everywhere else, the scratchpad beside it included
    let out = read_file(&args(&[("path", ".port_sessions/agent/s1.json")]), &tc);
    assert!(out.error.is_none() && out.content.contains("the real question"), "{out:?}");
    for path in [".port_sessions/scratchpad/s1/work.txt", ".port_sessions/agent.txt", "agent/s1.json", "notes.md"] {
        let out = write_file(&args(&[("path", path), ("content", "fine\n")]), &tc);
        assert!(out.error.is_none(), "write_file {path}: {out:?}");
        assert_eq!(std::fs::read_to_string(ws.join(path)).unwrap(), "fine\n");
    }
    let out = edit_file(&args(&[("path", "notes.md"), ("old_text", "fine"), ("new_text", "edited")]), &tc);
    assert!(out.error.is_none(), "{out:?}");
    done(&ws);
}

/// The folder is this run's: one named with `--session-dir` inside the workspace is kept, the default one is then a
/// folder like any other, and a link in the workspace that leads into the folder is followed.
#[test]
fn the_folder_kept_is_the_one_this_run_saves_to() {
    let ws = workspace("named", "state/sessions");
    let named = ws.join("state/sessions");
    let tc = ctx(&ws, named.to_str().unwrap());
    let out = write_file(&args(&[("path", "state/sessions/s1.json"), ("content", "x")]), &tc);
    assert!(refusal(&out).contains(KEPT), "{out:?}");
    let out = write_file(&args(&[("path", ".port_sessions/agent/free.json"), ("content", "x")]), &tc);
    assert!(out.error.is_none(), "the default folder is not this run's session folder: {out:?}");
    // a link to the folder, and a link to a file in it
    std::os::unix::fs::symlink(&named, ws.join("door")).unwrap();
    std::os::unix::fs::symlink(named.join("s1.json"), ws.join("alias.json")).unwrap();
    for path in ["door/s1.json", "door/new.json", "alias.json"] {
        let out = write_file(&args(&[("path", path), ("content", "x")]), &tc);
        assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
    }
    let out = edit_file(&args(&[("path", "alias.json"), ("old_text", "real"), ("new_text", "planted")]), &tc);
    assert!(refusal(&out).contains(KEPT), "{out:?}");
    assert_eq!(std::fs::read_to_string(named.join("s1.json")).unwrap(), SESSION);
    assert!(!named.join("new.json").exists());
    // the session folder is itself a link to a folder elsewhere in the workspace: both names are kept
    std::fs::create_dir_all(ws.join("real-store")).unwrap();
    std::os::unix::fs::symlink(ws.join("real-store"), ws.join("store")).unwrap();
    let tc = ctx(&ws, ws.join("store").to_str().unwrap());
    for path in ["store/a.json", "real-store/a.json"] {
        let out = write_file(&args(&[("path", path), ("content", "x")]), &tc);
        assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
    }
    assert!(!ws.join("real-store/a.json").exists());
    done(&ws);
}

/// Before the first session is saved the folder does not exist; a file written there would be read back as a session
/// by `resume`, so it is refused all the same. A session folder that is the workspace itself, or holds it, keeps
/// nothing apart: every file of the workspace would be refused otherwise.
#[test]
fn a_folder_not_made_yet_is_kept_and_the_workspace_itself_is_not() {
    let ws = workspace("early", "elsewhere");
    let tc = ctx(&ws, "");
    assert!(!ws.join(".port_sessions").exists());
    // a file under the folder's own name would keep every session from being saved
    for path in [".port_sessions/agent/planted.json", ".port_sessions/agent"] {
        let out = write_file(&args(&[("path", path), ("content", "x")]), &tc);
        assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
    }
    assert!(!ws.join(".port_sessions").exists());
    for dir in [ws.clone(), ws.parent().unwrap().to_owned()] {
        assert_eq!(session_store(ws.to_str().unwrap(), dir.to_str().unwrap()), Vec::<Vec<u8>>::new());
        let tc = ctx(&ws, dir.to_str().unwrap());
        let out = write_file(&args(&[("path", "package.json"), ("content", "{}")]), &tc);
        assert!(out.error.is_none(), "{out:?}");
    }
    assert_eq!(session_store("", ""), Vec::<Vec<u8>>::new(), "no workspace, nothing to keep");
    done(&ws);
}

#[test]
fn a_redirection_or_tee_does_not_write_a_saved_session() {
    let ws = workspace("shell", ".port_sessions/agent");
    let root = ws.to_str().unwrap();
    let kept = session_store(root, "");
    std::os::unix::fs::symlink(ws.join(".port_sessions/agent"), ws.join("door")).unwrap();
    std::os::unix::fs::symlink(ws.join(".port_sessions/agent/s1.json"), ws.join("alias.json")).unwrap();
    let why = |c: &str| String::from_utf8_lossy(&check_destructive_keeping(c.as_bytes(), root.as_bytes(), &kept).reason).into_owned();
    let abs = format!("echo x > {root}/.port_sessions/agent/s1.json");
    for command in [
        "echo x > .port_sessions/agent/s1.json",
        "echo x >> .port_sessions/agent/s1.json",
        "echo x >| ./.port_sessions/agent/new.json",
        abs.as_str(),
        "echo x | tee .port_sessions/agent/s1.json",
        "echo x | tee -a notes.txt .port_sessions/agent/s1.notes.md",
        "cd .port_sessions/agent && echo x > s1.json",
        "cd .port_sessions && echo x > agent/s1.json",
        "(cd .port_sessions/agent; cat > new.json) < notes.txt",
        "bash -c 'echo x > .port_sessions/agent/s1.json'",
        "echo x > door/s1.json",
        "cd door && echo x > new.json",
        "echo x > alias.json",
        "echo x > src/../.port_sessions/agent/s1.json",
    ] {
        let reason = why(command);
        assert!(reason.contains("in the folder of the saved sessions"), "{command}: {reason:?}");
        // the guard is the kept folder's: without one the same command is the workspace's own business
        assert!(!check_destructive(command.as_bytes(), root.as_bytes()).blocked, "{command}");
    }
    for command in [
        "cat .port_sessions/agent/s1.json",
        "grep -c question < .port_sessions/agent/s1.json",
        "echo x > .port_sessions/scratchpad/work.txt",
        "echo x > .port_sessions/agent.txt",
        "cd .port_sessions/scratchpad && echo x > s1.json",
        "echo x | tee notes.txt",
        "cat .port_sessions/agent/s1.json > copy.json",
    ] {
        assert_eq!(why(command), "", "{command}");
    }
    // the bash tool asks the guard with this run's session folder, and the file is as it was
    let tc = ctx(&ws, "");
    let out = bash(&args(&[("command", "echo '{}' > .port_sessions/agent/s1.json")]), &tc, None);
    let reason = refusal(&out);
    assert!(
        reason.starts_with("refused: a redirection writes to .port_sessions/agent/s1.json, in the folder of the saved sessions"),
        "{out:?}"
    );
    assert_eq!(std::fs::read_to_string(ws.join(".port_sessions/agent/s1.json")).unwrap(), SESSION);
    done(&ws);
}

/// A second name of a saved session (a hard link) anywhere in the workspace is the session's file: the file tools
/// write through a name, so the transcript would change under its own.
#[test]
fn a_hard_link_to_a_saved_session_is_not_written() {
    let ws = workspace("hardlink", ".port_sessions/agent");
    let tc = ctx(&ws, "");
    std::fs::hard_link(ws.join(".port_sessions/agent/s1.json"), ws.join("innocent.txt")).unwrap();
    std::fs::hard_link(ws.join(".port_sessions/agent/s1.notes.md"), ws.join("todo.md")).unwrap();
    // two names for a file that is no session: written as before
    std::fs::write(ws.join("one.txt"), "one\n").unwrap();
    std::fs::hard_link(ws.join("one.txt"), ws.join("two.txt")).unwrap();
    for path in ["innocent.txt", "todo.md"] {
        let _ = read_file(&args(&[("path", path)]), &tc);
        let out = write_file(&args(&[("path", path), ("content", "{\"session_id\":\"s1\",\"messages\":[]}")]), &tc);
        assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
        let out = edit_file(&args(&[("path", path), ("old_text", "real"), ("new_text", "planted")]), &tc);
        assert!(refusal(&out).contains(KEPT), "edit_file {path}: {out:?}");
    }
    assert_eq!(std::fs::read_to_string(ws.join(".port_sessions/agent/s1.json")).unwrap(), SESSION);
    assert_eq!(std::fs::read_to_string(ws.join(".port_sessions/agent/s1.notes.md")).unwrap(), "## Notes\nthe real notes\n");
    let _ = read_file(&args(&[("path", "two.txt")]), &tc);
    let out = edit_file(&args(&[("path", "two.txt"), ("old_text", "one"), ("new_text", "two")]), &tc);
    assert!(out.error.is_none(), "{out:?}");
    done(&ws);
}

/// Where the session folder is the workspace itself (or holds it), the folder cannot be closed, and the session files
/// in it are kept alone: `<id>.json` and `<id>.notes.md` of an id Sarina makes or of a session saved there, and a
/// second name of one. Every other file of the workspace is written as before.
#[test]
fn a_session_folder_that_is_the_workspace_keeps_its_session_files() {
    let ws = workspace("open", "");
    // a whole session file: under a name Sarina did not make, a file is a session's when it is read as one
    let whole = r#"{"session_id":"s1","model_config":{"model":"m"},"runtime_config":{"cwd":"/w"},"system_prompt_parts":[],
        "user_context":{},"system_context":{},"messages":[{"role":"user","content":"the real question"}],"turns":1,"tool_calls":0}"#;
    std::fs::write(ws.join("s1.json"), whole).unwrap();
    let made = "0123456789abcdef0123456789abcdef";
    std::fs::write(ws.join(format!("{made}.json")), "{}").unwrap();
    std::fs::write(ws.join("package.json"), "{\"name\":\"x\"}\n").unwrap();
    std::fs::hard_link(ws.join("s1.json"), ws.join("innocent.txt")).unwrap();
    {
        let dir = ws.to_str().unwrap();
        let tc = ctx(&ws, dir);
        let new_made = "fedcba9876543210fedcba9876543210.json";
        for path in
            ["s1.json", "s1.notes.md", "./src/../s1.json", &format!("{made}.json"), &format!("{made}.notes.md"), new_made, "innocent.txt"]
        {
            let _ = read_file(&args(&[("path", path)]), &tc);
            let out = write_file(&args(&[("path", path), ("content", "{\"session_id\":\"s1\",\"messages\":[]}")]), &tc);
            assert!(refusal(&out).contains(KEPT), "write_file {path} with the session folder {dir}: {out:?}");
        }
        let out = edit_file(&args(&[("path", "s1.json"), ("old_text", "real"), ("new_text", "planted")]), &tc);
        assert!(refusal(&out).contains(KEPT), "{out:?}");
        assert_eq!(std::fs::read_to_string(ws.join("s1.json")).unwrap(), whole);
        assert!(!ws.join(new_made).exists());
        // the workspace's own files, a JSON file and notes among them, and a folder below
        let _ = read_file(&args(&[("path", "package.json")]), &tc);
        for path in ["package.json", "other.notes.md", "src/s1.json", "readme.md"] {
            let out = write_file(&args(&[("path", path), ("content", "{\"name\":\"y\"}\n")]), &tc);
            assert!(out.error.is_none(), "write_file {path} with the session folder {dir}: {out:?}");
        }
    }
    done(&ws);
}

/// The folder is known by what it is, not only by its path: reached under another name (a second mount of it, a file
/// system that ignores case) it is still the folder of the saved sessions. The inner half runs in a view of the
/// system (bubblewrap) where the folder is mounted a second time in the workspace; where such a view cannot be made
/// the test says SKIPPED (a failure when SARINA_CHECKS_NEED_SANDBOX=1, as CI sets it).
#[test]
fn the_folder_under_another_name_is_kept() {
    if let Ok(ws) = std::env::var("SARINA_TEST_SECOND_MOUNT") {
        let ws = PathBuf::from(ws);
        let tc = ctx(&ws, "");
        for path in ["second/s1.json", "second/new.json", "second/deeper/new.json"] {
            let out = write_file(&args(&[("path", path), ("content", "x")]), &tc);
            assert!(refusal(&out).contains(KEPT), "write_file {path}: {out:?}");
        }
        let out = write_file(&args(&[("path", "third/new.json"), ("content", "x")]), &tc);
        assert!(out.error.is_none(), "{out:?}");
        println!("SECOND MOUNT CHECKED");
        return;
    }
    let ws = workspace("mount", ".port_sessions/agent");
    std::fs::create_dir_all(ws.join("second")).unwrap();
    std::fs::create_dir_all(ws.join("third")).unwrap();
    let out = std::process::Command::new("bwrap")
        .args(["--dev-bind", "/", "/", "--bind"])
        .arg(ws.join(".port_sessions/agent"))
        .arg(ws.join("second"))
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "the_folder_under_another_name_is_kept", "--nocapture", "--test-threads", "1"])
        .env("SARINA_TEST_SECOND_MOUNT", &ws)
        .output();
    let said =
        out.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)).unwrap_or_default();
    let made = !said.contains("bwrap:") && out.is_ok();
    if !made {
        assert!(std::env::var("SARINA_CHECKS_NEED_SANDBOX").unwrap_or_default() != "1", "no second mount could be made: {said}");
        println!("SKIPPED: no view of the system with a second mount could be made ({})", said.trim());
        done(&ws);
        return;
    }
    assert!(out.unwrap().status.success() && said.contains("SECOND MOUNT CHECKED"), "{said}");
    assert_eq!(std::fs::read_to_string(ws.join(".port_sessions/agent/s1.json")).unwrap(), SESSION);
    assert!(!ws.join(".port_sessions/agent/new.json").exists() && !ws.join(".port_sessions/agent/deeper").exists());
    done(&ws);
}
