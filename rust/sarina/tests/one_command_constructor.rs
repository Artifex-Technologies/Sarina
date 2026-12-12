//! Every program Sarina starts is made by `tools::exec::command` (SAR-188). `sarina service`, `sarina gui`, `sarina
//! app-host`, `sarina chat` and the council block their stop signals, and a child keeps the mask through std's spawn:
//! a program started with a bare `Command::new` there ignores SIGTERM (SAR-181). So the crate's non-test code may name
//! `Command::new` (std's or tokio's) only inside that constructor. If this fails, start the program with
//! `crate::tools::exec::command(...)`; a place that truly must keep the signals blocked goes in ALLOWED below, with its
//! reason, never as a silent skip.
//!
//! Covered: rust/sarina/src, the only code that blocks signals. Left out, and held to that by the second test: rust/tarot
//! (its own program, not linked into Sarina) and packaging/helpers, packaging/voice and packaging/voiced (programs of their
//! own); none of them blocks a signal, so their children start with none blocked. build.rs runs at build time only.

mod common;

use std::path::{Path, PathBuf};

/// (file under src/, the exact line, why it may start a program itself)
const ALLOWED: &[(&str, &str, &str)] =
    &[("tools/exec.rs", "let mut cmd = Command::new(program);", "the constructor itself, which clears the mask")];

/// a start, or a rename that would hide one from this scan (`use std::process::Command as Cmd;` then `Cmd::new`)
const STARTS: &[&str] = &["Command::new(", "Command::from(", "Command as "];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The file's lines outside `#[cfg(test)]` items, numbered from 1, and the files it names as test modules
/// (`#[cfg(test)] mod name;`). A test item that opens a block ends at the `}` with its own indentation (rustfmt's layout).
fn non_test_lines(text: &str) -> (Vec<(usize, &str)>, Vec<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let (mut out, mut test_mods) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != "#[cfg(test)]" {
            out.push((i + 1, lines[i]));
            i += 1;
            continue;
        }
        // the item the attribute is on: past any further attributes
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim_start().starts_with("#[") {
            j += 1;
        }
        let Some(item) = lines.get(j) else { break };
        let t = item.trim();
        if let Some(name) = t.strip_prefix("mod ").and_then(|r| r.strip_suffix(';')) {
            test_mods.push(name.to_string());
            i = j + 1;
        } else if t.ends_with('{') {
            let close = format!("{}}}", " ".repeat(indent(item)));
            let mut k = j + 1;
            while k < lines.len() && lines[k].trim_end() != close {
                k += 1;
            }
            assert!(k < lines.len(), "a #[cfg(test)] block opened at line {} never closes at its own indentation", j + 1);
            i = k + 1;
        } else {
            i = j + 1;
        }
    }
    (out, test_mods)
}

#[test]
fn only_tools_exec_makes_a_command() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    assert!(files.len() > 50, "only {} files under {}: the scan is not looking at the tree", files.len(), src.display());
    // files that are test modules in full: `#[cfg(test)] mod name;` next to them
    let mut test_files = Vec::new();
    for f in &files {
        let (_, mods) = non_test_lines(&std::fs::read_to_string(f).unwrap());
        let dir = if f.file_name().is_some_and(|n| n == "mod.rs" || n == "lib.rs") {
            f.parent().unwrap().to_path_buf()
        } else {
            f.with_extension("")
        };
        for m in mods {
            test_files.push(dir.join(format!("{m}.rs")));
            test_files.push(dir.join(&m).join("mod.rs"));
        }
    }
    let mut found = Vec::new();
    let mut allowed_seen = 0;
    for f in files.iter().filter(|f| !test_files.contains(f)) {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(f).unwrap();
        for (n, line) in non_test_lines(&text).0 {
            let t = line.trim();
            if t.starts_with("//") || !STARTS.iter().any(|s| t.contains(s)) {
                continue;
            }
            if ALLOWED.iter().any(|(file, exact, _)| *file == rel && *exact == t) {
                allowed_seen += 1;
                continue;
            }
            found.push(format!("{rel}:{n}: {t}"));
        }
    }
    assert!(
        found.is_empty(),
        "a program started without tools::exec::command (its child would keep the blocked stop signals):\n{}",
        found.join("\n")
    );
    assert_eq!(allowed_seen, ALLOWED.len(), "an ALLOWED entry no longer matches its line: update or remove it");
}

/// The crates left out of the rule above block no signal, so what they start has none blocked. If one starts blocking
/// them, bring it under the rule.
#[test]
fn the_crates_left_out_block_no_signal() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["rust/tarot/src", "packaging/helpers/src", "packaging/voice/src", "packaging/voiced/src"] {
        let d = root.join(dir);
        assert!(d.is_dir(), "{} is gone: update the crates this test names", d.display());
        walk(&d, &mut files);
    }
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for (n, line) in non_test_lines(&text).0 {
            let t = line.trim();
            if !t.starts_with("//") && ["pthread_sigmask", "sigprocmask", "SIG_BLOCK"].iter().any(|s| t.contains(s)) {
                panic!("{}:{n} blocks signals: start its programs with the mask cleared too: {t}", f.display());
            }
        }
    }
}

#[test]
fn the_scan_sees_test_code_as_test_code() {
    let text = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn b() { Command::new(\"x\"); }\n}\nfn c() {}\n#[cfg(test)]\n#[allow(x)]\nmod more;\n#[cfg(test)]\nlet x = Command::new(\"y\");\nfn d() {}";
    let (lines, mods) = non_test_lines(text);
    let kept: Vec<&str> = lines.iter().map(|(_, l)| *l).collect();
    assert_eq!(kept, ["fn a() {}", "fn c() {}", "fn d() {}"]);
    assert_eq!(mods, ["more"]);
}
