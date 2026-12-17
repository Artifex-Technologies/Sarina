//! The file tools' guards where they differ from Go on purpose (docs/RUST_PORT.md): a read that failed, or one that showed
//! only part of the file, lets no `write_file` replace it, the edit-loop guard counts failures in a row and not changes that worked, and
//! `grep_search` says which files it did not search to their end. And `grep_search` with the patterns Go's regexp
//! accepted (POSIX classes, `\x1b`, a brace that opens no repetition, named groups, `\Q...\E`, Unicode classes), which the
//! port refused until 2026-12-09.

mod common;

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

/// A write or an edit that could not be put on disk makes the file no more Sarina's own than it was: what it holds
/// later still has to be read before it is replaced.
#[test]
fn a_read_of_part_of_a_file_does_not_unlock_an_overwrite() {
    // SAR-148: lines 1 to 10 are not the file; the reads together must have shown every line before write_file replaces it
    let ws = workspace("part-read");
    let reg = Registry::new(file_tools());
    let mut tc = context(&ws);
    let text: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(format!("{ws}/notes.txt"), &text).unwrap();
    let write = |tc: &Context| call(&reg, tc, "write_file", r#"{"path":"notes.txt","content":"all new\n"}"#);

    tc.step = 1;
    assert!(call(&reg, &tc, "read_file", r#"{"path":"notes.txt","start_line":1,"end_line":10}"#).0);
    tc.step = 2;
    let (ok, said) = write(&tc);
    assert!(!ok && said.contains("lines 11 to 30 of 30 were never shown"), "{said}");
    tc.step = 3;
    assert!(call(&reg, &tc, "read_file", r#"{"path":"notes.txt","start_line":21,"end_line":25}"#).0);
    tc.step = 4;
    let (ok, said) = write(&tc);
    assert!(!ok && said.contains("lines 11 to 20, 26 to 30 of 30 were never shown"), "{said}");
    assert_eq!(std::fs::read_to_string(format!("{ws}/notes.txt")).unwrap(), text, "nothing was written");

    tc.step = 5;
    assert!(call(&reg, &tc, "read_file", r#"{"path":"notes.txt","start_line":11,"end_line":20}"#).0);
    assert!(call(&reg, &tc, "read_file", r#"{"path":"notes.txt","start_line":26}"#).0);
    tc.step = 6;
    let (ok, said) = write(&tc);
    assert!(ok, "every line was shown: {said}");
    assert_eq!(std::fs::read_to_string(format!("{ws}/notes.txt")).unwrap(), "all new\n");

    // a whole read is the file
    std::fs::write(format!("{ws}/whole.txt"), &text).unwrap();
    tc.step = 7;
    assert!(call(&reg, &tc, "read_file", r#"{"path":"whole.txt"}"#).0);
    tc.step = 8;
    assert!(call(&reg, &tc, "write_file", r#"{"path":"whole.txt","content":"new\n"}"#).0);
}

#[test]
fn a_write_that_failed_does_not_unlock_an_overwrite() {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace("failed-write");
    let reg = Registry::new(file_tools());
    let mut tc = context(&ws);
    let set_mode = |name: &str, mode: u32| {
        std::fs::set_permissions(format!("{ws}/{name}"), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // an empty file that cannot be written (nothing to read first), and one whose edit cannot be written
    std::fs::write(format!("{ws}/locked.txt"), "").unwrap();
    std::fs::write(format!("{ws}/edited.txt"), "one\ntwo\n").unwrap();
    set_mode("locked.txt", 0o444);
    set_mode("edited.txt", 0o444);
    if std::fs::OpenOptions::new().write(true).open(format!("{ws}/locked.txt")).is_ok() {
        // root writes through the mode: nothing here can fail
        let _ = std::fs::remove_dir_all(&ws);
        return;
    }
    tc.step = 1;
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"locked.txt","content":"mine"}"#);
    assert!(!ok && text.starts_with("cannot write locked.txt"), "{text}");
    let (ok, text) = call(&reg, &tc, "edit_file", r#"{"path":"edited.txt","old_text":"two","new_text":"2"}"#);
    assert!(!ok && text.starts_with("cannot write edited.txt"), "{text}");

    // someone else fills both; a write in a later step must not replace what was never read
    set_mode("locked.txt", 0o644);
    set_mode("edited.txt", 0o644);
    std::fs::write(format!("{ws}/locked.txt"), "the owner's notes\n").unwrap();
    std::fs::write(format!("{ws}/edited.txt"), "the owner's other notes\n").unwrap();
    tc.step = 2;
    for name in ["locked.txt", "edited.txt"] {
        let (ok, text) = call(&reg, &tc, "write_file", &format!(r#"{{"path":"{name}","content":"all new"}}"#));
        assert!(!ok && text.contains("already has content you have not read"), "{name}: {text}");
    }
    assert_eq!(std::fs::read_to_string(format!("{ws}/locked.txt")).unwrap(), "the owner's notes\n");
    assert_eq!(std::fs::read_to_string(format!("{ws}/edited.txt")).unwrap(), "the owner's other notes\n");

    // a write that worked still makes the file the session's own
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"new.txt","content":"first"}"#);
    assert!(ok, "{text}");
    tc.step = 3;
    let (ok, text) = call(&reg, &tc, "write_file", r#"{"path":"new.txt","content":"second"}"#);
    assert!(ok, "{text}");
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

/// The patterns a model writes for grep, as Go's regexp read them: each finds its line, and a pattern that stays
/// refused says why in one line.
#[test]
fn grep_search_reads_the_patterns_go_accepted() {
    let ws = workspace("grep-go-syntax");
    let reg = Registry::new(file_tools());
    let tc = context(&ws);
    std::fs::write(
        format!("{ws}/main.rs"),
        "mod a;\n\tfn main() {\n\t\tlet red = \"\u{1b}[31m\";\n    let n\u{e4}me = 3; // 2026-12-09 [x].*\n}\nfn\u{a0}other() {}\n",
    )
    .unwrap();
    let grep = |pattern: &str| {
        let mut a = BTreeMap::new();
        a.insert("pattern".to_owned(), Any::String(pattern.to_owned()));
        let r = reg.execute("grep_search", Some(a), &tc);
        (r.ok, r.content)
    };
    for (pattern, line) in [
        // a tab-indented line: the POSIX class, and Go's \s
        (r"[[:space:]]+fn", "main.rs:2: \tfn main() {"),
        (r"^[[:space:]]*fn main", "main.rs:2: \tfn main() {"),
        (r"^\s+fn", "main.rs:2: \tfn main() {"),
        // a brace that opens no repetition
        (r"fn main\(\) {", "main.rs:2: \tfn main() {"),
        // the escape character by its number, hexadecimal and octal
        (r"\x1b\[", "main.rs:3: \t\tlet red = \"\u{1b}[31m\";"),
        (r"\x{1B}\[[[:digit:]]+m", "main.rs:3: \t\tlet red = \"\u{1b}[31m\";"),
        (r"\033\[", "main.rs:3: \t\tlet red = \"\u{1b}[31m\";"),
        // named groups, a quoted text, Unicode classes, a negated Perl class in a class
        (r"(?P<year>\d{4})-(?<month>\d{2})", "main.rs:4:     let n\u{e4}me = 3; // 2026-12-09 [x].*"),
        (r"\Q[x].*\E$", "main.rs:4:     let n\u{e4}me = 3; // 2026-12-09 [x].*"),
        (r"let n\p{Ll}me", "main.rs:4:     let n\u{e4}me = 3; // 2026-12-09 [x].*"),
        (r"\p{Latin}[^\p{ASCII}\pZ]\pL", "main.rs:4:     let n\u{e4}me = 3; // 2026-12-09 [x].*"),
        (r"n[\S\d]me\b", "main.rs:4:     let n\u{e4}me = 3; // 2026-12-09 [x].*"),
        (r"(?i)^FN[[:^ascii:]]", "main.rs:6: fn\u{a0}other() {}"),
    ] {
        let (ok, text) = grep(pattern);
        assert!(ok, "{pattern}: {text}");
        assert_eq!(text, line, "{pattern}");
    }
    // Go's meaning, where the regex crate's own would differ: \w and \s are ASCII, a no-break space is no space
    for pattern in [r"n\wme", r"fn\sother", r"fn[[:space:]]other"] {
        assert_eq!(grep(pattern), (true, "(no matches)".to_owned()), "{pattern}");
    }
    // what stays refused says why, in one line the model can act on
    for (pattern, why) in [
        (r"(?<=let )red", "invalid pattern: lookbehind is not supported (RE2 has no lookaround)"),
        (r"(fn) \1", r"invalid pattern: \1 is a backreference, which RE2 does not have (the character is \x01)"),
        (r"[[:spcae:]]fn", "invalid pattern: [:spcae:] is no POSIX class (alnum, alpha, ascii, blank, cntrl, digit, graph, lower, print, punct, space, upper, word, xdigit)"),
        (r"\p{Alphabetic}", r"invalid pattern: \p{Alphabetic} is no Unicode general category (L, Lu, Nd, Letter, ...) or script (Greek, Han, ...) the tables here have"),
        (r"fn main(", "invalid pattern: does not compile: unclosed group"),
    ] {
        assert_eq!(grep(pattern), (false, why.to_owned()), "{pattern}");
    }
    let _ = std::fs::remove_dir_all(&ws);
}
