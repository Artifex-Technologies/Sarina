//! The file tools' guards where they differ from Go on purpose (docs/RUST_PORT.md): a read that failed lets no
//! `write_file` replace the file, the edit-loop guard counts failures in a row and not changes that worked, and
//! `grep_search` says which files it did not search to their end.

use std::collections::BTreeMap;
use std::io::Write;

use sarina::goany::Any;
use sarina::gojson;
use sarina::gopath;
use sarina::tools::files::file_tools;
use sarina::tools::registry::{Context, Registry};

fn workspace(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("sarina-tool-checks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    String::from_utf8(gopath::eval_symlinks(dir.to_str().unwrap().as_bytes()).unwrap()).unwrap()
}

fn context(ws: &str) -> Context {
    let mut tc = Context { root: ws.to_owned(), max_output_chars: 12000, ..Context::default() };
    tc.permissions.allow_file_write = true;
    tc
}

fn args(json: &str) -> Option<BTreeMap<String, Any>> {
    gojson::unmarshal_any(json.as_bytes()).0.into_object().ok()
}

/// One call: whether it worked, and its text.
fn call(reg: &Registry, tc: &Context, tool: &str, json: &str) -> (bool, String) {
    let r = reg.execute(tool, args(json), tc);
    (r.ok, r.content)
}

#[test]
fn a_failed_read_does_not_unlock_an_overwrite() {
    let ws = workspace("failed-read");
    let reg = Registry::new(file_tools());
    let mut tc = context(&ws);
    // under the whole-file bound, but its numbered lines are more than a line-range read gathers: the read fails
    let mut f = std::fs::File::create(format!("{ws}/many.txt")).unwrap();
    let chunk = "x\n".repeat(1 << 16);
    for _ in 0..80 {
        f.write_all(chunk.as_bytes()).unwrap();
    }
    drop(f);
    let before = std::fs::metadata(format!("{ws}/many.txt")).unwrap().len();

    tc.step = 1;
    let (ok, text) = call(&reg, &tc, "read_file", r#"{"path":"many.txt","start_line":1}"#);
    assert!(!ok && text.contains("ask for fewer lines"), "{text}");
    tc.step = 2;
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"many.txt","content":"all new"}"#);
    assert!(!ok && text.contains("already has content you have not read"), "{text}");
    assert_eq!(std::fs::metadata(format!("{ws}/many.txt")).unwrap().len(), before, "the file is as it was");

    // and in the same step: the failed read is no read, so it is the unread-content refusal, not the same-step one
    std::fs::write(format!("{ws}/gone.txt"), "old text\n").unwrap();
    let mut perms = std::fs::metadata(format!("{ws}/many.txt")).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o644);
    tc.step = 3;
    let (ok, _) = call(&reg, &tc, "read_file", r#"{"path":"many.txt","start_line":1}"#);
    assert!(!ok);
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"many.txt","content":"all new"}"#);
    assert!(!ok && text.contains("already has content you have not read"), "{text}");

    // a read that gave its text still unlocks, in a later step
    tc.step = 4;
    let (ok, text) = call(&reg, &tc, "read_file", r#"{"path":"gone.txt"}"#);
    assert!(ok && text.contains("old text"), "{text}");
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"gone.txt","content":"new text"}"#);
    assert!(!ok && text.contains("in the same step"), "{text}");
    tc.step = 5;
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"gone.txt","content":"new text"}"#);
    assert!(ok, "{text}");
    assert_eq!(std::fs::read_to_string(format!("{ws}/gone.txt")).unwrap(), "new text\n");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn the_edit_loop_guard_counts_failures_in_a_row() {
    let ws = workspace("edit-loop");
    let reg = Registry::new(file_tools());
    let tc = context(&ws);
    std::fs::write(format!("{ws}/a.txt"), "value 0\n").unwrap();
    std::fs::write(format!("{ws}/b.txt"), "other\n").unwrap();

    // many changes that work, to one file, in one session: none is refused
    for i in 0..12 {
        let (ok, text) =
            call(&reg, &tc, "edit_file", &format!(r#"{{"path":"a.txt","old_text":"value {i}","new_text":"value {}"}}"#, i + 1));
        assert!(ok, "edit {}: {text}", i + 1);
    }
    assert_eq!(std::fs::read_to_string(format!("{ws}/a.txt")).unwrap(), "value 12\n");
    for i in 0..8 {
        let (ok, text) = call(&reg, &tc, "write_file", &format!(r#"{{"path":"mine.txt","content":"version {i}"}}"#));
        assert!(ok, "write {}: {text}", i + 1);
    }

    // six failed attempts in a row: the sixth is refused, and so is what follows, a correct edit too
    for i in 1..=5 {
        let (ok, text) = call(&reg, &tc, "edit_file", r#"{"path":"a.txt","old_text":"not there","new_text":"x"}"#);
        assert!(!ok && text.contains("old_text was not found"), "attempt {i}: {text}");
    }
    let (ok, text) = call(&reg, &tc, "edit_file", r#"{"path":"a.txt","old_text":"not there","new_text":"x"}"#);
    assert!(!ok && text.starts_with("refusing attempt 6 to change a.txt"), "{text}");
    let (ok, text) = call(&reg, &tc, "edit_file", r#"{"path":"a.txt","old_text":"value 12","new_text":"value 13"}"#);
    assert!(!ok && text.starts_with("refusing attempt 7 to change a.txt"), "{text}");
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"a.txt","content":"value 13"}"#);
    assert!(!ok && text.starts_with("refusing attempt 8 to change a.txt"), "{text}");
    assert_eq!(std::fs::read_to_string(format!("{ws}/a.txt")).unwrap(), "value 12\n");

    // another file has its own count, and a change that works in between starts the count again
    for round in 0..3 {
        for i in 1..=4 {
            let (ok, text) = call(&reg, &tc, "edit_file", r#"{"path":"b.txt","old_text":"not there","new_text":"x"}"#);
            assert!(!ok && text.contains("old_text was not found"), "round {round} attempt {i}: {text}");
        }
        let (ok, text) = call(
            &reg,
            &tc,
            "edit_file",
            &format!(r#"{{"path":"b.txt","old_text":"other{}","new_text":"other{}"}}"#, "!".repeat(round), "!".repeat(round + 1)),
        );
        assert!(ok, "round {round}: {text}");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn grep_search_says_what_it_did_not_search() {
    let ws = workspace("grep-notes");
    let reg = Registry::new(file_tools());
    let tc = context(&ws);
    std::fs::write(format!("{ws}/small.txt"), "a needle here\n").unwrap();
    // 21 MiB, holes only: left out for its size before a byte of it is read
    std::fs::File::create(format!("{ws}/huge.log")).unwrap().set_len(21 << 20).unwrap();
    // a line longer than 1 MiB, then a match the search never reaches
    let mut long = "first needle\n".to_owned();
    long.push_str(&"y".repeat((1 << 20) + 10));
    long.push_str("\nlast needle\n");
    std::fs::write(format!("{ws}/long-line.js"), long).unwrap();

    let (ok, text) = call(&reg, &tc, "grep_search", r#"{"pattern":"needle"}"#);
    assert!(ok, "{text}");
    assert!(text.contains("small.txt:1: a needle here") && text.contains("long-line.js:1: first needle"), "{text}");
    assert!(!text.contains("last needle"), "{text}");
    assert!(text.contains("[not searched, larger than 20 MiB (name one as the path to search it alone): huge.log;"), "{text}");
    assert!(text.contains("[searched only up to a line longer than 1 MiB or a read error: long-line.js;"), "{text}");

    // with no match at all the answer still says so, instead of a bare "(no matches)"
    let (ok, text) = call(&reg, &tc, "grep_search", r#"{"pattern":"nowhere-to-be-found"}"#);
    assert!(ok && text.starts_with("(no matches)\n["), "{text}");
    assert!(text.contains("huge.log") && text.contains("long-line.js"), "{text}");

    // a file named as the path is searched whatever its size, and says where it stopped
    let (ok, text) = call(&reg, &tc, "grep_search", r#"{"pattern":"last needle","path":"long-line.js"}"#);
    assert!(ok && text.starts_with("(no matches)\n[searched only up to a line longer than 1 MiB"), "{text}");

    // nothing left out, nothing said
    let (ok, text) = call(&reg, &tc, "grep_search", r#"{"pattern":"needle","path":"small.txt"}"#);
    assert!(ok && text == "small.txt:1: a needle here", "{text}");
    // stopping at the match limit is not a file cut short
    let (ok, text) = call(&reg, &tc, "grep_search", r#"{"pattern":"needle","path":"small.txt","max_matches":1}"#);
    assert!(ok && text == "small.txt:1: a needle here\n[stopped at 1 matches; narrow the pattern or path]", "{text}");
    let _ = std::fs::remove_dir_all(&ws);
}
