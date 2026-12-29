//! A test that needs an environment of its own (PATH, a folder of private files, a socket's place) runs in a process of
//! its own. The environment belongs to the whole process and the harness runs tests on many threads, so a test that set
//! a variable raced every other test reading one: a lock helps only among the tests that take it. [`alone`] starts this
//! test binary again for the one test and waits for it; in that process no other test runs, and it may set what it
//! needs. A variable all tests of a file share is set before `main` instead ([`before_main`]). `tests/home_guard.rs`
//! holds both in place.

use std::process::Command;

const MARK: &str = "SARINA_TEST_ALONE";

/// Whether this process was started for the test it runs, and for no other.
pub fn is_alone() -> bool {
    std::env::var_os(MARK).is_some()
}

/// Runs `test` (its path in the crate) in a process of its own and says so, or says that this is that process.
pub fn run(test: &str) -> bool {
    match std::env::var(MARK) {
        Ok(only) => {
            assert_eq!(only, test, "a process for one test runs another one");
            true
        }
        Err(_) => {
            let me = std::env::current_exe().expect("the test binary");
            let out = Command::new(me).args([test, "--exact", "--nocapture", "--test-threads=1"]).env(MARK, test).output().unwrap();
            let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            // shown with this test's own output when it fails, and what was skipped with --nocapture
            eprint!("{err}");
            assert!(out.status.success() && said.contains("test result: ok. 1 passed"), "{test} in a process of its own:\n{said}\n{err}");
            false
        }
    }
}

/// The rest of the test only in a process of its own.
#[allow(unused_macros)] // each test file uses part of this
macro_rules! alone {
    () => {{
        fn here() {}
        let path = std::any::type_name_of_val(&here).trim_end_matches("::here");
        if !$crate::common::alone::run(path.split_once("::").map_or(path, |(_, test)| test)) {
            return;
        }
    }};
}

/// Variables every test of the file sees, set by the loader before `main`, while the process has one thread.
#[allow(unused_macros)]
macro_rules! before_main {
    ($(($name:literal, $value:literal)),+ $(,)?) => {
        extern "C" fn set_variables() {
            $(std::env::set_var($name, $value);)+
        }
        #[used]
        #[link_section = ".init_array"]
        static SET_VARIABLES: extern "C" fn() = set_variables;
    };
}

#[allow(unused_imports)]
pub(crate) use {alone, before_main};
