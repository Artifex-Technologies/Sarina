//! Go's TestSessionReadsRefusePipesAndHugeFiles and TestSearchSkipsNamedPipes (2026-11-12): a named pipe under a session
//! file's name is refused at once (not waited on), a file past the bound is not read; Load, MigrateDir and the session
//! search agree.

use std::ffi::CString;
use std::time::Duration;

use sarina::session::readfile::{load_by_id, read_regular, MAX_FILE_BYTES};

fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("{what} waited on a named pipe"))
}

#[test]
fn session_reads_refuse_pipes_and_huge_files() {
    let dir = std::env::temp_dir().join(format!("sarina-session-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pipe = CString::new(dir.join("pipe.json").to_string_lossy().into_owned()).unwrap();
    // SAFETY: mkfifo on a path this test made
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let huge = dir.join("huge.json");
    std::fs::File::create(&huge).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    let d = dir.to_string_lossy().into_owned();

    let d2 = d.clone();
    let err = within("load_by_id", move || load_by_id(&d2, "pipe").err().unwrap());
    assert_eq!(err, format!("{d}/pipe.json is not a regular file"));
    assert_eq!(load_by_id(&d, "huge").err().unwrap(), format!("{d}/huge.json is larger than {MAX_FILE_BYTES} bytes; not read"));
    assert!(load_by_id(&d, "absent").err().unwrap().ends_with("absent.json: no such file or directory"));
    let d2 = d.clone();
    let (r, err) = within("migrate_dir", move || sarina::session::save::migrate_dir(&d2, true, &|_: &str| String::new()));
    assert!(err.is_none());
    assert_eq!((r.skipped, r.scanned), (2, 0));
    assert_eq!(read_regular(huge.to_string_lossy().as_bytes(), 1 << 40).unwrap().len() as u64, MAX_FILE_BYTES + 1);

    std::fs::write(dir.join("b.json"), r#"{"messages":[{"role":"user","content":"where is the blue widget"}]}"#).unwrap();
    std::fs::remove_file(&huge).unwrap();
    let d2 = d.clone();
    let hits = within("the session search", move || sarina::sessionsearch::search("blue widget", &d2, 5).len());
    assert_eq!(hits, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

fn session_text(id: &str) -> String {
    format!(
        r#"{{"session_id":{},"model_config":{{"model":"m"}},"runtime_config":{{"cwd":"/w"}},"system_prompt_parts":[],
        "user_context":{{}},"system_context":{{}},"messages":[],"turns":0,"tool_calls":0}}"#,
        serde_json::Value::String(id.to_owned())
    )
}

/// Not in Go: a session is loaded by an id a session is stored under and nothing else. The id is joined into the
/// folder's path, so one with a separator or a dot is refused before the folder is looked at: under each such name
/// lies a named pipe or a good session, and neither is opened.
#[test]
fn an_id_that_is_no_session_id_is_refused_before_any_file_is_read() {
    let top = std::env::temp_dir().join(format!("sarina-session-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let dir = top.join("sessions");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let d = dir.to_string_lossy().into_owned();
    // good sessions where the ids point: beside the folder, below it, under a name with a dot
    std::fs::write(top.join("x.json"), session_text("x")).unwrap();
    std::fs::write(dir.join("sub/y.json"), session_text("y")).unwrap();
    std::fs::write(dir.join("a.b.json"), session_text("a.b")).unwrap();
    std::fs::write(dir.join("..json"), session_text(".")).unwrap();
    let long = "x".repeat(65);
    std::fs::write(dir.join(format!("{long}.json")), session_text(&long)).unwrap();
    // and a pipe that a read would wait on
    let pipe = CString::new(top.join("pipe.json").to_string_lossy().into_owned()).unwrap();
    // SAFETY: mkfifo on a path this test made
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let abs = top.join("x").to_string_lossy().into_owned();
    for id in ["../x", "../pipe", "sub/y", "./sub/y", abs.as_str(), "a.b", ".", "..", "", long.as_str(), "x y", "x\ny", "x\0", "é"] {
        let (d2, id2) = (d.clone(), id.to_owned());
        let err = within("load_by_id", move || load_by_id(&d2, &id2).err()).unwrap_or_else(|| panic!("{id:?} was loaded"));
        assert!(err.starts_with("session id "), "{id:?}: {err}");
        assert!(!err.contains(&d), "{id:?}: the folder was looked at: {err}");
        assert!(err.chars().all(|c| !c.is_control()) && err.len() < 400, "{id:?}: {err:?}");
    }
    // an id of the grammar is loaded
    std::fs::write(dir.join("Good_id-1.json"), session_text("Good_id-1")).unwrap();
    assert_eq!(load_by_id(&d, "Good_id-1").unwrap().id, "Good_id-1");
    let _ = std::fs::remove_dir_all(&top);
}

/// Not in Go: the id inside a session file names the notes that are read into the conversation and the file the
/// session is saved to. A file that holds another id than its own name is not a session, whatever the other id is.
#[test]
fn a_file_that_holds_another_sessions_id_is_not_loaded() {
    let dir = std::env::temp_dir().join(format!("sarina-session-inner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_string_lossy().into_owned();
    std::fs::write(dir.join("other.json"), session_text("other")).unwrap();
    let esc = format!("x\u{1b}[2J\n{}", "y".repeat(5000));
    for inner in ["other", "Demo", "demo ", "demo.json", "../other", "", esc.as_str()] {
        std::fs::write(dir.join("demo.json"), session_text(inner)).unwrap();
        let err = load_by_id(&d, "demo").err().unwrap_or_else(|| panic!("demo.json with the id {inner:?} was loaded"));
        if inner.is_empty() {
            assert_eq!(err, "session_id must be a non-empty string");
            continue;
        }
        assert!(
            err.starts_with("the file holds the session id \"") && err.ends_with(", not \"demo\": a session file names only itself"),
            "{err}"
        );
        assert!(err.chars().all(|c| !c.is_control()) && err.len() < 400, "{inner:?}: {err:?}");
    }
    // a link is followed as before, to a file that holds the link's own name as its id; a link to another session is not
    std::fs::create_dir_all(dir.join("far")).unwrap();
    std::fs::write(dir.join("far/linked.json"), session_text("linked")).unwrap();
    std::os::unix::fs::symlink(dir.join("far/linked.json"), dir.join("linked.json")).unwrap();
    std::os::unix::fs::symlink(dir.join("other.json"), dir.join("alias.json")).unwrap();
    assert_eq!(load_by_id(&d, "linked").unwrap().id, "linked");
    assert!(load_by_id(&d, "alias").is_err());
    assert_eq!(load_by_id(&d, "other").unwrap().id, "other");
    let _ = std::fs::remove_dir_all(&dir);
}
