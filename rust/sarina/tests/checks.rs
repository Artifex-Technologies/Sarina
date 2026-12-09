//! The checks after a code change (`tools/verify.rs`) where the Go build's fixture does not go: a check's output that
//! names files the file tools would not read, and a check that does not finish. Made-up workspaces and homes; the shell
//! cases run the real `bash -n` (it prints the line it cannot parse, which is how a file just written gets to choose the
//! output), the others stand-ins for python3 and bwrap (bash scripts that print what the test wrote for them, or wait).
//! Nothing is built.
//!
//! PATH, HOME, TMPDIR, SARINA_PRIVATE_DIRS and SARINA_SANDBOX_TESTS belong to the whole process, so every test holds one
//! lock while it runs.

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use sarina::goany::Any;
use sarina::tools::registry::Context;
use sarina::tools::verify::{verify_code, verify_run};

static LOCK: Mutex<()> = Mutex::new(());
/// PATH and the temporary folder as the test run started with them.
static START: LazyLock<(String, std::path::PathBuf)> = LazyLock::new(|| (std::env::var("PATH").unwrap_or_default(), std::env::temp_dir()));

/// A made-up home, temporary folder, workspace (`ws`) and folder of stand-in programs (`bin`, first on PATH) under one
/// folder, gone when dropped.
struct Lab {
    top: String,
    bash: String,
    _lock: MutexGuard<'static, ()>,
}

impl Lab {
    fn new(name: &str) -> Lab {
        let lock = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (path, tmp) = &*START;
        let bash = path.split(':').map(|d| format!("{d}/bash")).find(|p| std::fs::metadata(p).is_ok()).expect("bash");
        let top = tmp.join(format!("sarina-checks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["ws", "bin", "home", "tmp"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        let top = std::fs::canonicalize(&top).unwrap().to_string_lossy().into_owned();
        std::env::set_var("PATH", format!("{top}/bin:{path}"));
        std::env::set_var("HOME", format!("{top}/home"));
        std::env::set_var("TMPDIR", format!("{top}/tmp"));
        std::env::set_var("SARINA_PRIVATE_DIRS", "");
        std::env::remove_var("SARINA_SANDBOX_TESTS");
        Lab { top, bash, _lock: lock }
    }

    fn ws(&self) -> String {
        format!("{}/ws", self.top)
    }

    /// A file under the lab's folder, its folders made.
    fn write(&self, rel: &str, content: &str) -> String {
        let p = format!("{}/{rel}", self.top);
        std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
        p
    }

    /// A stand-in program: a bash script under the name, first on PATH.
    fn standin(&self, name: &str, body: &str) {
        let p = self.write(&format!("bin/{name}"), &format!("#!{}\n{body}\n", self.bash));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn tc(&self) -> Context {
        let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
        Context { root: self.ws(), environ: Some(Arc::new(move || vec![path.clone()])), ..Context::default() }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        std::env::set_var("PATH", &START.0);
        std::env::set_var("TMPDIR", &START.1);
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// `f` on a thread of its own: a check that waits on something it should not have opened fails the test instead of
/// hanging it.
fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|_| panic!("{what} did not return"))
}

fn verify(md: &std::collections::BTreeMap<String, Any>) -> &str {
    match md.get("verify") {
        Some(Any::String(s)) => s,
        _ => "",
    }
}

/// A shell script whose one line `bash -n` cannot parse and so prints back: the line names a file, as an error would.
/// The model needs only write_file for this, and the check then showed the named file's lines, whatever file it was.
#[test]
fn a_script_naming_a_file_gets_only_what_the_file_tools_would_read() {
    let lab = Lab::new("named");
    let ws = lab.ws();
    lab.write("ws/inside.py", "one\ntwo INSIDE\nthree\n");
    let outside = lab.write("outside.py", "x\nOUTSIDE\ny\n");
    std::os::unix::fs::symlink(&outside, format!("{ws}/link.py")).unwrap();
    lab.write("ws/.env", "A=1\nKEY=ENVSECRET\n");
    lab.write("ws/sub/server.key", "x\nKEYSECRET\n");
    lab.write("ws/private/notes.py", "x\nPRIVATE\n");
    std::env::set_var("SARINA_PRIVATE_DIRS", format!("{ws}/private"));
    let pipe = std::ffi::CString::new(format!("{ws}/pipe.py")).unwrap();
    // SAFETY: mkfifo on a path this test made
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let tc = lab.tc();
    let check = |line: String| {
        let script = lab.write("ws/x.sh", &format!("{line}\n"));
        let tc = tc.clone();
        let (note, md) = within(&line.clone(), move || verify_run(&script, &tc, false, false, false, ""));
        assert!(note.starts_with("\nCHECK FAILED (build, bash -n "), "{line}: {note}");
        assert_eq!(verify(&md), "failed", "{line}");
        assert!(note.contains(&line), "bash did not print the line back: {note}");
        note
    };
    // the way in works: a file the file tools would read is shown
    let note = check(") inside.py:2".into());
    assert!(note.contains("\ninside.py as it is now, around line 2 ") && note.contains("\n2: two INSIDE\n"), "{note}");
    let note = check(format!(") File \"{ws}/inside.py\", line 2"));
    assert!(note.contains("\n2: two INSIDE\n"), "{note}");
    for (line, secret) in [
        // outside the workspace: by its absolute path, through `..`, through a link inside the workspace
        (") File \"/etc/passwd\", line 1".to_owned(), "root:"),
        (format!(") File \"{outside}\", line 2"), "OUTSIDE"),
        (") ../outside.py:2".to_owned(), "OUTSIDE"),
        (") ./../ws/../outside.py:2".to_owned(), "OUTSIDE"),
        (") link.py:2".to_owned(), "OUTSIDE"),
        // inside it, but secret-bearing by name or private by folder
        (format!(") File \"{ws}/.env\", line 2"), "ENVSECRET"),
        (") File \".env\", line 2".to_owned(), "ENVSECRET"),
        (") File \"sub/server.key\", line 2".to_owned(), "KEYSECRET"),
        (") private/notes.py:2".to_owned(), "PRIVATE"),
        // a FIFO: nothing waits on it
        (") pipe.py:1".to_owned(), "as it is now"),
    ] {
        let note = check(line.clone());
        assert!(!note.contains("as it is now"), "{line}: {note}");
        assert!(!note.contains(secret), "{line}: {note}");
        assert!(note.ends_with("\nFix this before you answer; do not say the code works."), "{line}: {note}");
    }
}

/// The same through a test's output (a hostile project's test prints what it likes): a traceback naming a file outside
/// the workspace, and a function "defined" in a file of the folder that is a link out of it.
#[test]
fn a_tests_output_naming_a_file_gets_only_what_the_file_tools_would_read() {
    let lab = Lab::new("traceback");
    let ws = lab.ws();
    let out = format!("{}/output.txt", lab.top);
    lab.standin("python3", &format!("if [ \"$2\" = unittest ]; then cat '{out}'; exit 1; fi\nexit 0"));
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/test_slug.py", "import unittest\nx = secret_fn()\n");
    let outside = lab.write("outside.py", "import os\ndef secret_fn():\n    return 'OUTSIDE'\n");
    std::os::unix::fs::symlink(&outside, format!("{ws}/leak.py")).unwrap();
    let tc = lab.tc();
    let run = |frame: &str| {
        std::fs::write(&out, format!("Traceback (most recent call last):\n{frame}ValueError: boom\n")).unwrap();
        let (note, md) = verify_run(&format!("{ws}/slug.py"), &tc, true, true, false, "");
        assert!(note.starts_with("\nCHECK FAILED (tests, python3 -m unittest -q):\n"), "{note}");
        assert_eq!(verify(&md), "failed");
        note
    };
    // a frame in a file of the project: its lines
    let note = run(&format!("  File \"{ws}/slug.py\", line 2, in slugify\n    return s.lower()\n"));
    assert!(note.contains("\nA test failed at slug.py:2 (in slugify): ValueError: boom.\n"), "{note}");
    assert!(note.contains("as it is now") && note.contains("\n2:     return s.lower()\n"), "{note}");
    // a frame in a file outside it: the summary still names what the output said, no line of the file follows
    for (file, secret) in [("/etc/passwd".to_owned(), "root:"), (outside.clone(), "OUTSIDE"), (format!("{ws}/leak.py"), "OUTSIDE")] {
        let note = run(&format!("  File \"{file}\", line 1, in f\n    x()\n"));
        assert!(note.contains(" (in f): ValueError: boom.\n"), "{note}");
        assert!(!note.contains("as it is now") && !note.contains(secret), "{file}: {note}");
    }
    // a frame in a test of the project that calls a function: the folder's files are searched for its definition, and
    // the link out of the workspace is not one of them
    let note = run(&format!("  File \"{ws}/test_slug.py\", line 2, in test_it\n    x = secret_fn()\n"));
    assert!(note.contains("\nA test failed at test_slug.py:2 (in test_it): ValueError: boom.\n"), "{note}");
    assert!(!note.contains("secret_fn is at") && !note.contains("OUTSIDE"), "{note}");
    std::fs::remove_file(format!("{ws}/leak.py")).unwrap();
    lab.write("ws/defs.py", "def secret_fn():\n    return 'inside'\n");
    let note = run(&format!("  File \"{ws}/test_slug.py\", line 2, in test_it\n    x = secret_fn()\n"));
    assert!(note.contains("; secret_fn is at defs.py:1.\n") && note.contains("\n1: def secret_fn():\n"), "{note}");
}

/// A sandboxed step runs in a copy of the project and names the copy's files: they are shown as the project's own (the
/// copy lies outside the workspace, and is not what the next edit changes).
#[test]
fn a_sandboxed_steps_files_are_the_projects() {
    let lab = Lab::new("copy");
    let ws = lab.ws();
    lab.standin("python3", "exit 0");
    // bubblewrap's stand-in: a traceback naming a file under the folder it was told to run in
    lab.standin(
        "bwrap",
        "while [ $# -gt 1 ]; do [ \"$1\" = --chdir ] && copy=$2; shift; done\n\
         printf 'Traceback (most recent call last):\\n  File \"%s/slug.py\", line 2, in slugify\\n    return s.lower()\\nValueError: boom\\n' \"$copy\"\n\
         exit 1",
    );
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/test_slug.py", "import unittest\n");
    let (note, md) = verify_run(&format!("{ws}/slug.py"), &lab.tc(), true, false, true, "");
    assert_eq!(verify(&md), "failed", "{note}");
    assert!(note.contains(&format!("{}/tmp/sarina-sandbox-", lab.top)), "the step did not run in a copy: {note}");
    assert!(note.contains("\nA test failed at slug.py:2 (in slugify): ValueError: boom.\n"), "{note}");
    assert!(note.contains("as it is now") && note.contains("\n2:     return s.lower()\n"), "{note}");
}

/// A check that is still running when its time is up neither passed nor failed: the answer says so, keeps what the
/// check had printed, and does not ask for a fix. The same when the call is cancelled.
#[test]
fn a_check_that_does_not_finish_is_not_a_failure() {
    let lab = Lab::new("unfinished");
    let ws = lab.ws();
    lab.standin("python3", "echo 'compiling slug'\nexec sleep 300");
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    let path = format!("{ws}/slug.py");
    let unfinished = |note: &str, md: &std::collections::BTreeMap<String, Any>, why: &str| {
        assert!(
            note.starts_with(&format!("\nCheck did not finish (python3 -I -m py_compile {path}): {why}, so it neither passed")),
            "{note}"
        );
        assert!(!note.contains("CHECK FAILED") && !note.contains("Fix this"), "{note}");
        assert!(note.contains("the change was not verified") && note.ends_with("\nWhat it had printed:\ncompiling slug"), "{note}");
        assert_eq!(verify(md), "timeout");
        assert_eq!(md.get("verify_output"), Some(&Any::String("compiling slug".into())));
        assert!(!md.contains_key("verify_kind") && !md.contains_key("verify_tests"), "{md:?}");
    };
    // the time allowed is the call's own when that ends before the check's 90 s
    let mut tc = lab.tc();
    tc.ctx = sarina::goctx::Ctx::with_deadline(std::time::Instant::now() + Duration::from_millis(600));
    let (p, t) = (path.clone(), tc.clone());
    let (note, md) = within("a check past its time", move || verify_run(&p, &t, true, true, false, ""));
    let allowed = note.split("it ran out of time after ").nth(1).and_then(|r| r.split("ms,").next()).and_then(|n| n.parse::<u64>().ok());
    assert!(allowed.is_some_and(|ms| (500..=600).contains(&ms)), "{note}");
    unfinished(&note, &md, &format!("it ran out of time after {}ms", allowed.unwrap_or(0)));
    // a cancel
    tc.ctx = sarina::goctx::Ctx::background();
    let ctx = tc.ctx.clone();
    let cancel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        ctx.cancel();
    });
    let (p, t) = (path.clone(), tc.clone());
    let (note, md) = within("a cancelled check", move || verify_run(&p, &t, true, true, false, ""));
    cancel.join().unwrap();
    unfinished(&note, &md, "it was stopped");
    // a check that fails by itself is still a failure
    lab.standin("python3", "echo 'SyntaxError: invalid syntax'\nexit 1");
    let (note, md) = verify_run(&path, &lab.tc(), true, true, false, "");
    assert!(note.starts_with("\nCHECK FAILED (build, python3 -I -m py_compile ") && note.contains("Fix this"), "{note}");
    assert_eq!(verify(&md), "failed");
}

/// Where a change's tests run is decided by the sandbox and by shell access, and by nothing else: in the sandbox
/// whenever there is one (shell or not), on the project itself with shell and no sandbox, and not at all with neither.
/// SARINA_VERIFY_TESTS, which the Go build read, changes none of it.
#[test]
fn a_changes_tests_run_in_the_sandbox_or_with_shell_and_nowhere_else() {
    let lab = Lab::new("mode");
    let ws = lab.ws();
    lab.standin("python3", "exit 0");
    lab.standin("bwrap", "exit 0");
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/test_slug.py", "import unittest\n");
    let path = format!("{ws}/slug.py");
    let check = |shell: bool| {
        let mut tc = lab.tc();
        tc.permissions.allow_shell_commands = shell;
        let (note, md) = verify_code(path.as_bytes(), &tc);
        assert_eq!(verify(&md), "ok", "{note}");
        (note, md.get("verify_tests") == Some(&Any::Bool(true)))
    };
    const SANDBOXED: &str = "\nCheck passed: python3 -m py_compile and the folder's unittest tests. (The tests ran in a sandbox: a copy \
                             of the project, no network.)";
    const ON_THE_PROJECT: &str = "\nCheck passed: python3 -m py_compile and the folder's unittest tests.";
    const NOT_RUN: &str = "\nCheck passed: python3 -m py_compile. Tests were not run (shell commands are off in this session): do not \
                           say the tests pass.";
    for old_switch in ["", "on", "off"] {
        std::env::set_var("SARINA_VERIFY_TESTS", old_switch);
        std::env::remove_var("SARINA_SANDBOX_TESTS");
        assert_eq!(check(false), (SANDBOXED.to_owned(), true), "a sandbox, no shell, the old switch {old_switch:?}");
        assert_eq!(check(true), (SANDBOXED.to_owned(), true), "a sandbox, shell, the old switch {old_switch:?}");
        std::env::set_var("SARINA_SANDBOX_TESTS", "off");
        assert_eq!(check(false), (NOT_RUN.to_owned(), false), "no sandbox, no shell, the old switch {old_switch:?}");
        assert_eq!(check(true), (ON_THE_PROJECT.to_owned(), true), "no sandbox, shell, the old switch {old_switch:?}");
    }
    std::env::remove_var("SARINA_VERIFY_TESTS");
    std::env::remove_var("SARINA_SANDBOX_TESTS");
}
