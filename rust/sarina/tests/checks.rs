//! The checks after a code change (`tools/verify.rs`) where the Go build's fixture does not go: a check's output that
//! names files the file tools would not read, a check that does not finish, and a cargo package checked in the sandbox.
//! Made-up workspaces and homes; the shell cases run the real `bash -n` (it prints the line it cannot parse, which is how
//! a file just written gets to choose the output), the others stand-ins for python3, cargo and bwrap (bash scripts that
//! print what the test wrote for them, look at what they were given, or wait). One test builds: two made-up crates
//! without dependencies, with the real cargo inside the real bubblewrap, offline, where both can run.
//!
//! PATH, HOME, TMPDIR, SARINA_PRIVATE_DIRS and SARINA_SANDBOX_TESTS belong to the whole process, so every test holds one
//! lock while it runs.

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use sarina::goany::Any;
use sarina::tools::registry::Context;
use sarina::tools::verify::{sandbox_args, verify_code, verify_run};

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

/// A cargo workspace of two crates without dependencies under the lab's `ws`: `b` uses `a` and the workspace's
/// settings, so it builds only with the workspace around it. A repository folder and build output lie beside them.
fn cargo_workspace(lab: &Lab, b_lib: &str) {
    lab.write(
        "ws/Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    lab.write("ws/a/Cargo.toml", "[package]\nname = \"a\"\nversion.workspace = true\nedition.workspace = true\n");
    lab.write("ws/a/src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n");
    lab.write(
        "ws/b/Cargo.toml",
        "[package]\nname = \"b\"\nversion.workspace = true\nedition.workspace = true\n\n[dependencies]\na = { path = \"../a\" }\n",
    );
    lab.write("ws/b/src/lib.rs", b_lib);
    lab.write("ws/target/debug/planted", "build output\n");
    lab.write("ws/.git/HEAD", "ref: refs/heads/main\n");
    lab.write("ws/node_modules/x/index.js", "\n");
}

/// What a sandboxed cargo step is given, seen by a stand-in for bubblewrap: the package's folder inside a copy of its
/// whole workspace (cargo needs the workspace's manifest and the crates beside it), without the build output, the
/// repository or node_modules, and a home whose `.cargo` and `.rustup` are the real home's.
#[test]
fn a_cargo_package_is_checked_in_a_copy_of_its_workspace() {
    let lab = Lab::new("workspace");
    let (ws, home) = (lab.ws(), format!("{}/home", lab.top));
    lab.standin("cargo", "exit 0");
    lab.standin(
        "bwrap",
        "while [ $# -gt 0 ]; do\n\
           case $1 in --chdir) dir=$2;; --setenv) [ \"$2\" = HOME ] && home=$3;; --) shift; break;; esac\n\
           shift\n\
         done\n\
         echo \"step: $*; in ${dir#*/sarina-sandbox-*/}\"\n\
         top=${dir%/project*}/project\n\
         [ -f \"$dir/Cargo.toml\" ] && echo 'has: its manifest'\n\
         grep -qs '^\\[workspace' \"$top/Cargo.toml\" && echo 'has: the workspace manifest'\n\
         [ -f \"$top/a/src/lib.rs\" ] && echo 'has: the crate beside it'\n\
         for d in target .git node_modules; do [ -e \"$top/$d\" ] && echo \"copied: $d\"; done\n\
         echo \"cargo home: $(readlink \"$home/.cargo\"); rustup home: $(readlink \"$home/.rustup\")\"\n\
         exit 0",
    );
    cargo_workspace(&lab, "pub fn two() -> u32 {\n    a::one() + 1\n}\n");
    lab.write("home/.cargo/config.toml", "");
    lab.write("home/.rustup/settings.toml", "");
    let (note, md) = verify_run(&format!("{ws}/b/src/lib.rs"), &lab.tc(), true, false, true, "");
    assert_eq!(verify(&md), "ok", "{note}");
    for step in ["check", "test"] {
        assert!(note.contains(&format!("step: cargo {step} --offline --quiet; in project/b\n")), "{note}");
    }
    for has in ["its manifest", "the workspace manifest", "the crate beside it"] {
        assert_eq!(note.matches(&format!("has: {has}\n")).count(), 2, "{has}: {note}");
    }
    assert!(!note.contains("copied: "), "{note}");
    assert_eq!(note.matches(&format!("cargo home: {home}/.cargo; rustup home: {home}/.rustup")).count(), 2, "{note}");
    // and rustup's folder is laid over the hidden home as cargo's is
    let args = sandbox_args("/w/p", "/t/x/project", "/t/x", "/h", "/h/.cache/sarina/sandbox-go", "", &[], &|p| p == "/h/.rustup");
    assert!(args.windows(4).any(|w| w == ["--overlay-src", "/h/.rustup", "--tmp-overlay", "/h/.rustup"]), "{args:?}");

    // a crate that is its own workspace inside another's folder (a fuzz crate) is copied alone, as is one with none
    lab.write("ws/b/fuzz/Cargo.toml", "[package]\nname = \"fuzz\"\n\n[workspace]\n");
    lab.write("ws/b/fuzz/src/lib.rs", "");
    let (note, _) = verify_run(&format!("{ws}/b/fuzz/src/lib.rs"), &lab.tc(), false, false, true, "");
    assert!(note.contains("step: cargo check --offline --quiet; in project\n") && !note.contains("the crate beside it"), "{note}");
    // a package that names its workspace: the folder named, when it holds the package
    lab.write("ws/Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\", \"deep/c\"]\n");
    lab.write("ws/deep/Cargo.toml", "[workspace]\n");
    lab.write("ws/deep/c/Cargo.toml", "[package]\nname = \"c\"\nworkspace = \"../..\"\n\n[dependencies]\n");
    lab.write("ws/deep/c/src/lib.rs", "");
    let (note, _) = verify_run(&format!("{ws}/deep/c/src/lib.rs"), &lab.tc(), false, false, true, "");
    assert!(note.contains("step: cargo check --offline --quiet; in project/deep/c\n") && note.contains("the crate beside it"), "{note}");
}

/// Cargo failing to set a project up offline (a dependency that was never downloaded) is not a failure of the change:
/// the answer says the change was not verified and asks for no fix. A compile error still is one, and its lines are the
/// workspace member's, named as rustc names them (from the workspace's folder).
#[test]
fn cargo_failing_to_set_the_project_up_is_not_a_failed_check() {
    let lab = Lab::new("setup");
    let ws = lab.ws();
    let out = format!("{}/output.txt", lab.top);
    lab.standin("cargo", "exit 0");
    // bubblewrap's stand-in: fails the step named in `failing` with the output the test wrote
    lab.standin(
        "bwrap",
        &format!("while [ \"$1\" != -- ]; do shift; done\nif [ \"$3\" = \"$(cat '{out}.step')\" ]; then cat '{out}'; exit 101; fi\nexit 0"),
    );
    cargo_workspace(&lab, "pub fn two() -> u32 {\n    a::one() + \"1\"\n}\n");
    let path = format!("{ws}/b/src/lib.rs");
    let run = |step: &str, output: &str| {
        std::fs::write(format!("{out}.step"), step).unwrap();
        std::fs::write(&out, output).unwrap();
        verify_run(&path, &lab.tc(), true, false, true, "")
    };
    const MISSING: &str =
        "error: no matching package named `serde` found\nlocation searched: crates.io index\nrequired by package `b v0.1.0`\n";
    let (note, md) = run("check", MISSING);
    assert_eq!(
        note,
        "\nCheck skipped: cargo could not set the project up for an offline build (error: no matching package named `serde` found): the \
         change was not verified."
    );
    assert_eq!(verify(&md), "skipped");
    // the build passed and only the tests could not be set up (a test's dependency): the build's result stands
    let (note, md) = run("test", "error: failed to get `proptest` as a dependency of package `b v0.1.0`\n");
    assert_eq!(
        note,
        "\nCheck passed: cargo check. Tests were not run (cargo could not set them up for an offline build: error: failed to get \
         `proptest` as a dependency of package `b v0.1.0`): do not say the tests pass."
    );
    assert_eq!((verify(&md), md.contains_key("verify_tests")), ("ok", false));
    // a compile error is the change's
    let (note, md) = run("check", "error[E0277]: cannot add `&str` to `u32`\n --> b/src/lib.rs:2:14\n");
    assert!(note.starts_with("\nCHECK FAILED (build, cargo check --offline --quiet):\n") && note.contains("Fix this"), "{note}");
    assert!(note.contains("\nlib.rs as it is now, around line 2 ") && note.contains("\n2:     a::one() + \"1\"\n"), "{note}");
    assert_eq!(verify(&md), "failed");
    // cargo's causes, as it prints them beneath its error
    const NO_ROOT: &str =
        "error: failed to parse manifest at `/w/b/Cargo.toml`\n\nCaused by:\n  error inheriting `edition` from workspace \
                           root manifest's `workspace.package.edition`\n\nCaused by:\n  failed to find a workspace root\n";
    let (note, md) = run("check", NO_ROOT);
    assert!(
        note.starts_with("\nCheck skipped: cargo could not set the project up for an offline build (failed to find a workspace root)"),
        "{note}"
    );
    assert_eq!(verify(&md), "skipped");
    let (note, _) = run(
        "check",
        "error: failed to download `cfg-if v1.0.0`\n\nCaused by:\n  attempting to make an HTTP request, but --offline was specified\n",
    );
    assert!(
        note.starts_with("\nCheck skipped: cargo could not set the project up for an offline build (error: failed to download "),
        "{note}"
    );
    // cargo's words in a source line that rustc quotes, in a compile_error!, or in what a failing test printed are not
    // cargo's: the build or the tests did run, and what failed is the code
    for output in [
        "error[E0308]: mismatched types\n --> b/src/lib.rs:2:5\n  |\n2 |     \"failed to download\"\n  |     ^^^^ expected `u32`, found `&str`\n",
        "error[E0308]: mismatched types\n2 |     \"no matching package named `serde` found\"\n",
        "error: no matching package named `serde` found\n --> b/src/lib.rs:1:1\n  |\n1 | compile_error!(\"no matching package named `serde` found\");\n",
    ] {
        let (note, md) = run("check", output);
        assert!(note.starts_with("\nCHECK FAILED (build, cargo check --offline --quiet):\n") && note.contains("Fix this"), "{note}");
        assert_eq!(verify(&md), "failed", "{output}");
    }
    let (note, md) =
        run("test", "running 1 test\nerror: no matching package named `serde` found\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n");
    assert!(note.starts_with("\nCHECK FAILED (tests, cargo test --offline --quiet):\n"), "{note}");
    assert_eq!(verify(&md), "failed");
}

/// A package's manifest is the project's own text: by naming a workspace it cannot have a folder above it copied into
/// the sandbox (and so put before the project's build code) unless that folder's own manifest is a workspace's.
#[test]
fn a_package_cannot_name_a_folder_above_it_to_be_copied() {
    let lab = Lab::new("named-root");
    let ws = lab.ws();
    lab.standin("cargo", "exit 0");
    lab.standin(
        "bwrap",
        "while [ $# -gt 1 ]; do [ \"$1\" = --chdir ] && dir=$2; shift; done\n\
         echo \"in ${dir#*/sarina-sandbox-*/}\"\n\
         [ -e \"$dir/../beside.txt\" ] && echo 'copied: what lies beside the package'\n\
         exit 0",
    );
    lab.write("ws/beside.txt", "not the package's\n");
    lab.write("ws/pkg/Cargo.toml", "[package]\nname = \"p\"\nworkspace = \"..\"\n");
    lab.write("ws/pkg/src/lib.rs", "");
    let path = format!("{ws}/pkg/src/lib.rs");
    let (note, md) = verify_run(&path, &lab.tc(), false, false, true, "");
    assert_eq!(verify(&md), "ok", "{note}");
    assert!(note.contains("\nin project") && !note.contains("in project/pkg") && !note.contains("copied: "), "{note}");
    // the folder it names is a workspace: that is the project, and it comes along
    lab.write("ws/Cargo.toml", "[workspace]\nmembers = [\"pkg\"]\n");
    let (note, _) = verify_run(&path, &lab.tc(), false, false, true, "");
    assert!(note.contains("\nin project/pkg\ncopied: what lies beside the package"), "{note}");
}

/// The time running out while the project is copied for the build is no passed build: nothing was built.
#[test]
fn a_copy_that_runs_out_of_time_is_not_a_passed_build() {
    let lab = Lab::new("copy-time");
    let ws = lab.ws();
    lab.standin("cargo", "exit 0");
    lab.standin("bwrap", "exit 0");
    lab.standin("cp", "exec sleep 300");
    lab.write("ws/Cargo.toml", "[package]\nname = \"p\"\n");
    lab.write("ws/src/lib.rs", "");
    let mut tc = lab.tc();
    tc.ctx = sarina::goctx::Ctx::with_deadline(std::time::Instant::now() + Duration::from_millis(600));
    let path = format!("{ws}/src/lib.rs");
    let (note, md) = within("a copy past its time", move || verify_run(&path, &tc, true, false, true, ""));
    assert!(note.starts_with("\nCheck did not finish (cargo check --offline --quiet): it ran out of time after "), "{note}");
    assert!(!note.contains("Check passed") && !note.contains("CHECK FAILED"), "{note}");
    assert_eq!(verify(&md), "timeout");
}

/// Only a cargo project's copy leaves folders out. In another project a folder named `target` may be a package the
/// tests import, and the copy is the whole project, as the Go build's is.
#[test]
fn a_project_that_is_not_cargos_is_copied_whole() {
    let lab = Lab::new("whole");
    let ws = lab.ws();
    lab.standin("python3", "exit 0");
    lab.standin(
        "bwrap",
        "while [ $# -gt 1 ]; do [ \"$1\" = --chdir ] && dir=$2; shift; done\n\
         for d in target/__init__.py .git/HEAD node_modules/x/index.js; do [ -f \"$dir/$d\" ] && echo \"copied: $d\"; done\n\
         exit 0",
    );
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/test_slug.py", "import unittest\nimport target\n");
    lab.write("ws/target/__init__.py", "");
    lab.write("ws/.git/HEAD", "ref: refs/heads/main\n");
    lab.write("ws/node_modules/x/index.js", "\n");
    let (note, md) = verify_run(&format!("{ws}/slug.py"), &lab.tc(), true, false, true, "");
    assert_eq!(verify(&md), "ok", "{note}");
    for d in ["target/__init__.py", ".git/HEAD", "node_modules/x/index.js"] {
        assert!(note.contains(&format!("copied: {d}")), "{d}: {note}");
    }
}

/// Whether bubblewrap can make the checks' sandbox here and cargo runs inside it with a home of its own (not in a
/// container that forbids user namespaces, and not where cargo is a rustup link that needs the real home).
fn cargo_runs_in_a_sandbox(lab: &Lab) -> bool {
    let home = format!("{}/home", lab.top);
    let args = [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        &home,
        "--overlay-src",
        &format!("{home}/.cargo"),
        "--tmp-overlay",
        &format!("{home}/.cargo"),
        "--unshare-all",
        "--die-with-parent",
        "--clearenv",
        "--setenv",
        "PATH",
        &START.0,
        "--setenv",
        "HOME",
        "/tmp",
        "cargo",
        "--version",
    ];
    std::process::Command::new("bwrap").args(args).output().is_ok_and(|o| o.status.success())
}

/// The real thing, where it can run: `cargo check` and `cargo test`, offline, inside bubblewrap, on a correct member of a
/// workspace. It passes only if the workspace came along (the member takes its edition from it and uses the crate
/// beside it), if cargo read the settings of the home it was given (they set the cfg the crate insists on), and if
/// neither the build output nor the repository was copied (the crate's own test looks).
#[test]
fn a_sandboxed_cargo_check_passes_on_a_correct_workspace_member() {
    let lab = Lab::new("cargo");
    let ws = lab.ws();
    const FLAGS: &str = "[\"--cfg\", \"made_up_home\", \"--check-cfg\", \"cfg(made_up_home)\"]";
    lab.write("home/.cargo/config.toml", &format!("[build]\nrustflags = {FLAGS}\nrustdocflags = {FLAGS}\n"));
    if !cargo_runs_in_a_sandbox(&lab) {
        eprintln!("skipped: no bubblewrap sandbox with cargo in it here");
        return;
    }
    const GOOD: &str = "#[cfg(not(made_up_home))]
compile_error!(\"cargo did not read the settings of the home it was given\");

pub fn two() -> u32 {
    a::one() + 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn two_is_two() {
        assert_eq!(super::two(), 2);
        let top = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).parent().unwrap();
        assert!(top.join(\"a/Cargo.toml\").exists());
        assert!(!top.join(\"target/debug/planted\").exists(), \"the build output was copied\");
        assert!(!top.join(\".git\").exists() && !top.join(\"node_modules\").exists(), \"the repository was copied\");
    }
}
";
    cargo_workspace(&lab, GOOD);
    let path = format!("{ws}/b/src/lib.rs");
    let (p, tc) = (path.clone(), lab.tc());
    let (note, md) = within("cargo in the sandbox", move || verify_run(&p, &tc, true, false, true, ""));
    assert!(
        note.starts_with(
            "\nCheck passed: cargo check --offline and cargo test. (The tests ran in a sandbox: a copy of the project, no network.)"
        ),
        "{note}"
    );
    assert_eq!((verify(&md), md.get("verify_tests")), ("ok", Some(&Any::Bool(true))), "{note}");
    // and a wrong change is still caught, with the member's lines from the project
    lab.write("ws/b/src/lib.rs", &GOOD.replace("a::one() + 1", "a::one() + \"1\""));
    let (p, tc) = (path.clone(), lab.tc());
    let (note, md) = within("cargo in the sandbox", move || verify_run(&p, &tc, true, false, true, ""));
    assert!(note.starts_with("\nCHECK FAILED (build, cargo check --offline --quiet):\n"), "{note}");
    assert!(note.contains("\nlib.rs as it is now, around line 5 ") && note.contains("\n5:     a::one() + \"1\"\n"), "{note}");
    assert_eq!(verify(&md), "failed");
}
