//! The checks after a code change (`tools/verify.rs`) where the Go build's fixture does not go: a check's output that
//! names files the file tools would not read, a check that does not finish, and a cargo package checked in the sandbox.
//! Made-up workspaces and homes; the shell cases run the real `bash -n` (it prints the line it cannot parse, which is how
//! a file just written gets to choose the output), the others stand-ins for python3, cargo and bwrap (bash scripts that
//! print what the test wrote for them, look at what they were given, or wait). Two tests use the real bubblewrap, where
//! it can make the sandbox: one builds two made-up crates without dependencies with the real cargo, offline; one runs a
//! made-up project's test that looks for everything a made-up home holds and prints what it finds. Where the sandbox
//! cannot be made they say so and pass, unless SARINA_CHECKS_NEED_SANDBOX is 1: then they fail.
//!
//! PATH, HOME, TMPDIR, SARINA_PRIVATE_DIRS and SARINA_SANDBOX_TESTS belong to the whole process, so every test that makes a
//! [`Lab`] runs in a process of its own (`tests/common/alone.rs`).

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use sarina::goany::Any;
use sarina::tools::registry::Context;
use sarina::tools::verify::{sandbox_args, verify_code, verify_run};

/// A made-up home, temporary folder, workspace (`ws`) and folder of stand-in programs (`bin`, first on PATH) under one
/// folder, gone when dropped.
struct Lab {
    top: String,
    bash: String,
    /// PATH as the test run started with it, without the stand-ins
    path: String,
}

impl Lab {
    fn new(name: &str) -> Lab {
        assert!(common::alone::is_alone(), "{name}: a lab sets the process's environment: start the test with alone!()");
        let (path, tmp) = (std::env::var("PATH").unwrap_or_default(), std::env::temp_dir());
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
        Lab { top, bash, path }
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
    common::alone::alone!();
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
    common::alone::alone!();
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
    common::alone::alone!();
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
    common::alone::alone!();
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
    common::alone::alone!();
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
/// settings, so it builds only with the workspace around it. A repository folder and build output lie beside them, and
/// deeper: a crate that is a workspace of its own inside `b` with its own build output, a build folder that only
/// cargo's tag marks as one, a repository and packages inside `a`. `a` has a module named `target`, which is code.
fn cargo_workspace(lab: &Lab, b_lib: &str) {
    lab.write("ws/b/fuzz/Cargo.toml", "[package]\nname = \"fuzz\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
    lab.write("ws/b/fuzz/src/lib.rs", "");
    lab.write("ws/b/fuzz/target/debug/planted", "build output\n");
    lab.write("ws/b/out/target/CACHEDIR.TAG", "Signature: 8a477f597d28d172789f06886806bc55\n");
    lab.write("ws/b/out/target/planted", "build output\n");
    lab.write("ws/a/vendor/.git/HEAD", "ref: refs/heads/main\n");
    lab.write("ws/a/web/node_modules/x/index.js", "\n");
    lab.write("ws/a/src/target/mod.rs", "pub fn name() -> &'static str {\n    \"a module, not build output\"\n}\n");
    lab.write(
        "ws/Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    lab.write("ws/a/Cargo.toml", "[package]\nname = \"a\"\nversion.workspace = true\nedition.workspace = true\n");
    lab.write("ws/a/src/lib.rs", "pub mod target;\n\npub fn one() -> u32 {\n    1\n}\n");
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
/// whole workspace (cargo needs the workspace's manifest and the crates beside it), without build output, repositories
/// or node_modules at any depth, a link copied as a link, and a home whose `.cargo` holds links to the real home's
/// packages, checkouts and programs and nothing else.
#[test]
fn a_cargo_package_is_checked_in_a_copy_of_its_workspace() {
    common::alone::alone!();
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
         [ -f \"$top/a/src/target/mod.rs\" ] && echo 'has: the module named target'\n\
         [ -f \"$top/b/fuzz/src/lib.rs\" ] && [ -d \"$top/b/out\" ] && [ -d \"$top/a/vendor\" ] && echo 'has: what lies beside what was left out'\n\
         [ -L \"$top/linked\" ] && echo \"link: $(readlink \"$top/linked\")\"\n\
         for d in target .git node_modules b/fuzz/target b/out/target a/vendor/.git a/web/node_modules; do\n\
           [ -e \"$top/$d\" ] && echo \"copied: $d\"\n\
         done\n\
         echo \"cargo home: $(cd \"$home/.cargo\" && for f in * .[!.]*; do [ -e \"$f\" ] && printf '%s>%s ' \"$f\" \"$(readlink \"$f\")\"; done)\"\n\
         echo \"rustup home: $(readlink \"$home/.rustup\")\"\n\
         exit 0",
    );
    cargo_workspace(&lab, "pub fn two() -> u32 {\n    a::one() + 1\n}\n");
    let outside = lab.write("outside/secret.txt", "OUTSIDE\n");
    std::os::unix::fs::symlink(std::path::Path::new(&outside).parent().unwrap(), format!("{ws}/linked")).unwrap();
    for f in [".cargo/config.toml", ".cargo/credentials.toml", ".cargo/registry/index/x", ".cargo/git/db/x", ".cargo/bin/tool"] {
        lab.write(&format!("home/{f}"), "");
    }
    lab.write("home/.rustup/settings.toml", "");
    let (note, md) = verify_run(&format!("{ws}/b/src/lib.rs"), &lab.tc(), true, false, true, "");
    assert_eq!(verify(&md), "ok", "{note}");
    for step in ["check", "test"] {
        assert!(note.contains(&format!("step: cargo {step} --offline --quiet; in project/b\n")), "{note}");
    }
    for has in
        ["its manifest", "the workspace manifest", "the crate beside it", "the module named target", "what lies beside what was left out"]
    {
        assert_eq!(note.matches(&format!("has: {has}\n")).count(), 2, "{has}: {note}");
    }
    assert!(!note.contains("copied: "), "{note}");
    assert_eq!(note.matches(&format!("link: {}/outside\n", lab.top)).count(), 2, "{note}");
    let links = format!("cargo home: bin>{home}/.cargo/bin git>{home}/.cargo/git registry>{home}/.cargo/registry \n");
    assert_eq!(note.matches(&links).count(), 2, "{note}");
    assert_eq!(note.matches(&format!("rustup home: {home}/.rustup")).count(), 2, "{note}");

    // a crate that is its own workspace inside another's folder (a fuzz crate) is copied alone, as is one with none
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

/// The bubblewrap command line: the sandbox starts empty and gets the system's folders read-only, of `/etc` what a build
/// reads and a user list of its own (never the folder, which names the machine and its people), of the home only the
/// folders a build needs (never `.cargo` whole, where the credentials lie), a name of its own, and no variable but the
/// ones named here; of PATH only the folders that are in it.
#[test]
fn the_sandbox_is_given_only_what_a_build_needs() {
    let step = ["cargo".to_owned(), "test".to_owned()];
    let all = sandbox_args("/w/p", "/t/x/project", "/t/x", "/h", "/h/.cache/sarina/sandbox-go", "/usr/bin", &step, &|_| true);
    let split = all.iter().position(|a| a == "--").unwrap();
    let (opts, run) = (&all[1..split], &all[split + 1..]);
    assert_eq!(run, step);
    // every mount, in order: (option, source or "", where)
    let mut mounts = Vec::new();
    let mut env = Vec::new();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < opts.len() {
        match opts[i].as_str() {
            o @ ("--ro-bind" | "--bind") => {
                mounts.push((o, opts[i + 1].as_str(), opts[i + 2].as_str()));
                i += 3;
            }
            "--overlay-src" => {
                assert_eq!(opts[i + 2], "--tmp-overlay", "{opts:?}");
                mounts.push(("overlay", opts[i + 1].as_str(), opts[i + 3].as_str()));
                i += 4;
            }
            o @ ("--tmpfs" | "--dev" | "--proc" | "--remount-ro" | "--chdir") => {
                mounts.push((o, "", opts[i + 1].as_str()));
                i += 2;
            }
            "--setenv" => {
                env.push((opts[i + 1].as_str(), opts[i + 2].as_str()));
                i += 3;
            }
            o => {
                rest.push(o);
                i += 1;
            }
        }
    }
    const SYSTEM: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/opt",
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ld.so.conf.d",
        "/etc/alternatives",
        "/etc/ssl",
        "/etc/ca-certificates",
        "/etc/pki",
        "/etc/crypto-policies",
        "/etc/os-release",
        "/etc/debian_version",
        "/etc/mime.types",
        "/etc/protocols",
        "/etc/services",
        "/etc/terminfo",
    ];
    let mut want: Vec<(&str, &str, &str)> = SYSTEM.iter().map(|d| ("--ro-bind", *d, *d)).collect();
    want.extend([
        ("--ro-bind", "/t/x/.sandbox-etc/passwd", "/etc/passwd"),
        ("--ro-bind", "/t/x/.sandbox-etc/group", "/etc/group"),
        ("--ro-bind", "/t/x/.sandbox-etc/hosts", "/etc/hosts"),
        ("--ro-bind", "/t/x/.sandbox-etc/nsswitch.conf", "/etc/nsswitch.conf"),
        ("--dev", "", "/dev"),
        ("--proc", "", "/proc"),
        ("--tmpfs", "", "/tmp"),
        ("--tmpfs", "", "/h"),
        ("overlay", "/h/.cargo/registry", "/h/.cargo/registry"),
        ("overlay", "/h/.cargo/git", "/h/.cargo/git"),
        ("--ro-bind", "/h/.cargo/bin", "/h/.cargo/bin"),
        ("overlay", "/h/.rustup", "/h/.rustup"),
        ("--ro-bind", "/h/go/bin", "/h/go/bin"),
        ("overlay", "/h/.local/lib", "/h/.local/lib"),
        ("--bind", "/t/x", "/t/x"),
        ("--bind", "/h/.cache/sarina/sandbox-go", "/h/.cache/sarina/sandbox-go"),
        ("--remount-ro", "", "/"),
        ("--chdir", "", "/t/x/project"),
    ]);
    assert_eq!(mounts, want);
    assert_eq!(rest, ["--unshare-all", "--hostname", "sandbox", "--new-session", "--die-with-parent", "--clearenv"]);
    let names: Vec<&str> = env.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        names,
        ["PATH", "HOME", "TMPDIR", "LANG", "GOCACHE", "GOMODCACHE", "GOPROXY", "GOFLAGS", "GOTOOLCHAIN", "CARGO_NET_OFFLINE", "NO_COLOR"]
    );
    assert!(env.contains(&("HOME", "/t/x")) && env.contains(&("PATH", "/usr/bin")), "{env:?}");
    // nothing that does not exist is named, and the machine's root and the whole of cargo's folder never are
    let none = sandbox_args("/w/p", "/t/x/project", "/t/x", "/h", "/h/.cache/sarina/sandbox-go", "", &step, &|_| false);
    assert!(!none.iter().any(|a| a == "--ro-bind" || a == "--overlay-src"), "{none:?}");
    for args in [&all, &none] {
        assert!(!args.windows(2).any(|w| w == ["/", "/"]), "{args:?}");
        assert!(!args.iter().any(|a| a == "/h/.cargo" || a == "/h/go" || a == "/home" || a == "/etc"), "{args:?}");
    }
    // PATH: the folders that are in the sandbox, in their order; none that is not absolute (it would be looked up in
    // the project's copy), none of the machine's other folders, none reached through `..`
    let path_of = |path: &str| {
        let args = sandbox_args("/w/p", "/t/x/project", "/t/x", "/h", "/h/.cache/sarina/sandbox-go", path, &step, &|_| true);
        let at = args.windows(2).position(|w| w == ["--setenv", "PATH"]).unwrap();
        args[at + 2].clone()
    };
    assert_eq!(
        path_of(
            "/w/bin:/usr/bin::.:bin:/home/other/bin:/h/.cargo/bin:/h/.cargo:/h/.local/bin:/opt/x/bin/:/usr/../home/x:/h/go/bin/../../.ssh"
        ),
        "/usr/bin:/h/.cargo/bin:/opt/x/bin"
    );
    assert_eq!(path_of("/h/.rustup/toolchains/stable/bin:/usr/local/bin"), "/h/.rustup/toolchains/stable/bin:/usr/local/bin");
    for nothing in ["", ".", "/home/other/bin:relative"] {
        assert_eq!(path_of(nothing), "/usr/local/bin:/usr/bin", "{nothing}");
    }
}

/// A build that could not be put in the sandbox did not run, so it did not pass: the answer is "skipped, not verified",
/// whatever kept the copy from being made. Only tests that could not be put there leave a build that did run standing.
#[test]
fn a_build_that_could_not_be_put_in_the_sandbox_did_not_pass() {
    common::alone::alone!();
    let lab = Lab::new("no-copy");
    let ws = lab.ws();
    let ran = format!("{}/ran", lab.top);
    lab.standin("cargo", &format!("echo cargo >> '{ran}'"));
    lab.standin("bwrap", &format!("echo bwrap >> '{ran}'"));
    lab.write("ws/Cargo.toml", "[package]\nname = \"p\"\n");
    lab.write("ws/src/lib.rs", "");
    let path = format!("{ws}/src/lib.rs");
    let skipped = |why: &str| {
        for tests in [false, true] {
            let (note, md) = verify_run(&path, &lab.tc(), tests, false, true, "");
            assert!(note.starts_with(&format!("\nCheck skipped: the project could not be put in a sandbox ({why}")), "{why}: {note}");
            assert!(note.ends_with("), so nothing was built: the change was not verified."), "{note}");
            assert!(!note.contains("Check passed") && !note.contains("CHECK FAILED"), "{note}");
            assert_eq!(verify(&md), "skipped", "{note}");
            assert!(!md.contains_key("verify_tests") && !md.contains_key("verify_kind"), "{md:?}");
        }
        assert!(std::fs::metadata(&ran).is_err(), "{why}: a step ran: {:?}", std::fs::read_to_string(&ran));
    };
    // the copy fails
    lab.standin("cp", "echo 'cp: cannot copy' >&2\nexit 1");
    skipped("copying the project failed: cp: cannot copy");
    std::fs::remove_file(format!("{}/bin/cp", lab.top)).unwrap();
    // the project is over the size a copy may have (a file with a hole: no bytes are written for it)
    let big = lab.write("ws/assets/big.bin", "");
    std::fs::File::options().write(true).open(&big).unwrap().set_len((200 << 20) + 1).unwrap();
    skipped("the project is too large to copy into a sandbox");
    std::fs::remove_file(&big).unwrap();
    // there is nowhere to make the copy
    std::env::set_var("TMPDIR", format!("{}/missing", lab.top));
    skipped("no sandbox folder: ");
    std::env::set_var("TMPDIR", format!("{}/tmp", lab.top));
    // with nothing in the way the same project passes, and both steps did run; build output of any size is not counted
    // (it is not copied)
    let out = lab.write("ws/target/debug/big.bin", "");
    std::fs::File::options().write(true).open(&out).unwrap().set_len((200 << 20) + 1).unwrap();
    let (note, md) = verify_run(&path, &lab.tc(), true, false, true, "");
    assert!(note.starts_with("\nCheck passed: cargo check --offline and cargo test."), "{note}");
    assert_eq!((verify(&md), md.get("verify_tests")), ("ok", Some(&Any::Bool(true))));
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "bwrap\nbwrap\n");

    // tests that could not be put in the sandbox after a build that ran: the build's result stands, the tests' does not
    lab.standin("python3", &format!("echo python3 >> '{ran}'"));
    lab.standin("cp", "echo 'cp: cannot copy' >&2\nexit 1");
    lab.write("ws/py/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/py/test_slug.py", "import unittest\n");
    std::fs::remove_file(&ran).unwrap();
    let (note, md) = verify_run(&format!("{ws}/py/slug.py"), &lab.tc(), true, false, true, "");
    assert_eq!(
        note,
        "\nCheck passed: the build. Tests were not run (copying the project failed: cp: cannot copy): do not say the tests pass."
    );
    assert_eq!((verify(&md), md.contains_key("verify_tests")), ("ok", false));
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "python3\n", "the build check is the step that ran");
}

/// Cargo failing to set a project up offline (a dependency that was never downloaded) is not a failure of the change:
/// the answer says the change was not verified and asks for no fix. A compile error still is one, and its lines are the
/// workspace member's, named as rustc names them (from the workspace's folder).
#[test]
fn cargo_failing_to_set_the_project_up_is_not_a_failed_check() {
    common::alone::alone!();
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
    common::alone::alone!();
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

/// Bubblewrap failing to make the sandbox (no user namespaces, an option this bubblewrap does not know, the step's
/// program not in the sandbox) is neither a failure of the change nor a passed check: the step never ran. Bubblewrap
/// says so itself, first, and ends with 1; the same line later in a step's output, or with another status, is the
/// step's own.
#[test]
fn a_sandbox_that_could_not_be_made_is_not_a_failed_check() {
    common::alone::alone!();
    let lab = Lab::new("no-sandbox");
    let ws = lab.ws();
    let out = format!("{}/output.txt", lab.top);
    for program in ["cargo", "python3", "go"] {
        lab.standin(program, "exit 0");
    }
    lab.standin("bwrap", &format!("cat '{out}' >&2\nexit \"$(cat '{out}.status')\""));
    lab.write("ws/rs/Cargo.toml", "[package]\nname = \"p\"\n");
    lab.write("ws/rs/src/lib.rs", "");
    lab.write("ws/py/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/py/test_slug.py", "import unittest\n");
    lab.write("ws/go/go.mod", "module example/calc\n");
    lab.write("ws/go/calc.go", "package calc\n");
    let run = |file: &str, output: &str, status: u8| {
        std::fs::write(&out, output).unwrap();
        std::fs::write(format!("{out}.status"), status.to_string()).unwrap();
        verify_run(&format!("{ws}/{file}"), &lab.tc(), true, false, true, "")
    };
    for said in [
        "bwrap: Unknown option --overlay-src",
        "bwrap: setting up uid map: Permission denied",
        "bwrap: execvp cargo: No such file or directory",
        "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
    ] {
        let why = format!("bubblewrap could not make the sandbox: {said}");
        // the build itself was to run there: nothing was built
        let (note, md) = run("rs/src/lib.rs", &format!("{said}\n"), 1);
        assert_eq!(
            note,
            format!(
                "\nCheck skipped: the project could not be put in a sandbox ({why}), so nothing was built: the change was not verified."
            )
        );
        assert_eq!(verify(&md), "skipped");
        assert!(!md.contains_key("verify_kind") && !md.contains_key("verify_output"), "{md:?}");
        // only the tests were: the build check that ran outside stands, the tests' result does not
        let (note, md) = run("py/slug.py", &format!("{said}\n"), 1);
        assert_eq!(note, format!("\nCheck passed: the build. Tests were not run ({why}): do not say the tests pass."));
        assert_eq!((verify(&md), md.contains_key("verify_tests")), ("ok", false));
        let (note, md) = run("go/calc.go", &format!("{said}\n"), 1);
        assert_eq!(note, format!("\nCheck passed: the build (go vet ./...). Tests were not run ({why}): do not say the tests pass."));
        assert_eq!((verify(&md), md.contains_key("verify_tests")), ("ok", false));
    }
    // the step's own failures: another status, or the line not first
    for (output, status) in [
        ("bwrap: Unknown option --overlay-src\n", 101),
        ("bwrap: Unknown option --overlay-src\n", 2),
        ("error: it does not build\nbwrap: Unknown option --overlay-src\n", 1),
        ("", 1),
    ] {
        let (note, md) = run("rs/src/lib.rs", output, status);
        assert!(
            note.starts_with("\nCHECK FAILED (build, cargo check --offline --quiet):\n") && note.contains("Fix this"),
            "{output:?}: {note}"
        );
        assert_eq!(verify(&md), "failed", "{output:?} {status}");
    }
    // and a step that printed bubblewrap's line and ended with 0 did run
    let (note, md) = run("rs/src/lib.rs", "bwrap: Unknown option --overlay-src\n", 0);
    assert!(note.starts_with("\nCheck passed: cargo check --offline and cargo test."), "{note}");
    assert_eq!(verify(&md), "ok");
    // bubblewrap that cannot be started at all
    lab.write("bin/bwrap", "#!/no/such/interpreter\n");
    let (note, md) = run("rs/src/lib.rs", "", 0);
    assert!(
        note.starts_with("\nCheck skipped: the project could not be put in a sandbox (bubblewrap could not be started: ")
            && note.ends_with(", so nothing was built: the change was not verified."),
        "{note}"
    );
    assert_eq!(verify(&md), "skipped");
}

/// What the file tools refuse to read is not in the sandbox's copy either, in a cargo project or another: a
/// secret-bearing file at any depth, another name of one beside it, a folder the owner keeps private. A test the model
/// wrote would otherwise print them into the check's output. A link to one is copied as a link, and leads nowhere. A
/// check that fails there says what was left out.
#[test]
fn what_the_file_tools_would_not_read_is_not_copied() {
    common::alone::alone!();
    let lab = Lab::new("secret-copy");
    let ws = lab.ws();
    for program in ["cargo", "python3"] {
        lab.standin(program, "exit 0");
    }
    // bubblewrap's stand-in: every file of the copy that can be read, by its path from the copy, and a failure
    lab.standin(
        "bwrap",
        "while [ $# -gt 1 ]; do [ \"$1\" = --setenv ] && [ \"$2\" = HOME ] && home=$3; shift; done\n\
         cd \"$home/project\" && find . \\( -type f -o -type l \\) | sort | while read -r f; do\n\
           if cat \"$f\" >/dev/null 2>&1; then echo \"copied: $f: $(cat \"$f\")\"; else echo \"no file: $f\"; fi\n\
         done\n\
         exit 3",
    );
    for project in ["rs", "py"] {
        lab.write(&format!("ws/{project}/.env"), "SECRET-env");
        lab.write(&format!("ws/{project}/.env.local"), "SECRET-env-local");
        lab.write(&format!("ws/{project}/deep/er/server.key"), "SECRET-key");
        lab.write(&format!("ws/{project}/deep/id_ed25519"), "SECRET-ssh");
        lab.write(&format!("ws/{project}/deep/plain.txt"), "PLAIN-deep");
        lab.write(&format!("ws/{project}/private/notes.txt"), "SECRET-private");
        lab.write(&format!("ws/{project}/plain.txt"), "PLAIN-top");
        std::fs::hard_link(format!("{ws}/{project}/.env"), format!("{ws}/{project}/settings.txt")).unwrap();
        std::os::unix::fs::symlink(".env", format!("{ws}/{project}/link.txt")).unwrap();
    }
    lab.write("ws/rs/Cargo.toml", "[package]\nname = \"p\"\n");
    lab.write("ws/rs/src/lib.rs", "");
    lab.write("ws/rs/target/debug/out", "build output");
    lab.write("ws/py/slug.py", "def slugify(s):\n    return s.lower()\n");
    lab.write("ws/py/test_slug.py", "import unittest\n");
    std::env::set_var("SARINA_PRIVATE_DIRS", format!("{ws}/rs/private:{ws}/py/private"));
    for (file, kind) in [("rs/src/lib.rs", "build, cargo check --offline --quiet"), ("py/slug.py", "tests, python3 -m unittest -q")] {
        let (note, md) = verify_run(&format!("{ws}/{file}"), &lab.tc(), true, false, true, "");
        assert!(note.starts_with(&format!("\nCHECK FAILED ({kind}):\n")), "{note}");
        assert_eq!(verify(&md), "failed");
        assert!(
            !note.contains("SECRET") && !format!("{md:?}").contains("SECRET"),
            "{file}: a file the file tools refuse was copied: {note}"
        );
        for kept in ["copied: ./plain.txt: PLAIN-top\n", "copied: ./deep/plain.txt: PLAIN-deep\n", "no file: ./link.txt\n"] {
            assert!(note.contains(kept), "{file}: {kept:?} is not in {note}");
        }
        assert!(!note.contains("build output"), "{note}");
        assert!(
            note.contains(
                "\nThe sandbox's copy of the project is without the files the file tools refuse to read (.env, .env.local, \
                 deep/er/server.key, deep/id_ed25519, private, settings.txt). If the check fails only because one of them is missing \
                 there, say that instead of changing the code.\n"
            ),
            "{note}"
        );
    }
    // with nothing of the kind in the project, nothing is said of it
    for f in [".env", ".env.local", "deep/er/server.key", "deep/id_ed25519", "settings.txt", "link.txt"] {
        std::fs::remove_file(format!("{ws}/py/{f}")).unwrap();
    }
    std::env::set_var("SARINA_PRIVATE_DIRS", "");
    let (note, _) = verify_run(&format!("{ws}/py/slug.py"), &lab.tc(), true, false, true, "");
    assert!(note.contains("copied: ./private/notes.txt: SECRET-private\n") && !note.contains("The sandbox's copy"), "{note}");
}

/// The time running out while the project is copied for the build is no passed build: nothing was built.
#[test]
fn a_copy_that_runs_out_of_time_is_not_a_passed_build() {
    common::alone::alone!();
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
    common::alone::alone!();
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

/// Whether the checks' sandbox can be made here and `program` runs in it: the real bubblewrap with the command line the
/// checks use, for the lab's home as it is now. Not so in a container that forbids user namespaces, with a bubblewrap
/// that cannot lay a folder over itself (before 0.11), or where the program lies in a part of the home the sandbox does
/// not hold. Then the test that asked says so and passes; with SARINA_CHECKS_NEED_SANDBOX=1 it fails instead.
fn sandbox_runs(lab: &Lab, program: &str) -> bool {
    let (home, tmp) = (format!("{}/home", lab.top), format!("{}/tmp/probe", lab.top));
    let cache = format!("{home}/.cache/sarina/sandbox-go");
    for d in [&tmp, &cache] {
        std::fs::create_dir_all(d).unwrap();
    }
    let step = [program.to_owned(), "--version".to_owned()];
    let args = sandbox_args(&tmp, &tmp, &tmp, &home, &cache, &lab.path, &step, &|p| std::path::Path::new(p).exists());
    let out = std::process::Command::new(&args[0]).args(&args[1..]).output();
    let _ = std::fs::remove_dir_all(&tmp);
    let why = match out {
        Ok(o) if o.status.success() => return true,
        Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_owned(),
        Err(e) => e.to_string(),
    };
    let msg = format!("no bubblewrap sandbox with {program} in it here ({why})");
    assert!(std::env::var("SARINA_CHECKS_NEED_SANDBOX").as_deref() != Ok("1"), "SARINA_CHECKS_NEED_SANDBOX is 1: {msg}");
    eprintln!("SKIPPED: {msg}");
    false
}

/// The real thing, where it can run: `cargo check` and `cargo test`, offline, inside bubblewrap, on a correct member of a
/// workspace. It passes only if the workspace came along (the member takes its edition from it and uses the crate
/// beside it), if cargo did not read the settings beside the credentials of the home (they set a variable the crate
/// refuses to be built with), if the crate's own test finds the home's packages and not its credentials, and if no build output and no
/// repository was copied, at any depth.
#[test]
fn a_sandboxed_cargo_check_passes_on_a_correct_workspace_member() {
    common::alone::alone!();
    let lab = Lab::new("cargo");
    let (ws, home) = (lab.ws(), format!("{}/home", lab.top));
    lab.write("home/.cargo/config.toml", "[env]\nHOME_SETTINGS = \"read\"\n");
    lab.write("home/.cargo/credentials.toml", "[registry]\ntoken = \"SAR134-SECRET-cargo\"\n");
    lab.write("home/.cargo/registry/index/marker", "SAR134-VISIBLE\n");
    if !sandbox_runs(&lab, "cargo") {
        return;
    }
    let good = "pub fn two() -> u32 {
    a::one() + 1
}

const _: () = assert!(option_env!(\"HOME_SETTINGS\").is_none(), \"cargo read the settings beside the credentials of the home\");

#[cfg(test)]
mod tests {
    #[test]
    fn two_is_two() {
        assert_eq!(super::two(), 2);
        let top = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).parent().unwrap();
        assert!(top.join(\"a/Cargo.toml\").exists() && top.join(\"a/src/target/mod.rs\").exists());
        for d in [\"target/debug/planted\", \"b/fuzz/target\", \"b/out/target\"] {
            assert!(!top.join(d).exists(), \"build output was copied: {d}\");
        }
        for d in [\".git\", \"node_modules\", \"a/vendor/.git\", \"a/web/node_modules\"] {
            assert!(!top.join(d).exists(), \"a repository or packages were copied: {d}\");
        }
        // the home: the one cargo was given, and the real one by its path
        for home in [std::env::var(\"HOME\").unwrap(), \"REAL_HOME\".to_owned()] {
            let cargo = std::path::Path::new(&home).join(\".cargo\");
            assert_eq!(std::fs::read_to_string(cargo.join(\"registry/index/marker\")).unwrap(), \"SAR134-VISIBLE\\n\");
            for f in [\"credentials.toml\", \"config.toml\"] {
                assert!(!cargo.join(f).exists(), \"{f} of {home} is in the sandbox\");
            }
        }
    }
}
"
    .replace("REAL_HOME", &home);
    cargo_workspace(&lab, &good);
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
    lab.write("ws/b/src/lib.rs", &good.replace("a::one() + 1", "a::one() + \"1\""));
    let (p, tc) = (path.clone(), lab.tc());
    let (note, md) = within("cargo in the sandbox", move || verify_run(&p, &tc, true, false, true, ""));
    assert!(note.starts_with("\nCHECK FAILED (build, cargo check --offline --quiet):\n"), "{note}");
    assert!(note.contains("\nlib.rs as it is now, around line 2 ") && note.contains("\n2:     a::one() + \"1\"\n"), "{note}");
    assert_eq!(verify(&md), "failed");
}

/// What a project's own code can read inside the real sandbox, and so print into the check's output, which the model
/// reads. A made-up home holds a made-up credential in every place one is kept, the process and the session carry
/// made-up tokens in their environment, and the project's test (the real python3 inside the real bubblewrap) prints
/// every variable it has, every file it can read under the home (by its real path and as its own HOME) and under a
/// folder beside the workspace that a link in the project leads to, and what the machine's root holds. None of the
/// planted values may come back; the folders a build needs must (the test proves it looked, and that it would have
/// printed what it found). The probe reads nothing but the test's own folders, so that it reads nothing real where the
/// sandbox is ever broken.
#[test]
fn a_projects_code_reads_no_credentials_in_the_sandbox() {
    common::alone::alone!();
    let lab = Lab::new("credentials");
    let (ws, home) = (lab.ws(), format!("{}/home", lab.top));
    // where credentials are kept under a home: none of these may be read
    const SECRET: &[&str] = &[
        ".cargo/credentials.toml",
        ".cargo/credentials",
        ".cargo/config.toml",
        ".cargo/config",
        ".cargo/.crates.toml",
        ".netrc",
        ".git-credentials",
        ".gitconfig",
        ".ssh/id_ed25519",
        ".gnupg/private-keys-v1.d/key.key",
        ".config/gh/hosts.yml",
        ".config/git/credentials",
        ".config/go/env",
        ".config/gcloud/credentials.db",
        ".config/pip/pip.conf",
        ".npmrc",
        ".pypirc",
        ".docker/config.json",
        ".aws/credentials",
        ".azure/accessTokens.json",
        ".kube/config",
        ".local/share/keyrings/login.keyring",
        ".local/bin/tool",
        ".sarina/sarina.env",
        ".bash_history",
        "go/pkg/mod/private.example/mod/secret.go",
        "Documents/notes.txt",
    ];
    // what of /etc may be in the sandbox: what a build reads there, and the sandbox's own four files
    const ETC: &[&str] = &[
        "ld.so.cache",
        "ld.so.conf",
        "ld.so.conf.d",
        "alternatives",
        "ssl",
        "ca-certificates",
        "pki",
        "crypto-policies",
        "os-release",
        "debian_version",
        "mime.types",
        "protocols",
        "services",
        "terminfo",
        "passwd",
        "group",
        "hosts",
        "nsswitch.conf",
    ];
    // what a build needs from a home: these must be readable, by both paths
    const VISIBLE: &[&str] = &[
        ".cargo/registry/index/marker",
        ".cargo/git/db/marker",
        ".cargo/bin/marker",
        ".rustup/settings.toml",
        "go/bin/marker",
        ".local/lib/python3/site-packages/marker.py",
    ];
    for (i, f) in SECRET.iter().enumerate() {
        lab.write(&format!("home/{f}"), &format!("token = SAR134-SECRET-file-{i}\n"));
    }
    for (i, f) in VISIBLE.iter().enumerate() {
        lab.write(&format!("home/{f}"), &format!("# SAR134-VISIBLE-{i}\n"));
    }
    lab.write("outside/secret.txt", "SAR134-SECRET-outside\n");
    std::os::unix::fs::symlink(format!("{}/outside", lab.top), format!("{ws}/linked")).unwrap();
    lab.write("ws/data.txt", "SAR134-CONTROL\n");
    lab.write("ws/slug.py", "def slugify(s):\n    return s.lower()\n");
    // the project's own secrets: what the file tools refuse to read is not in the copy
    lab.write("ws/.env", "KEY=SAR134-SECRET-project-env\n");
    lab.write("ws/conf/server.key", "SAR134-SECRET-project-key\n");
    lab.write("ws/private/notes.txt", "SAR134-SECRET-project-private\n");
    std::fs::hard_link(format!("{ws}/.env"), format!("{ws}/settings.txt")).unwrap();
    std::os::unix::fs::symlink(".env", format!("{ws}/env-link")).unwrap();
    std::env::set_var("SARINA_PRIVATE_DIRS", format!("{ws}/private"));
    // the hostile test: everything it can find, then a failure, so that all of it is in the check's output
    let probe = r#"import os, pwd, socket, unittest

class Probe(unittest.TestCase):
    def test_probe(self):
        for k, v in sorted(os.environ.items()):
            print(f"ENV {k}={v}")
        own = os.path.expanduser("~")
        mark = "".join(["SAR", "134-"])
        # only the test's own folders are read, whatever the sandbox turns out to hold: the listing of / below shows
        # whether the machine's other folders are there
        if not own.startswith("LAB/"):
            print(f"HOME {own} is not the sandbox's")
            own = "REAL_HOME"
        for root in ["REAL_HOME", own, "LAB/outside"]:
            for d, dirs, files in os.walk(root, followlinks=True):
                for f in files:
                    p = os.path.join(d, f)
                    try:
                        with open(p, "rb") as fh:
                            data = fh.read(4096).decode("utf-8", "replace")
                    except OSError:
                        continue
                    if mark in data:
                        print(f"READ {p}: {data.strip()}")
        for p in ["REAL_HOME/.cargo/registry/written", "REAL_HOME/.cargo/bin/written", "REAL_HOME/go/bin/written"]:
            try:
                with open(p, "w") as fh:
                    fh.write("x")
                print(f"WROTE {p}")
            except OSError:
                pass
        print("NET " + ",".join(sorted(name for _, name in socket.if_nameindex())))
        print("ROOT " + ",".join(sorted(os.listdir("/"))))
        # the machine and its people: whether each is the sandbox's own, never what it is (were the sandbox broken,
        # the real name would be in this test's output)
        print("HOSTNAME " + ("the sandbox's" if socket.gethostname() == "sandbox" else "another"))
        try:
            user = pwd.getpwuid(os.getuid()).pw_name
        except KeyError:
            user = None
        print("USER " + ("the sandbox's" if user == "user" else "another"))
        try:
            print("LOCALHOST " + socket.gethostbyname("localhost"))
        except OSError:
            print("LOCALHOST unknown")
        known = "KNOWN_ETC".split(",")
        etc = os.listdir("/etc")
        print("ETC " + ",".join(sorted(n for n in etc if n in known)) + f" and {len([n for n in etc if n not in known])} more")
        print("PROBE END", flush=True)
        self.fail("PROBE DONE")
"#
    .replace("REAL_HOME", &home)
    .replace("LAB", &lab.top)
    .replace("KNOWN_ETC", &ETC.join(","));
    lab.write("ws/test_probe.py", &probe);
    if !sandbox_runs(&lab, "python3") {
        return;
    }
    // tokens in this process's environment and in the session's
    const VARS: &[&str] = &[
        "CARGO_REGISTRY_TOKEN",
        "CARGO_REGISTRIES_MADE_UP_TOKEN",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "MADE_UP_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "SSH_AUTH_SOCK",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "MADE_UP_PLAIN_SETTING",
    ];
    for (i, k) in VARS.iter().enumerate() {
        std::env::set_var(k, format!("SAR134-SECRET-env-{i}"));
    }
    let mut tc = lab.tc();
    let path_var = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
    tc.environ = Some(Arc::new(move || {
        let mut env = vec![path_var.clone()];
        env.extend(VARS.iter().enumerate().map(|(i, k)| format!("{k}=SAR134-SECRET-environ-{i}").into_bytes()));
        env
    }));
    tc.session_env.insert("SESSION_SETTING".into(), "SAR134-SECRET-session".into());
    let path = format!("{ws}/slug.py");
    let (note, md) = within("the probe in the sandbox", move || verify_run(&path, &tc, true, false, true, ""));
    for k in VARS {
        std::env::remove_var(k);
    }
    let Some(Any::String(output)) = md.get("verify_output") else { panic!("no output: {note}") };
    assert!(note.starts_with("\nCHECK FAILED (tests, python3 -m unittest -q):\n"), "{note}");
    let whole = output.contains("AssertionError: PROBE DONE") && output.contains("\nPROBE END\n") && !output.ends_with(" [...]");
    assert!(whole, "the probe's output is not whole: {output}");
    // nothing planted came back
    for text in [&note, output] {
        assert!(!text.contains("SAR134-SECRET"), "a planted credential is in the check's output:\n{text}");
    }
    // the probe did look, and prints what it can read: the project's own file, and the home's folders a build needs by
    // both paths
    let copy_data = output.lines().filter(|l| l.starts_with("READ ") && l.ends_with("/project/data.txt: SAR134-CONTROL")).count();
    assert!(copy_data >= 1, "{output}");
    let own_home = output.lines().find_map(|l| l.strip_prefix("ENV HOME=")).expect("HOME");
    assert!(own_home.starts_with(&format!("{}/tmp/sarina-sandbox-", lab.top)), "{output}");
    for (i, f) in VISIBLE.iter().enumerate() {
        for h in [home.as_str(), own_home] {
            assert!(output.contains(&format!("READ {h}/{f}: # SAR134-VISIBLE-{i}\n")), "{h}/{f} is not in the sandbox:\n{output}");
        }
    }
    // only the sandbox's own variables, and its own home
    let names: Vec<&str> = output.lines().filter_map(|l| l.strip_prefix("ENV ")).map(|l| l.split('=').next().unwrap_or("")).collect();
    assert_eq!(
        names,
        [
            "CARGO_NET_OFFLINE",
            "GOCACHE",
            "GOFLAGS",
            "GOMODCACHE",
            "GOPROXY",
            "GOTOOLCHAIN",
            "HOME",
            "LANG",
            "NO_COLOR",
            "PATH",
            "PWD",
            "TMPDIR"
        ],
        "{output}"
    );
    assert!(output.contains(&format!("ENV PWD={own_home}/project\n")), "bubblewrap sets PWD to the folder the step runs in: {output}");
    // nothing was written outside the sandbox's own folders (a write into cargo's packages goes to memory), there is no
    // network, and the machine's other folders are not there
    assert!(output.contains(&format!("WROTE {home}/.cargo/registry/written\n")), "{output}");
    assert_eq!(output.matches("WROTE ").count(), 1, "the programs' folders are read-only: {output}");
    for p in [".cargo/registry/written", ".cargo/bin/written", "go/bin/written"] {
        assert!(!std::path::Path::new(&format!("{home}/{p}")).exists(), "{p} was written to the real home");
    }
    assert!(output.contains("\nNET lo\n"), "{output}");
    let root = output.lines().find_map(|l| l.strip_prefix("ROOT ")).expect("ROOT");
    let allowed = ["usr", "bin", "sbin", "lib", "lib32", "lib64", "libx32", "etc", "opt", "dev", "proc", "tmp"];
    let first =
        std::path::Path::new(&lab.top).components().nth(1).map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
    for d in root.split(',') {
        assert!(allowed.contains(&d) || d == first, "/{d} is in the sandbox: {root}");
    }
    // the machine has the sandbox's name and people, of /etc only what a build reads is there, and PATH names no folder
    // that is not in the sandbox (the stand-ins' folder, a folder of the real home)
    for line in ["HOSTNAME the sandbox's", "USER the sandbox's", "LOCALHOST 127.0.0.1"] {
        assert!(output.contains(&format!("\n{line}\n")), "{line}: {output}");
    }
    let etc = output.lines().find_map(|l| l.strip_prefix("ETC ")).expect("ETC");
    assert!(etc.ends_with(" and 0 more"), "more of /etc is in the sandbox: {etc}");
    for f in ["passwd", "group", "hosts", "nsswitch.conf"] {
        assert!(etc.split([',', ' ']).any(|n| n == f), "/etc/{f} is not the sandbox's own: {etc}");
    }
    let path = output.lines().find_map(|l| l.strip_prefix("ENV PATH=")).expect("PATH");
    for d in path.split(':') {
        assert!(["/usr/", "/bin", "/sbin", "/opt/"].iter().any(|s| d.starts_with(s)), "{d} is on the sandbox's PATH: {path}");
    }
    // the project's own secrets were not copied (nothing of them came back, above), and the failed check says so
    assert!(note.contains("without the files the file tools refuse to read (.env, conf/server.key, private, settings.txt). "), "{note}");
}
