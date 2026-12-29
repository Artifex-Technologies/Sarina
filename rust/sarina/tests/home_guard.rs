//! Tests never touch the real Sarina (CLAUDE.md): every integration test runs under the made-up home of
//! tests/common/home.rs, and in a build for tests every resolver of a path under the home refuses the account's real one
//! (src/testguard.rs). These tests hold that in place: a test file that does not bring the made-up home in, or that reads
//! HOME or leaves a memory runtime's home empty by hand, fails here. If one fails, do not weaken it: give the test the
//! made-up home (`mod common;`) and an explicit made-up folder.

mod common;

use std::path::{Path, PathBuf};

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

fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// Each file under tests/, by its name there, with its text.
fn files() -> Vec<(String, String)> {
    let dir = tests_dir();
    let mut paths = Vec::new();
    walk(&dir, &mut paths);
    assert!(paths.len() > 50, "only {} files under {}: the scan is not looking at the tests", paths.len(), dir.display());
    paths.sort();
    paths.iter().map(|p| (p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(p).unwrap())).collect()
}

#[test]
fn every_test_file_runs_under_the_made_up_home() {
    let all = files();
    let common = &all.iter().find(|(n, _)| n == "common/mod.rs").expect("tests/common/mod.rs").1;
    assert!(common.lines().any(|l| l.trim() == "pub mod home;"), "tests/common/mod.rs does not bring in the made-up home");
    let crates: Vec<_> = all.iter().filter(|(n, _)| !n.contains('/')).collect();
    assert!(crates.len() > 50, "only {} test files", crates.len());
    for (name, text) in crates {
        assert!(text.lines().any(|l| l.trim() == "mod common;"), "tests/{name} does not run under the made-up home: add `mod common;`");
    }
}

#[test]
fn no_test_reads_home_or_leaves_the_memory_home_empty() {
    let reads = regex::Regex::new(r#"env::var(_os)?\(\s*"HOME"\s*\)"#).unwrap();
    let empty = regex::Regex::new(
        r#"memory_home\s*:\s*(String::new\(\)|""|"".into\(\)|String::default\(\)|Default::default\(\))|from_workspace\([^;]*,\s*""\s*\)"#,
    )
    .unwrap();
    for (name, text) in files() {
        if name == "common/home.rs" || name == "home_guard.rs" {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            assert!(!reads.is_match(line), "tests/{name}:{} reads HOME: use the made-up home (tests/common/home.rs)", n + 1);
            assert!(!empty.is_match(line), "tests/{name}:{} leaves the memory home empty: name a made-up folder", n + 1);
        }
        // a program started with a cleared environment gets a HOME (a made-up one: the test's own folder or home::env())
        let (cleared, given) = (text.matches(".env_clear()").count(), text.matches("\"HOME\"").count());
        assert!(given >= cleared, "tests/{name} clears {cleared} programs' environment and names HOME {given} times");
    }
}

#[test]
fn this_binary_runs_under_the_made_up_home() {
    let top = common::home::top();
    assert!(top.starts_with(std::env::temp_dir().canonicalize().unwrap()), "{}", top.display());
    for (var, dir) in common::home::env() {
        assert_eq!(std::env::var_os(var).map(PathBuf::from), Some(dir.clone()), "{var}");
        assert!(dir.is_dir(), "{var}: {}", dir.display());
    }
    for var in common::home::DROPPED {
        assert!(std::env::var_os(var).is_none(), "{var} is passed on to the tests");
    }
}

/// The guard itself: a build for tests refuses the real home, wherever it is named, and lets the made-up one through.
#[cfg(feature = "testhook")]
#[test]
fn the_guard_refuses_the_real_home_and_not_the_made_up_one() {
    use sarina::memory::Runtime;
    use sarina::testguard::{checked_dir, checked_home, real_home, RULE};
    let Some(real) = real_home() else {
        eprintln!("SKIPPED: this account has no passwd entry with a home");
        return;
    };
    let real = String::from_utf8(real.to_vec()).unwrap();
    let refused = |f: &dyn Fn()| {
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).expect_err("the real home went through");
        let msg = e.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(msg.contains(RULE), "{msg}");
    };
    let ws = common::home::top().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = ws.to_str().unwrap();
    refused(&|| drop(checked_home(real.clone())));
    refused(&|| drop(checked_home(format!("{real}/"))));
    refused(&|| drop(Runtime::from_workspace(ws, &real)));
    refused(&|| drop(checked_dir("XDG_STATE_HOME", format!("{real}/.local/state"))));
    refused(&|| drop(checked_dir("the vault", format!("{real}/notes"))));
    // SAFETY: getuid has no preconditions.
    refused(&|| drop(checked_dir("XDG_RUNTIME_DIR", format!("/run/user/{}", unsafe { libc::getuid() }))));
    // the voice path's sessions, which are the computer's own here
    refused(&|| _ = checked_dir("the session folder", "/var/lib/sarina/sessions"));
    // the made-up home, and a memory runtime that falls back to it
    let home = common::home::top().join("home");
    assert_eq!(checked_home(home.to_str().unwrap()), home.to_str().unwrap());
    let rt = Runtime::from_workspace(ws, &home.to_string_lossy());
    assert!(rt.user_path.starts_with(home.to_str().unwrap()), "{}", rt.user_path);
    let rt = Runtime::from_workspace(ws, ""); // home_guard.rs is the one file this may stand in
    assert!(rt.user_path.starts_with(home.to_str().unwrap()), "{}", rt.user_path);
    for (var, dir) in common::home::env() {
        checked_dir(var, dir.to_str().unwrap());
    }
}
