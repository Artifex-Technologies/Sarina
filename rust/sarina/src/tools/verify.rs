//! Go: `go/tools/verify.go`, `localise.go` and `checkcode.go`: the check after write_file or edit_file changes a code file
//! (a build or syntax check of its language, and the project's tests where they may run: in a bubblewrap sandbox on a
//! copy of the project, or on the project itself only when shell commands are allowed and there is no sandbox), the line
//! that says which test failed and where its function is, and `check_code`, which runs the same checks on demand
//! (testdata/parity/checks.json, against stand-ins for every program). Everything read from a check is bounded: the
//! first and the last MiB of its output.
//!
//! The sandbox runs the project's own code (a build script, a test), and what that code prints is read by the model, so
//! the sandbox holds only what a build needs: the system's programs and libraries (SANDBOX_SYSTEM, read-only), of
//! `/etc` what a build reads (SANDBOX_ETC) and a user list of the sandbox's own, the copy of the project in a temporary
//! folder that is also the step's home, Go's build cache of the sandbox's own, and of the real home the few folders
//! the step's tools keep there (SANDBOX_HOME: cargo's downloaded packages and programs, rustup's toolchains, Go's
//! programs, Python's packages), linked from the sandbox's home so the tools find them. Nothing else of the home is
//! there: not cargo's `credentials.toml` or `config.toml` (which may hold a registry's token), no key, no other
//! program's settings; nor any other folder of the machine, its name, a variable of this process's environment (of
//! PATH, the folders that are in the sandbox), or a network. The copy is without the files the file tools would refuse
//! to read (a `.env`, a key, a private folder): a test the model wrote could print them. A cargo package is copied with
//! the workspace it belongs to, without build output, and checked from its own folder in the copy; a failure of cargo
//! to set the project up offline (a dependency that was never downloaded) is reported as not verified, not as a failure
//! of the change. A check passed only if its program ran and ended with status 0: a build that could not be put in the
//! sandbox, or whose sandbox bubblewrap could not make, is reported as not verified.
//!
//! A check that was ended before it finished (its time ran out, or the call was cancelled) neither passed nor failed:
//! it is reported as that (`verify` is "timeout"), not as a failure to fix.
//!
//! A check's output is untrusted: the project's own code writes it, and so does the file just changed (`bash -n` prints
//! the line it cannot parse). The lines of a file it names are shown only where the file tools would read that file
//! ([`Shown`]): inside the workspace after links are followed, never a secret-bearing or private path.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::goany::Any;
use crate::gotext::{self, to_valid_utf8, trim_space};
use crate::tools::exec::{child_env, exit_error, go_duration, look_path_go, parent_env, run_program, Capture, HeadTail, Prog};
use crate::tools::files::{arg_str, clip_text, fail, read_bounded, read_lines};
use crate::tools::fsutil::{rel_path, resolve_for_write, resolve_in_root};
use crate::tools::private::{is_private, private_guard};
use crate::tools::registry::{Context, Output};
use crate::tools::secret::{hard_linked_to_secret, is_secret_path, secret_guard};
use crate::{gopath, goregexp};

const VERIFY_TIMEOUT: Duration = Duration::from_secs(90);
/// What is kept of a check's output at each end.
pub const MAX_CHECK_OUTPUT: usize = 1 << 20;
const SANDBOX_MAX_BYTES: u64 = 200 << 20;
/// The folders the size limit of a sandbox copy does not count, wherever they lie (Go's rule): a repository's history,
/// and build output and packages that can be many times the size of the project. A cargo project's copy leaves them
/// out as well ([`left_out_of_cargo`]). Only a cargo project's: in a Go or Python project a folder named `target` may be
/// a package the tests import.
const SANDBOX_LEFT_OUT: &[&[u8]] = &[b".git", b"node_modules", b"target"];
/// What a sandboxed step sees of the system, read-only, where it exists: the programs and their libraries. No other
/// folder of the machine is in the sandbox (no `/home`, `/var`, `/mnt`, `/media`, `/srv`, `/sys`, `/run`).
const SANDBOX_SYSTEM: &[&str] = &["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/opt"];
/// What a sandboxed step sees of `/etc`, read-only, where it exists: what a compiler, a linker and an interpreter read
/// there (the loader's list of libraries, the distribution's choice among programs, certificates, the system's name
/// and version, tables of names). Not the folder: `/etc` names the machine (`hostname`, `machine-id`, `hosts`), its
/// people (`passwd`), its disks and its networks, and holds other programs' settings that anyone may read.
const SANDBOX_ETC: &[&str] = &[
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
];
/// The files of `/etc` a sandbox gets of its own ([`sandbox_etc`]), written into SANDBOX_ETC_OWN of its temporary
/// folder: one user named `user` whose home is that folder, `localhost`, and names looked up in files only.
const SANDBOX_ETC_FILES: &[&str] = &["passwd", "group", "hosts", "nsswitch.conf"];
const SANDBOX_ETC_OWN: &str = ".sandbox-etc";
/// The name a sandboxed step's machine has (the real one is not the model's to read).
const SANDBOX_HOSTNAME: &str = "sandbox";
/// What a sandboxed step may use from the real home, and whether it may write there (into memory; the folder itself is
/// never written): the packages cargo downloaded and its checkouts (cargo unpacks a package there on first use), cargo's
/// and Go's installed programs, rustup's toolchains, Python's user packages. Each is put at its own path and linked
/// from the sandbox's home. Folders, not files beside them: `~/.cargo/credentials.toml` and `~/.cargo/config.toml`
/// are not in the sandbox, nor is anything a later version of a tool puts beside them.
const SANDBOX_HOME: &[(&str, bool)] =
    &[(".cargo/registry", true), (".cargo/git", true), (".cargo/bin", false), (".rustup", true), ("go/bin", false), (".local/lib", true)];

fn re(go: &str) -> Regex {
    goregexp::compile(go).expect("a fixed pattern")
}

static CARGO_MANIFEST_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\[package\]"));
static CARGO_WORKSPACE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\[workspace[\].]"));
static CARGO_PACKAGE_TABLE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?ms)^\[package\]$(.*?)(?:^\[|\z)"));
static CARGO_PACKAGE_WORKSPACE_RE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^workspace\s*=\s*"([^"\n]+)""#));
/// What cargo prints when it cannot set a project up offline: a dependency that was never downloaded or lies outside
/// what the sandbox holds, a workspace it cannot find. The change under check did not cause these. Cargo's own lines
/// only, as it writes them: its `error: ` at the start of a line, or a cause two spaces in beneath it. The same words
/// in a source line that rustc quotes, or in what a test printed, are not cargo's.
static CARGO_SETUP_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?m)^(?:error: (?:no matching package (?:named|found)|failed to get `[^`\n]*` as a dependency",
        r"|failed to load manifest for (?:workspace member|dependency)|failed to download)",
        r"|  (?:failed to find a workspace root|failed to load source for dependency",
        r"|.*(?:you are in the offline mode|but --offline was specified))).*$"
    ))
});
/// What shows that cargo did set the project up: rustc pointing at a source line, the test harness's summary. A step
/// that got this far failed on the code, whatever else its output says.
static CARGO_RAN_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^ *--> |^test result: "));
static ERR_AT_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?m)(?:^|[\s"(])((?:\.{0,2}/)?[\w./-]+\.(?:go|py|rs|sh|js|mjs)):(\d+)(?::\d+)?|File "([^"]+)", line (\d+)"#));
static INNER_QUOTE_RE: LazyLock<Regex> = LazyLock::new(|| re(r#""[^"\\\n]*[A-Za-z:=] ?"[^",)\n]+"[^"\n]*%[a-z]"#));
static QUOTED_GLOB_RE: LazyLock<Regex> = LazyLock::new(|| re(r#""[^"\n]*/\*[^"\n]*""#));
static TEST_FILE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(^test_.*\.py$|_test\.(py|go)$|\.(test|spec)\.(js|ts|mjs)$|^tests?\.rs$)"));
static GO_FAIL_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*--- FAIL: (\S+)"));
static GO_ASSERT_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s+([\w.-]+_test\.go):(\d+): (.*)$"));
static GO_PANIC_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^panic: (.*?)(?: \[recovered[^\]]*\])?$"));
static GO_FRAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(\S+)\(.*\)\n\t(\S+\.go):(\d+)"));
static PY_FRAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^[ \t]*File "([^"]+)", line (\d+)(?:, in (\S+))?\n(?:[ \t]+(.*)\n)?"#));
static PY_TEST_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(?:FAIL|ERROR): (\S+) \(([\w.]+)\)"));
static PY_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^((?:\w+\.)*\w*(?:Error|Exception|Exit|Interrupt)\b.*)$"));
static CALL_NAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"\b([A-Za-z_]\w*)\s*\("));
static GO_BUILD_BAD_RE: LazyLock<Regex> = LazyLock::new(|| re(r"\[(?:build|setup) failed\]"));
static GO_FAIL_CALL_RE: LazyLock<Regex> = LazyLock::new(|| re(r"\.(?:Error|Errorf|Fatal|Fatalf|Fail|FailNow)\("));

const CODE_EXTS: &[&str] = &[".go", ".py", ".rs", ".sh", ".bash", ".js", ".mjs"];

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

fn lossy(b: &[u8]) -> String {
    gotext::lossy(b)
}

fn join(a: &str, b: &str) -> String {
    lossy(&gopath::join(&[a.as_bytes(), b.as_bytes()]))
}

fn dir_of(p: &str) -> String {
    lossy(&gopath::dir(p.as_bytes()))
}

fn base_of(p: &str) -> String {
    lossy(&gopath::base(p.as_bytes()))
}

/// Go's `filepath.Ext`.
fn ext_of(p: &str) -> &str {
    let last = p.rfind('/').map(|i| i + 1).unwrap_or(0);
    match p[last..].rfind('.') {
        Some(i) => &p[last + i..],
        None => "",
    }
}

fn is_abs(p: &str) -> bool {
    p.starts_with('/')
}

/// Go's `strconv.Atoi` as these callers use it: the error ignored, an overflow clamped as Go clamps it.
fn atoi(s: &str) -> i64 {
    let mut n: i64 = 0;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            return 0;
        }
        n = n.saturating_mul(10).saturating_add(i64::from(c - b'0'));
    }
    n
}

/// Go's `regexp.QuoteMeta`.
fn quote_meta(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Go's `clipLines`: at most n lines, the first and the last half, with how many were left out.
pub fn clip_lines(s: &str, n: usize) -> String {
    let ls: Vec<&str> = s.split('\n').collect();
    if ls.len() <= n {
        return s.to_owned();
    }
    let h = n / 2;
    format!("{}\n[... {} lines left out ...]\n{}", ls[..h].join("\n"), ls.len() - n, ls[ls.len() - h..].join("\n"))
}

// ---- the decisions --------------------------------------------------------------------------------------------------------

/// Go's `verifyMode`: whether a change's tests run, on the project itself (trusted), in a sandbox. In the sandbox
/// whenever there is one, at every access tier; on the project itself only when shell commands are allowed and there is
/// no sandbox (they run the project's own code); otherwise not at all. Go's function also read SARINA_VERIFY_TESTS and
/// the access tier, and neither could change its answer (the fixture's 64 cases vary both).
pub fn verify_mode_with(shell: bool, getenv: &dyn Fn(&str) -> String, bwrap: bool) -> (bool, bool, bool) {
    let sandbox = bwrap && getenv("SARINA_SANDBOX_TESTS") != "off";
    let trusted = shell && !sandbox;
    (trusted || sandbox, trusted, sandbox)
}

fn getenv(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn have_bwrap() -> bool {
    look_path_go("bwrap").is_ok()
}

/// Go's `verifyCode`: the checks for a changed file, in the mode this process's settings give.
pub fn verify_code(path: &[u8], tc: &Context) -> (String, BTreeMap<String, Any>) {
    let (tests, trusted, sandbox) = verify_mode_with(tc.permissions.allow_shell_commands, &getenv, have_bwrap());
    verify_run(&lossy(path), tc, tests, trusted, sandbox, "shell commands are off in this session")
}

/// Go's `findUp`: the nearest folder at or above dir holding name.
fn find_up(dir: &str, name: &str) -> Option<String> {
    let mut d = dir.to_owned();
    loop {
        if std::fs::metadata(join(&d, name)).is_ok() {
            return Some(d);
        }
        let parent = dir_of(&d);
        if parent == d {
            return None;
        }
        d = parent;
    }
}

fn dir_exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_dir())
}

/// The folder of the cargo workspace the package in `pkg` belongs to, as cargo finds it: `pkg` itself when its manifest
/// has a workspace table, else the folder its `package.workspace` names, else the nearest folder above whose manifest has
/// one (`[workspace.package]` alone counts). `pkg` when there is none, or when the one named does not hold the package
/// or has no workspace table itself: then there is nothing above `pkg` to copy (a package's manifest is the project's
/// own text, and may not choose a folder above it to be copied by naming it). The manifests are read as lines, not as
/// TOML: a wrong answer here costs a check that cargo then refuses, which is reported as not verified.
fn cargo_workspace_root(pkg: &str) -> String {
    let manifest = |dir: &str| read_bounded(join(dir, "Cargo.toml").as_bytes()).map(|d| lossy(&d)).unwrap_or_default();
    let own = manifest(pkg);
    if CARGO_WORKSPACE_RE.is_match(&own) {
        return pkg.to_owned();
    }
    let holds_pkg = |root: &str| crate::tools::fsutil::within(root.as_bytes(), pkg.as_bytes());
    let named = CARGO_PACKAGE_TABLE_RE.captures(&own).and_then(|t| CARGO_PACKAGE_WORKSPACE_RE.captures(&t[1]).map(|w| w[1].to_owned()));
    if let Some(w) = named {
        let root = if is_abs(&w) { lossy(&gopath::clean(w.as_bytes())) } else { join(pkg, &w) };
        return if holds_pkg(&root) && CARGO_WORKSPACE_RE.is_match(&manifest(&root)) { root } else { pkg.to_owned() };
    }
    let mut dir = pkg.to_owned();
    loop {
        let parent = dir_of(&dir);
        if parent == dir {
            return pkg.to_owned();
        }
        match find_up(&parent, "Cargo.toml") {
            Some(d) if CARGO_WORKSPACE_RE.is_match(&manifest(&d)) => return d,
            Some(d) => dir = d,
            None => return pkg.to_owned(),
        }
    }
}

/// Go's `hasPyTests`: a test_*.py in the folder.
fn has_py_tests(dir: &str) -> bool {
    gopath::read_dir(dir.as_bytes()).is_ok_and(|es| es.iter().any(|e| gopath::path_match(b"test_*.py", &e.name) == Ok(true)))
}

/// Go's `shellLint`: a glob inside double quotes, which the shell takes literally.
fn shell_lint(path: &str) -> String {
    let Ok(b) = read_bounded(path.as_bytes()) else { return String::new() };
    let text = lossy(&b);
    for (i, l) in text.split('\n').enumerate() {
        let t = trim_space(l);
        if t.is_empty() || t.starts_with('#') || t.starts_with("echo ") || t.starts_with("printf ") {
            continue;
        }
        if let Some(m) = QUOTED_GLOB_RE.find(l) {
            return format!(
                "line {}: {} has the * inside double quotes, where the shell does not expand it, so it matches only a file literally \
                 named that. Quote the variable and leave the pattern outside, e.g. \"$1\"/*.tmp",
                i + 1,
                m.as_str()
            );
        }
    }
    String::new()
}

/// The PATH of a sandboxed step: of this process's `path`, the folders that are in the sandbox (under SANDBOX_SYSTEM, or
/// under one of the home's folders of SANDBOX_HOME), in their order. A folder that is not there finds nothing and only
/// names a place of the machine; one that is not absolute would be looked up in the project's copy, where the project
/// chooses what `cargo` is.
fn sandbox_path(path: &str, home: &str) -> String {
    let within = |root: &str, p: &str| crate::tools::fsutil::within(root.as_bytes(), p.as_bytes());
    let kept: Vec<String> = path
        .split(':')
        .filter(|d| is_abs(d))
        .map(|d| lossy(&gopath::clean(d.as_bytes())))
        .filter(|d| {
            SANDBOX_SYSTEM.iter().any(|s| within(s, d)) || (!home.is_empty() && SANDBOX_HOME.iter().any(|(h, _)| within(&join(home, h), d)))
        })
        .collect();
    if kept.is_empty() {
        return "/usr/local/bin:/usr/bin".to_owned();
    }
    kept.join(":")
}

/// The sandbox's own files of `/etc`, written into `tmp`: Err is why they could not be.
fn sandbox_etc(tmp: &str) -> Result<(), String> {
    // SAFETY: getuid and getgid read this process's ids and cannot fail
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let dir = join(tmp, SANDBOX_ETC_OWN);
    let files = [
        format!("root:x:0:0:root:/:/bin/sh\nuser:x:{uid}:{gid}:user:{tmp}:/bin/sh\nnobody:x:65534:65534:nobody:/:/bin/false\n"),
        format!("root:x:0:\nuser:x:{gid}:\nnobody:x:65534:\n"),
        format!("127.0.0.1 localhost {SANDBOX_HOSTNAME}\n::1 localhost {SANDBOX_HOSTNAME}\n"),
        "passwd: files\ngroup: files\nhosts: files\n".to_owned(),
    ];
    std::fs::create_dir(&dir).map_err(|e| crate::goerr::path("mkdir", dir.as_bytes(), &e))?;
    for (name, text) in SANDBOX_ETC_FILES.iter().zip(files) {
        let p = join(&dir, name);
        std::fs::write(&p, text).map_err(|e| crate::goerr::path("open", p.as_bytes(), &e))?;
    }
    Ok(())
}

/// Go's `sandboxArgs`: the bubblewrap command line for step, run in copy_dir (the copy of dir in tmp). Not Go's: the
/// sandbox starts empty and is given the system's folders, the named parts of `/etc` and the parts of the home a build
/// needs, where Go's began with the whole machine read-only and laid all of `~/.cargo`, `~/go` and `~/.local/lib` over
/// a hidden home; nothing but the temporary folders, Go's cache and the overlays' memory can be written. The machine in
/// it has a name of its own, a user list of its own (`tmp`'s, where [`sandbox_etc`] wrote one), and of this process's
/// PATH the folders that are there ([`sandbox_path`]). `exists`: whether a path is there to be put in the sandbox.
#[allow(clippy::too_many_arguments)]
pub fn sandbox_args(
    dir: &str,
    copy_dir: &str,
    tmp: &str,
    home: &str,
    gocache: &str,
    path: &str,
    step: &[String],
    exists: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let args: Vec<String> = step.iter().map(|a| a.replacen(dir, copy_dir, 1)).collect();
    let mut bw = vec!["bwrap".to_owned()];
    for d in SANDBOX_SYSTEM.iter().filter(|d| exists(d)) {
        bw.extend(["--ro-bind", d, d].map(str::to_owned));
    }
    for f in SANDBOX_ETC.iter().map(|f| join("/etc", f)).filter(|f| exists(f)) {
        bw.extend(["--ro-bind".to_owned(), f.clone(), f]);
    }
    for (own, f) in SANDBOX_ETC_FILES.iter().map(|f| (join(&join(tmp, SANDBOX_ETC_OWN), f), join("/etc", f))).filter(|(own, _)| exists(own))
    {
        bw.extend(["--ro-bind".to_owned(), own, f]);
    }
    // the home is hidden even where it lies under one of the system's folders
    bw.extend(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", home].map(str::to_owned));
    for (d, writes) in SANDBOX_HOME {
        let p = join(home, d);
        if !exists(&p) {
            continue;
        }
        if *writes {
            bw.extend(["--overlay-src".to_owned(), p.clone(), "--tmp-overlay".to_owned(), p]);
        } else {
            bw.extend(["--ro-bind".to_owned(), p.clone(), p]);
        }
    }
    let path = sandbox_path(path, home);
    let tail = [
        "--bind",
        tmp,
        tmp,
        "--bind",
        gocache,
        gocache,
        "--remount-ro",
        "/",
        "--unshare-all",
        "--hostname",
        SANDBOX_HOSTNAME,
        "--new-session",
        "--die-with-parent",
        "--clearenv",
        "--setenv",
        "PATH",
        &path,
        "--setenv",
        "HOME",
        tmp,
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "GOCACHE",
        &join(gocache, "build"),
        "--setenv",
        "GOMODCACHE",
        &join(gocache, "mod"),
        "--setenv",
        "GOPROXY",
        "off",
        "--setenv",
        "GOFLAGS",
        "-mod=mod",
        "--setenv",
        "GOTOOLCHAIN",
        "local",
        "--setenv",
        "CARGO_NET_OFFLINE",
        "true",
        "--setenv",
        "NO_COLOR",
        "1",
        "--chdir",
        copy_dir,
        "--",
    ];
    bw.extend(tail.iter().map(|s| s.to_string()));
    bw.extend(args);
    bw
}

/// A temporary folder removed when dropped (Go's deferred cleanup of the sandbox copy).
struct TempDir(String);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Go's `os.MkdirTemp("", pattern)`: a new folder (mode 0700) in $TMPDIR or /tmp, named pattern + Go's random number.
fn mkdir_temp(pattern: &str) -> Result<String, String> {
    use ring::rand::SecureRandom;
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::var("TMPDIR").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| "/tmp".into());
    let mut tries = 0;
    loop {
        let mut r = [0u8; 4];
        let _ = ring::rand::SystemRandom::new().fill(&mut r);
        let name = join(&base, &format!("{pattern}{}", u32::from_le_bytes(r)));
        match std::fs::DirBuilder::new().mode(0o700).create(&name) {
            Ok(()) => return Ok(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 10_000 => tries += 1,
            Err(e) => return Err(crate::goerr::path("mkdir", name.as_bytes(), &e)),
        }
    }
}

/// A step ready to run in a sandbox: the folder it runs in (inside the copy), the bubblewrap command line, the copy of
/// the project (for mapping the files the step names back to the project's), and the temporary folder's guard.
struct Sandboxed {
    run_dir: String,
    argv: Vec<String>,
    copy: String,
    /// what of the project is not in the copy because the file tools would not read it (paths from the project)
    kept_out: Vec<String>,
    _guard: TempDir,
}

/// Whether `p`, a file or folder of the project, stays out of the sandbox's copy because the file tools would refuse to
/// read it ([`secret_guard`], [`private_guard`]): a secret-bearing file by its name or by being another name of one
/// beside it, a folder the owner keeps private. What is in the copy can be printed by the project's own code (a test
/// the model wrote) into the check's output, which the model reads. A link is judged by its own name: it is copied as
/// a link, and what it points at is in the copy only if that may be.
fn kept_from_sandbox(p: &[u8], is_dir: bool) -> bool {
    if is_dir {
        return is_private(p);
    }
    use std::os::unix::fs::MetadataExt;
    is_secret_path(p)
        || (std::fs::symlink_metadata(gopath::os_path(p)).is_ok_and(|m| m.is_file() && m.nlink() > 1) && hard_linked_to_secret(p))
}

/// Whether the folder `p` (named `name`) is left out of the copy of a cargo project, at any depth: a repository's
/// history, node_modules, and cargo's build output, which is a folder named `target` beside a `Cargo.toml` (every
/// workspace has its own: a fuzz crate inside another's folder) or one that holds cargo's `CACHEDIR.TAG`. A `target`
/// that is neither is the project's own code (a module `src/target/`) and is copied. A package that keeps source in a
/// `target` folder beside its manifest is checked without it.
fn left_out_of_cargo(p: &[u8], name: &[u8]) -> bool {
    match name {
        b".git" | b"node_modules" => true,
        b"target" => {
            let p = lossy(p);
            std::fs::symlink_metadata(join(&dir_of(&p), "Cargo.toml")).is_ok()
                || std::fs::symlink_metadata(join(&p, "CACHEDIR.TAG")).is_ok()
        }
        _ => false,
    }
}

/// What a cargo project's copy is made of when folders are left out of it: `names`, the entries to copy whole (paths
/// from the project's folder), and `folders`, those to make because only a part of what they hold is copied. Everything
/// under `dir` (a path from `root`, "" for `root` itself) but the folders in `left_out` (paths from `root`).
fn copy_parts(
    root: &str,
    dir: &str,
    left_out: &std::collections::BTreeSet<String>,
    names: &mut Vec<String>,
    folders: &mut Vec<String>,
) -> Result<(), String> {
    let entries = gopath::read_dir(join(root, dir).as_bytes())?;
    for e in &entries {
        // a name that is not UTF-8 cannot be an argument here
        let name = std::str::from_utf8(&e.name).map_err(|_| format!("a file name that is not UTF-8 in {}", join(root, dir)))?;
        let p = if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") };
        if left_out.contains(&p) {
            continue;
        }
        let below = format!("{p}/");
        if e.kind == gopath::Kind::Dir && left_out.range(below.clone()..).next().is_some_and(|l| l.starts_with(&below)) {
            folders.push(p.clone());
            copy_parts(root, &p, left_out, names, folders)?;
        } else {
            names.push(p);
        }
    }
    Ok(())
}

/// What a failed check in the sandbox says of the files that were not in the copy: the failure may be theirs.
fn kept_out_note(kept_out: &[String]) -> String {
    if kept_out.is_empty() {
        return String::new();
    }
    let mut names = kept_out.iter().take(8).map(String::as_str).collect::<Vec<_>>().join(", ");
    if kept_out.len() > 8 {
        names.push_str(&format!(" and {} more", kept_out.len() - 8));
    }
    format!(
        "\nThe sandbox's copy of the project is without the files the file tools refuse to read ({}). If the check fails only because \
         one of them is missing there, say that instead of changing the code.",
        clip_text(&names, 400)
    )
}

/// One run of `cp`: its arguments, and the folder it runs in when that matters.
struct CopyRun<'a> {
    args: Vec<String>,
    cwd: Option<&'a str>,
}

/// The `cp` that copies `root` to `copy`. With nothing to leave out this is Go's `cp -a root copy`: of a project that is
/// not cargo's only what the file tools would not read is left out ([`kept_from_sandbox`]). Otherwise
/// `copy` is made here, with the folders that are copied in part, and `cp --parents` run in `root` copies every other
/// entry to the same place in it: the build output of a cargo workspace can be gigabytes, and the temporary folder is
/// often memory. `cp -a` copies a link as a link, at any depth and when it is named itself, so nothing outside the
/// project is copied through one. None: there is nothing to copy.
fn copy_args<'a>(root: &'a str, copy: &str, left_out: &std::collections::BTreeSet<String>) -> Result<Option<CopyRun<'a>>, String> {
    if left_out.is_empty() {
        return Ok(Some(CopyRun { args: vec!["-a".to_owned(), root.to_owned(), copy.to_owned()], cwd: None }));
    }
    let (mut names, mut folders) = (Vec::new(), Vec::new());
    copy_parts(root, "", left_out, &mut names, &mut folders)?;
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(copy).map_err(|e| crate::goerr::path("mkdir", copy.as_bytes(), &e))?;
    for f in &folders {
        let p = join(copy, f);
        std::fs::create_dir(&p).map_err(|e| crate::goerr::path("mkdir", p.as_bytes(), &e))?;
    }
    if names.is_empty() {
        return Ok(None);
    }
    let mut args = vec!["-a".to_owned(), "--parents".to_owned(), "--".to_owned()];
    args.extend(names);
    args.push(copy.to_owned());
    Ok(Some(CopyRun { args, cwd: Some(root) }))
}

/// Go's `sandboxStep`: the project (`root`) copied to a temporary folder, and the step to run inside bubblewrap in the
/// copy of `dir` (root itself, or the package's folder inside a cargo workspace); Err is why there is no sandbox for
/// it.
fn sandbox_step(root: &str, dir: &str, step: &[String], deadline: Instant, tc: &Context) -> Result<Sandboxed, String> {
    let cargo = step.first().is_some_and(|s| s == "cargo");
    let mut size: u64 = 0;
    // the folders a cargo project's copy leaves out, as paths from `root`: what is counted is then what is copied
    let mut left_out = std::collections::BTreeSet::new();
    let mut kept_out = Vec::new();
    let _ = gopath::walk_dir(root.as_bytes(), &mut |p, d, err| {
        let Some(d) = d else { return gopath::Walk::Continue };
        if err.is_some() {
            return gopath::Walk::Continue;
        }
        if p != root.as_bytes() && kept_from_sandbox(p, d.kind == gopath::Kind::Dir) {
            let rel = lossy(&gopath::rel(root.as_bytes(), p).unwrap_or_default());
            kept_out.push(rel.clone());
            left_out.insert(rel);
            return if d.kind == gopath::Kind::Dir { gopath::Walk::SkipDir } else { gopath::Walk::Continue };
        }
        if d.kind == gopath::Kind::Dir {
            if !cargo && SANDBOX_LEFT_OUT.contains(&&d.name[..]) {
                return gopath::Walk::SkipDir;
            }
            if cargo && p != root.as_bytes() && left_out_of_cargo(p, &d.name) {
                left_out.insert(lossy(&gopath::rel(root.as_bytes(), p).unwrap_or_default()));
                return gopath::Walk::SkipDir;
            }
        }
        if d.kind != gopath::Kind::Dir {
            if let Ok(m) = std::fs::symlink_metadata(gopath::os_path(p)) {
                size += m.len();
            }
        }
        if size > SANDBOX_MAX_BYTES {
            return gopath::Walk::SkipAll;
        }
        gopath::Walk::Continue
    });
    if size > SANDBOX_MAX_BYTES {
        return Err("the project is too large to copy into a sandbox".into());
    }
    let tmp = mkdir_temp("sarina-sandbox-").map_err(|e| format!("no sandbox folder: {e}"))?;
    let guard = TempDir(tmp.clone());
    let copy = join(&tmp, "project");
    let mut out = HeadTail::new(MAX_CHECK_OUTPUT);
    let ok = match (copy_args(root, &copy, &left_out).map_err(|e| format!("copying the project failed: {e}"))?, look_path_go("cp")) {
        (None, _) => true,
        (Some(_), Err(_)) => false,
        (Some(run), Ok(cp)) => {
            let env = parent_env();
            let prog = Prog { path: &cp, args: &run.args, env: &env, cwd: run.cwd, capture: Capture::Both };
            matches!(run_program(&prog, &mut |b| out.write(b), deadline, &tc.ctx), Ok(Some(st)) if st.success())
        }
    };
    if !ok {
        return Err(format!("copying the project failed: {}", trim_space(&to_valid_utf8(&out.bytes()))));
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let gocache = join(&home, ".cache/sarina/sandbox-go");
    for sub in ["build", "mod"] {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(join(&gocache, sub));
    }
    // The sandbox's HOME is `tmp`, and cargo, rustup and Python look for their folders under HOME: a link there to each
    // folder of the real home that is in the sandbox makes the two agree. (Without it cargo sees an empty registry, and
    // a correct change fails its check.) `tmp/.cargo` is a folder of the sandbox's own that holds only the links.
    if !home.is_empty() {
        for (d, _) in SANDBOX_HOME {
            let (real, link) = (join(&home, d), join(&tmp, d));
            if dir_exists(&real) && std::fs::create_dir_all(dir_of(&link)).is_ok() {
                let _ = std::os::unix::fs::symlink(&real, &link);
            }
        }
    }
    sandbox_etc(&tmp).map_err(|e| format!("no sandbox folder: {e}"))?;
    let rel = lossy(&gopath::rel(root.as_bytes(), dir.as_bytes()).unwrap_or_default());
    let run_dir = if rel.is_empty() || rel == "." { copy.clone() } else { join(&copy, &rel) };
    // a folder of the system or the home, or a file or folder of /etc (the machine's, or the sandbox's own)
    let exists = |p: &str| match std::fs::metadata(p) {
        Ok(m) => m.is_dir() || p.starts_with("/etc/") || p.starts_with(&tmp),
        Err(_) => false,
    };
    let argv = sandbox_args(dir, &run_dir, &tmp, &home, &gocache, &getenv("PATH"), step, &exists);
    Ok(Sandboxed { run_dir, argv, copy, kept_out, _guard: guard })
}

/// Why a sandboxed step that ended with an error (`err`, Go's text for it) did not run at all, or None when it did run:
/// bubblewrap could not be started, or it ended with its own status 1 and its own line first in the output (`bwrap: `
/// and what it could not do: no user namespaces here, an option this bubblewrap does not know, a program that is not
/// in the sandbox). The step's program printed nothing before that line, because it never started. A project whose own
/// program prints that line first and ends with 1 is told its check was skipped, never that it passed.
fn sandbox_not_made(text: &str, err: &str) -> Option<String> {
    if !err.starts_with("exit status ") && !err.starts_with("signal: ") {
        return Some(format!("bubblewrap could not be started: {err}"));
    }
    let first = text.split('\n').next().unwrap_or("");
    (err == "exit status 1" && first.starts_with("bwrap: "))
        .then(|| format!("bubblewrap could not make the sandbox: {}", clip_text(trim_space(first), 200)))
}

/// One run of a check's program: its output (both ends kept) and Go's error text, if it failed.
fn run_check(argv: &[String], dir: &str, env: &[Vec<u8>], deadline: Instant, tc: &Context) -> (String, Option<String>) {
    let mut out = HeadTail::new(MAX_CHECK_OUTPUT);
    let err = match look_path_go(&argv[0]) {
        Err(e) => Some(e),
        Ok(path) => {
            let prog = Prog { path: &path, args: &argv[1..], env, cwd: Some(dir), capture: Capture::Both };
            match run_program(&prog, &mut |b| out.write(b), deadline, &tc.ctx) {
                Err(e) => Some(e),
                Ok(Some(st)) => exit_error(st),
                Ok(None) => Some("signal: killed".into()),
            }
        }
    };
    (trim_space(&to_valid_utf8(&out.bytes())).to_owned(), err)
}

/// How long a check may run: until when, and how long that was from its start (the 90 s of VERIFY_TIMEOUT, or less when
/// the call's own context ends sooner).
#[derive(Clone, Copy)]
struct Limit {
    until: Instant,
    allowed: Duration,
}

impl Limit {
    fn new(tc: &Context) -> Limit {
        let start = Instant::now();
        let mut until = start + VERIFY_TIMEOUT;
        if let Some(d) = tc.ctx.deadline() {
            until = until.min(d);
        }
        Limit { until, allowed: until.saturating_duration_since(start) }
    }

    /// Whether a step that just failed was ended from here (the time ran out or the call was cancelled) instead of
    /// failing by itself.
    fn ended(&self, tc: &Context) -> bool {
        Instant::now() >= self.until || tc.ctx.err().is_some()
    }

    /// The answer for a step that was ended before it finished. It neither passed nor failed, so this is no CHECK
    /// FAILED and asks for no fix (the code may be right and the build merely slow); it does say that nothing was
    /// verified, and keeps what the step had printed.
    fn unfinished(&self, tc: &Context, step: &[String], text: &str, mut md: BTreeMap<String, Any>) -> (String, BTreeMap<String, Any>) {
        md.insert("verify".into(), s("timeout"));
        if !text.is_empty() {
            md.insert("verify_output".into(), s(&clip_text(text, 12000)));
        }
        let why = if tc.ctx.err() == Some(crate::goctx::CANCELED) {
            "it was stopped".to_owned()
        } else {
            // whole seconds read better than Go's fractions; under a second, milliseconds
            let t = self.allowed;
            let t = if t.as_secs() > 0 { Duration::from_secs(t.as_secs()) } else { Duration::from_millis(t.as_millis() as u64) };
            format!("it ran out of time after {}", go_duration(t))
        };
        let mut note = format!(
            "\nCheck did not finish ({}): {why}, so it neither passed nor failed and the change was not verified. Do not say the code \
             builds or that its tests pass. If what you changed could loop or wait for ever, look at that; otherwise do not change the \
             code again because of this.",
            step.join(" ")
        );
        if !text.is_empty() {
            note.push_str(&format!("\nWhat it had printed:\n{}", clip_text(&clip_lines(text, 40), 3000)));
        }
        (note, md)
    }
}

fn with_vars(mut env: Vec<Vec<u8>>, vars: &[&str]) -> Vec<Vec<u8>> {
    env.extend(vars.iter().map(|v| v.as_bytes().to_vec()));
    env
}

/// Go's `verifyRun`: the checks for path in the given mode; no_tests is why tests did not run when tests is false.
pub fn verify_run(path: &str, tc: &Context, tests: bool, trusted: bool, sandbox: bool, no_tests: &str) -> (String, BTreeMap<String, Any>) {
    let mut md = BTreeMap::from([("verify".to_owned(), s("skipped"))]);
    let ext = gotext::to_lower(ext_of(path));
    let mut dir = dir_of(path);
    let mut steps: Vec<Vec<String>> = Vec::new();
    let mut label = String::new();
    let mut fail_key = String::new();
    let mut test_from = 1;
    let mut vet_fallback: Option<Vec<String>> = None;
    // what a sandbox copies when that is more than `dir`: a cargo package's workspace
    let mut project = None;
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    match ext.as_str() {
        ".go" => match find_up(&dir, "go.mod") {
            Some(root) => {
                let rel = lossy(&gopath::rel(root.as_bytes(), dir.as_bytes()).unwrap_or_default());
                let pkg = if rel == "." { "./...".to_owned() } else { format!("./{rel}") };
                if tests {
                    fail_key = format!("{root}|{pkg}");
                    let prev = tc.state.failed_test(&fail_key);
                    if !prev.is_empty() {
                        steps.push(v(&["go", "test", "-count=1", "-timeout", "60s", "-run", &format!("^{}$", quote_meta(&prev)), &pkg]));
                    }
                    steps.push(v(&["go", "test", "-count=1", "-timeout", "60s", &pkg]));
                    label = format!("go test {pkg} (it vets the package too)");
                    test_from = 0;
                    vet_fallback = Some(v(&["go", "vet", &pkg]));
                } else {
                    steps.push(v(&["go", "vet", &pkg]));
                    label = format!("go vet {pkg}");
                }
                dir = root;
            }
            None => {
                steps.push(v(&["gofmt", "-l", "-e", path]));
                label = "gofmt -e (no go.mod found, so no build)".into();
            }
        },
        ".py" => {
            steps.push(v(&["python3", "-I", "-m", "py_compile", path]));
            label = "python3 -m py_compile".into();
            if tests && (base_of(path).starts_with("test_") || path.ends_with("_test.py")) {
                steps.push(v(&["python3", "-m", "unittest", "-q", path]));
                label.push_str(" and unittest");
            } else if tests && has_py_tests(&dir) {
                steps.push(v(&["python3", "-m", "unittest", "-q"]));
                label.push_str(" and the folder's unittest tests");
            }
        }
        ".sh" | ".bash" => {
            let l = shell_lint(path);
            if !l.is_empty() {
                md.insert("verify".into(), s("failed"));
                md.insert("verify_output".into(), s(&l));
                return (format!("\nCHECK FAILED (lint): {l}\nFix this before you answer; do not say the script works."), md);
            }
            steps.push(v(&["bash", "-n", path]));
            label = "bash -n".into();
            if look_path_go("shellcheck").is_ok() {
                steps.push(v(&["shellcheck", "-S", "warning", path]));
                label.push_str(" and shellcheck");
            }
        }
        ".js" | ".mjs" => {
            steps.push(v(&["node", "--check", path]));
            label = "node --check".into();
        }
        ".rs" => {
            if let Some(root) = find_up(&dir, "Cargo.toml") {
                if read_bounded(join(&root, "Cargo.toml").as_bytes()).is_ok_and(|d| CARGO_MANIFEST_RE.is_match(&lossy(&d))) {
                    steps.push(v(&["cargo", "check", "--offline", "--quiet"]));
                    label = "cargo check --offline".into();
                    if tests {
                        steps.push(v(&["cargo", "test", "--offline", "--quiet"]));
                        label.push_str(" and cargo test");
                    }
                    project = Some(cargo_workspace_root(&root));
                    dir = root;
                }
            }
        }
        _ => return (String::new(), md),
    }
    if steps.is_empty() {
        return (String::new(), md);
    }
    // the project: what is copied into a sandbox, and what a relative path in a check's output is relative to (rustc
    // names a workspace member's files from the workspace's folder)
    let project = project.unwrap_or_else(|| dir.clone());
    let limit = Limit::new(tc);
    let deadline = limit.until;
    let mut out = String::new();
    for (i, step) in steps.iter().enumerate() {
        if look_path_go(&step[0]).is_err() {
            return (format!("\nCheck skipped: {} is not installed, so the change was not verified.", step[0]), md);
        }
        let (mut run_dir, mut argv) = (dir.clone(), step.clone());
        let builds = step[0] == "cargo";
        if !trusted && !sandbox && builds {
            md.insert("verify".into(), s("skipped"));
            return (
                format!(
                    "\nCheck skipped: {} would run the project's own build code, and there is no sandbox here (bubblewrap): the change was \
                     not verified.",
                    step[..2].join(" ")
                ),
                md,
            );
        }
        let mut sandboxed = None;
        // why the step has no sandbox to run in, when it needs one
        let mut no_sandbox = None;
        if sandbox && (i >= test_from || builds) && step[0] != "shellcheck" {
            match sandbox_step(&project, &dir, step, deadline, tc) {
                Err(why) => no_sandbox = Some(why),
                Ok(sb) => {
                    run_dir = sb.run_dir.clone();
                    argv = sb.argv.clone();
                    sandboxed = Some(sb);
                }
            }
        }
        let mut ran = (String::new(), None);
        if no_sandbox.is_none() {
            let env =
                with_vars(child_env(tc), &["GOPROXY=off", "GOFLAGS=-mod=mod", "GOTOOLCHAIN=local", "CARGO_NET_OFFLINE=true", "NO_COLOR=1"]);
            ran = run_check(&argv, &run_dir, &env, deadline, tc);
            // a step that was ended from here is one that did not finish, whatever it had printed
            if let (Some(_), Some(e), false) = (&sandboxed, &ran.1, limit.ended(tc)) {
                no_sandbox = sandbox_not_made(&ran.0, e);
            }
        }
        if let Some(why) = no_sandbox {
            if let (Some(vf), 0) = (&vet_fallback, i) {
                return vet_only(tc, &dir, path, vf, &why, md, limit);
            }
            // no step ran (a first step in the sandbox is cargo's build): nothing was built, so nothing passed. When
            // the time ran out while the project was being copied, that is what is said.
            if i == 0 {
                if limit.ended(tc) {
                    return limit.unfinished(tc, step, "", md);
                }
                return (
                    format!(
                        "\nCheck skipped: the project could not be put in a sandbox ({why}), so nothing was built: the change was not \
                         verified."
                    ),
                    md,
                );
            }
            md.insert("verify".into(), s("ok"));
            return (format!("\nCheck passed: the build. Tests were not run ({why}): do not say the tests pass."), md);
        }
        let (mut text, mut err) = ran;
        if step[0] == "gofmt" && err.is_none() && !text.is_empty() {
            err = Some("syntax errors".into()); // gofmt -l -e prints the problems and exits 0 for some of them
        }
        if let Some(e) = err {
            if limit.ended(tc) {
                return limit.unfinished(tc, step, &text, md);
            }
            if let Some(why) = (builds && !CARGO_RAN_RE.is_match(&text)).then(|| CARGO_SETUP_RE.find(&text)).flatten() {
                // not the change's doing, and nothing of it was built: no failure to fix
                let why = clip_text(trim_space(why.as_str()), 200);
                if i == 0 {
                    return (
                        format!("\nCheck skipped: cargo could not set the project up for an offline build ({why}): the change was not verified."),
                        md,
                    );
                }
                md.insert("verify".into(), s("ok"));
                return (
                    format!(
                        "\nCheck passed: {}. Tests were not run (cargo could not set them up for an offline build: {why}): do not say the \
                         tests pass.",
                        steps[..i].iter().map(|s| s[..2].join(" ")).collect::<Vec<_>>().join(", ")
                    ),
                    md,
                );
            }
            if text.is_empty() {
                text = e;
            }
            md.insert("verify".into(), s("failed"));
            md.insert("verify_output".into(), s(&clip_text(&text, 12000)));
            let what = if i >= test_from && !GO_BUILD_BAD_RE.is_match(&text) { "tests" } else { "build" };
            md.insert("verify_kind".into(), s(what));
            let shown = Shown { root: &tc.root, copy: sandboxed.as_ref().map(|sb| (sb.copy.as_str(), project.as_str())) };
            let (mut head, mut tail) = (String::new(), around(&text, &project, path, &shown));
            if what == "tests" {
                let (summary, lines) = localise(&text, &dir_of(path), &shown);
                if !summary.is_empty() {
                    head = format!("{summary}\n");
                }
                if !lines.is_empty() {
                    tail = format!(
                        "\nThe code it points at, as it is now (read it before you edit; an edit's old_text must match these lines):\n{lines}"
                    );
                }
                if let (Some(c), false) = (GO_FAIL_RE.captures(&text), fail_key.is_empty()) {
                    let name = c[1].split('/').next().unwrap_or("").to_owned();
                    tc.state.set_failed_test(&fail_key, &name);
                }
            }
            let mut advice = "Fix this before you answer; do not say the code works.";
            if what == "tests" && tc.state.own_test_on_others_code(path.as_bytes(), &|b| TEST_FILE_RE.is_match(&lossy(b))) {
                advice =
                    "Your test fails on the code it tests: report it (what fails, and whether the test or the code looks wrong); change \
                          that code only if you were asked to fix it.";
                md.insert("verify_own_test".into(), Any::Bool(true));
            }
            let kept_out = sandboxed.as_ref().map(|sb| kept_out_note(&sb.kept_out)).unwrap_or_default();
            return (
                format!(
                    "\nCHECK FAILED ({what}, {}):\n{head}{}{tail}{kept_out}\n{advice}",
                    step.join(" "),
                    clip_text(&clip_lines(&text, 40), 3000)
                ),
                md,
            );
        }
        if i >= test_from {
            md.insert("verify_tests".into(), Any::Bool(true));
        }
        if !text.is_empty() {
            out.push_str(&clip_text(&text, 1200));
        }
    }
    if !fail_key.is_empty() {
        tc.state.set_failed_test(&fail_key, "");
    }
    md.insert("verify".into(), s("ok"));
    let mut note = format!("\nCheck passed: {label}.");
    if sandbox && md.get("verify_tests") == Some(&Any::Bool(true)) {
        note.push_str(" (The tests ran in a sandbox: a copy of the project, no network.)");
    }
    if !tests && matches!(ext.as_str(), ".go" | ".rs" | ".py") {
        note.push_str(&format!(" Tests were not run ({no_tests}): do not say the tests pass."));
    }
    let o = trim_space(&out);
    if !o.is_empty() {
        note.push('\n');
        note.push_str(o);
    }
    (note, md)
}

/// Go's `vetOnly`: the build check of a Go change whose tests could not be put in the sandbox.
fn vet_only(
    tc: &Context,
    dir: &str,
    path: &str,
    step: &[String],
    why: &str,
    mut md: BTreeMap<String, Any>,
    limit: Limit,
) -> (String, BTreeMap<String, Any>) {
    let env = with_vars(child_env(tc), &["GOPROXY=off", "GOFLAGS=-mod=mod", "GOTOOLCHAIN=local", "NO_COLOR=1"]);
    let (mut text, err) = run_check(step, dir, &env, limit.until, tc);
    if let Some(e) = err {
        if limit.ended(tc) {
            return limit.unfinished(tc, step, &text, md);
        }
        if text.is_empty() {
            text = e;
        }
        md.insert("verify".into(), s("failed"));
        md.insert("verify_output".into(), s(&clip_text(&text, 12000)));
        md.insert("verify_kind".into(), s("build"));
        return (
            format!(
                "\nCHECK FAILED (build, {}):\n{}{}\nFix this before you answer; do not say the code works.",
                step.join(" "),
                clip_text(&clip_lines(&text, 40), 3000),
                around(&text, dir, path, &Shown { root: &tc.root, copy: None })
            ),
            md,
        );
    }
    md.insert("verify".into(), s("ok"));
    (format!("\nCheck passed: the build ({}). Tests were not run ({why}): do not say the tests pass.", step.join(" ")), md)
}

/// Where the lines a failed check points at may be read from. The check's output names the files, and that output is
/// written by the project's code and by the file just changed, so a named path gets what a path from the model gets in
/// read_file and no more: it must resolve inside the workspace (links followed), must not be a secret-bearing or
/// private path, and must be a regular file (opening a FIFO would wait for a writer). Anything else shows no lines.
struct Shown<'a> {
    /// the workspace
    root: &'a str,
    /// the sandbox copy the failed step ran in and the folder it is a copy of: the step names files under the copy
    copy: Option<(&'a str, &'a str)>,
}

impl Shown<'_> {
    /// A path the check printed, as the project's: one under the sandbox copy is the same file of the project.
    fn project(&self, p: &str) -> String {
        if let Some((copy, src)) = self.copy {
            if let Some(rest) = p.strip_prefix(copy).filter(|r| r.is_empty() || r.starts_with('/')) {
                return format!("{src}{rest}");
            }
        }
        p.to_owned()
    }

    /// p as the file tools would read it, or None where they would refuse.
    fn allowed(&self, p: &str) -> Option<Vec<u8>> {
        let resolved = resolve_in_root(self.root, p).ok()?;
        secret_guard(p, &resolved, "read").and_then(|_| private_guard(p, &resolved, "read")).ok()?;
        std::fs::metadata(gopath::os_path(&resolved)).is_ok_and(|m| m.is_file()).then_some(resolved)
    }

    /// Lines start to end of p, numbered, or "" (refused, missing, too long).
    fn lines(&self, p: &str, start: i64, end: i64) -> String {
        self.allowed(p).and_then(|r| read_lines(&r, start, end).ok()).unwrap_or_default()
    }

    /// The whole of p (bounded), or None.
    fn whole(&self, p: &str) -> Option<Vec<u8>> {
        self.allowed(p).and_then(|r| read_bounded(&r).ok())
    }
}

/// Go's `around`: the lines of the file the first error points at, as they are now.
fn around(out: &str, dir: &str, edited: &str, shown: &Shown) -> String {
    let Some(m) = ERR_AT_RE.captures(out) else { return String::new() };
    let (name, num) = match m.get(1) {
        Some(n) if !n.as_str().is_empty() => (n.as_str().to_owned(), m.get(2).map_or("", |x| x.as_str()).to_owned()),
        _ => (m.get(3).map_or("", |x| x.as_str()).to_owned(), m.get(4).map_or("", |x| x.as_str()).to_owned()),
    };
    let line = atoi(&num);
    let mut p = shown.project(&name);
    if !is_abs(&p) {
        p = join(dir, &p);
        if std::fs::metadata(&p).is_err() {
            p = join(&dir_of(edited), &name);
        }
    }
    let text = shown.lines(&p, (line - 5).max(1), line.wrapping_add(3));
    if text.is_empty() || line <= 0 {
        return String::new();
    }
    let mut hint = String::new();
    for l in text.split('\n') {
        if l.starts_with(&format!("{line}: ")) && INNER_QUOTE_RE.is_match(l) {
            hint = format!(
                "\nLine {line} has a double quote inside a \"...\" string, which ends the string there. Write the inner quote as \\\" (in \
                 your edit's JSON that is \\\\\\\"), or use a `backquoted` string, or print the value with %q."
            );
        }
    }
    format!(
        "\n{} as it is now, around line {line} (read it before you edit again; an edit's old_text must match these lines):\n{text}{hint}",
        base_of(&p)
    )
}

// ---- localise.go --------------------------------------------------------------------------------------------------------------

/// Go's `localise`: the computed line that says which test failed and where, and the lines of the function under test.
fn localise(out: &str, pkg_dir: &str, shown: &Shown) -> (String, String) {
    if out.contains("Traceback (most recent call last)") || PY_TEST_RE.is_match(out) {
        return localise_python(out, pkg_dir, shown);
    }
    localise_go(out, pkg_dir, shown)
}

fn or_word(s: &str, alt: &str) -> String {
    if s.is_empty() {
        alt.to_owned()
    } else {
        s.to_owned()
    }
}

fn last_dot(s: &str) -> &str {
    match s.rfind('.') {
        Some(i) => &s[i + 1..],
        None => s,
    }
}

fn localise_go(out: &str, pkg_dir: &str, shown: &Shown) -> (String, String) {
    let mut test = GO_FAIL_RE.captures(out).map(|c| c[1].to_owned()).unwrap_or_default();
    if let Some(pm) = GO_PANIC_RE.captures(out) {
        let what = pm.get(1).map_or("", |x| x.as_str());
        for f in GO_FRAME_RE.captures_iter(out) {
            let (func, file, num) = (&f[1], &f[2], &f[3]);
            if file.contains("/src/runtime/") || file.contains("/src/testing/") || file.ends_with("_test.go") {
                if test.is_empty() && file.ends_with("_test.go") {
                    test = last_dot(func).to_owned();
                }
                continue;
            }
            let p = project_file(file, pkg_dir, shown);
            let line = atoi(num);
            let s = format!("{} panicked: {what}, in {} at {}:{line}.", or_word(&test, "A test"), last_dot(func), base_of(file));
            return (s, shown.lines(&p, (line - 3).max(1), line.wrapping_add(3)));
        }
        return (format!("{} panicked: {what}.", or_word(&test, "A test")), String::new());
    }
    let all: Vec<regex::Captures> = GO_ASSERT_RE.captures_iter(out).collect();
    let mut m = None;
    for c in &all {
        let n = atoi(&c[2]);
        if GO_FAIL_CALL_RE.is_match(&shown.lines(&join(pkg_dir, &c[1]), n, n)) {
            m = Some(c);
            break;
        }
    }
    if m.is_none() {
        m = all.last();
    }
    let Some(m) = m else {
        if !test.is_empty() {
            return (format!("{test} failed."), String::new());
        }
        return (String::new(), String::new());
    };
    let (file, line, msg) = (m[1].to_owned(), atoi(&m[2]), trim_space(&m[3]).to_owned());
    let s = format!("{} in {file}:{line} failed: {}", or_word(&test, "A test"), clip_text(&msg, 200));
    let mut names = calls_before(&join(pkg_dir, &file), line, "func ", shown);
    names.extend(call_names(&msg));
    if let Some((name, at, text)) = find_def(pkg_dir, &names, ".go", shown) {
        return (format!("{s}; {name} is at {at}."), text);
    }
    (s, String::new())
}

fn localise_python(out: &str, pkg_dir: &str, shown: &Shown) -> (String, String) {
    let mut block = out;
    const TB: &str = "Traceback (most recent call last)";
    if let Some(i) = out.find(TB) {
        block = &out[i..];
        if let Some(j) = block[1..].find(TB) {
            block = &block[..j + 1];
        }
    }
    let test = PY_TEST_RE.captures(out).map(|m| format!("{} ({})", &m[1], &m[2])).unwrap_or_default();
    let err_line = PY_ERROR_RE.find_iter(block).last().map(|m| trim_space(m.as_str()).to_owned()).unwrap_or_default();
    let (mut file, mut func, mut src, mut line) = (String::new(), String::new(), String::new(), 0i64);
    for f in PY_FRAME_RE.captures_iter(block) {
        let p = &f[1];
        if p.contains("/lib/python") || p.starts_with('<') || p.contains("site-packages") {
            continue;
        }
        file = p.to_owned();
        func = f.get(3).map_or("", |x| x.as_str()).to_owned();
        src = trim_space(f.get(4).map_or("", |x| x.as_str())).to_owned();
        line = atoi(&f[2]);
    }
    if file.is_empty() {
        if !test.is_empty() || !err_line.is_empty() {
            return (trim_space(&format!("{} failed: {err_line}", or_word(&test, "A test"))).to_owned(), String::new());
        }
        return (String::new(), String::new());
    }
    let base = base_of(&file);
    let mut s = format!("{} failed at {base}:{line}", or_word(&test, "A test"));
    if !func.is_empty() && func != "<module>" {
        s.push_str(&format!(" (in {func})"));
    }
    if !err_line.is_empty() {
        s.push_str(&format!(": {}", clip_text(&err_line, 200)));
    }
    if !is_py_test_file(&base) {
        let text = shown.lines(&project_file(&file, pkg_dir, shown), (line - 3).max(1), line.wrapping_add(3));
        return (format!("{s}."), text);
    }
    let mut names = call_names(&src);
    names.extend(calls_before(&project_file(&file, pkg_dir, shown), line, "def ", shown));
    if let Some((name, at, text)) = find_def(pkg_dir, &names, ".py", shown) {
        return (format!("{s}; {name} is at {at}."), text);
    }
    (format!("{s}."), String::new())
}

/// Go's `callNames`: the names called in a line of code, nearest first.
fn call_names(src: &str) -> Vec<String> {
    CALL_NAME_RE.captures_iter(src).map(|m| m[1].to_owned()).collect()
}

/// Go's `callsBefore`: the names called on the failing line and the lines above it, up to the start of the test.
fn calls_before(path: &str, line: i64, stop: &str, shown: &Shown) -> Vec<String> {
    let text = shown.lines(path, (line - 15).max(1), line);
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for l in text.split('\n').rev() {
        let code = match l.find(": ") {
            Some(k) => &l[k + 2..],
            None => l,
        };
        out.extend(call_names(code));
        if trim_space(code).starts_with(stop) {
            break;
        }
    }
    out
}

/// Go's `findDef`: the first of names the project's non-test files with the extension define, "file:line", and the
/// definition's first lines.
fn find_def(dir: &str, names: &[String], ext: &str, shown: &Shown) -> Option<(String, String, String)> {
    let entries = gopath::read_dir(dir.as_bytes()).ok()?;
    let mut seen = std::collections::HashSet::new();
    for name in names {
        if !seen.insert(name.clone()) || name == "func" || name == "def" {
            continue;
        }
        let pat = if ext == ".go" {
            format!(r"^func (?:\([^)]*\) )?{}\s*[\[(]", quote_meta(name))
        } else {
            format!(r"^\s*def {}\s*\(", quote_meta(name))
        };
        let Ok(re) = goregexp::compile(&pat) else { continue };
        for e in &entries {
            let fname = lossy(&e.name);
            if e.kind == gopath::Kind::Dir || ext_of(&fname) != ext || fname.ends_with("_test.go") || is_py_test_file(&fname) {
                continue;
            }
            let p = join(dir, &fname);
            // a planted file of gigabytes is skipped, not read; so is a link out of the workspace and a FIFO
            let Some(data) = shown.whole(&p) else { continue };
            for (i, l) in lossy(&data).split('\n').enumerate() {
                if re.is_match(l) {
                    let text = shown.lines(&p, i as i64 + 1, i as i64 + 12);
                    return Some((name.clone(), format!("{fname}:{}", i + 1), def_body(&text)));
                }
            }
        }
    }
    None
}

/// Go's `defBody`: numbered lines up to the definition's end.
fn def_body(text: &str) -> String {
    let ls: Vec<&str> = text.split('\n').collect();
    for i in 1..ls.len() {
        let code = match ls[i].find(": ") {
            Some(k) => &ls[i][k + 2..],
            None => ls[i],
        };
        if code == "}" {
            return ls[..=i].join("\n");
        }
        if code.starts_with("def ") || code.starts_with("func ") || code.starts_with("class ") {
            return ls[..i].join("\n");
        }
    }
    text.to_owned()
}

/// Go's `projectFile`: a path the check printed, mapped to the project: a relative one against the package's folder,
/// one under the sandbox copy to the file it is a copy of, another absolute one as it is when it exists and else by its
/// name in the package's folder.
fn project_file(p: &str, pkg_dir: &str, shown: &Shown) -> String {
    if !is_abs(p) {
        return join(pkg_dir, p);
    }
    let p = shown.project(p);
    if std::fs::metadata(&p).is_ok() {
        return p;
    }
    join(pkg_dir, &base_of(&p))
}

fn is_py_test_file(name: &str) -> bool {
    name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"))
}

// ---- check_code --------------------------------------------------------------------------------------------------------------

/// Go's `codeFileIn`: the file a folder is checked through.
fn code_file_in(dir: &str) -> String {
    let Ok(entries) = gopath::read_dir(dir.as_bytes()) else { return String::new() };
    for ext in CODE_EXTS {
        let mut test = String::new();
        for e in &entries {
            let n = lossy(&e.name);
            if e.kind != gopath::Kind::Regular || gotext::to_lower(ext_of(&n)) != *ext {
                continue;
            }
            if n.starts_with("test_") || n.ends_with("_test.go") || n.ends_with("_test.py") {
                if test.is_empty() {
                    test = n;
                }
                continue;
            }
            return join(dir, &n);
        }
        if !test.is_empty() {
            return join(dir, &test);
        }
        if *ext == ".go" && has_go_below(dir) && std::fs::metadata(join(dir, "go.mod")).is_ok() {
            return join(dir, "doc.go");
        }
    }
    String::new()
}

/// Go's `hasGoBelow`.
fn has_go_below(dir: &str) -> bool {
    let mut found = false;
    let _ = gopath::walk_dir(dir.as_bytes(), &mut |p, d, err| {
        let Some(d) = d else { return gopath::Walk::Continue };
        if err.is_some() {
            return gopath::Walk::Continue;
        }
        let is_dir = d.kind == gopath::Kind::Dir;
        if is_dir && p != dir.as_bytes() && (d.name.starts_with(b".") || d.name == b"node_modules" || d.name == b"vendor") {
            return gopath::Walk::SkipDir;
        }
        if !is_dir && d.name.ends_with(b".go") {
            found = true;
            return gopath::Walk::SkipAll;
        }
        gopath::Walk::Continue
    });
    found
}

/// Go's `check_code` handler.
pub fn check_code(args: &BTreeMap<String, Any>, tc: &Context) -> Output {
    let given = arg_str(args, "path");
    let path = match resolve_in_root(&tc.root, &given) {
        Ok(p) => lossy(&p),
        Err(e) => {
            if let Ok(p) = resolve_for_write(&tc.root, &given) {
                if std::fs::symlink_metadata(gopath::os_path(&p)).is_err_and(|e| e.raw_os_error() == Some(2)) {
                    return fail(format!(
                        "{given} does not exist. check_code only checks files that exist and writes nothing: write it with write_file first"
                    ));
                }
            }
            return fail(e);
        }
    };
    if let Err(e) = secret_guard(&given, path.as_bytes(), "check").and_then(|_| private_guard(&given, path.as_bytes(), "check")) {
        return fail(e);
    }
    let info = match std::fs::metadata(&path) {
        Ok(i) => i,
        Err(e) => return fail(format!("cannot access {given}: {}", crate::goerr::path("stat", path.as_bytes(), &e))),
    };
    let mut file = path.clone();
    if info.is_dir() {
        file = code_file_in(&path);
        if file.is_empty() {
            return fail(format!(
                "{given} has no Go, Python, Rust, shell or JavaScript file in it. check_code only checks files that exist and writes \
                 nothing: write the code with write_file first, or give the package folder"
            ));
        }
    }
    let sandbox = have_bwrap() && getenv("SARINA_SANDBOX_TESTS") != "off";
    let (note, mut md) =
        verify_run(&file, tc, sandbox, false, sandbox, "there is no sandbox (bubblewrap) here, and check_code runs tests only in one");
    if note.is_empty() {
        return fail(format!("check_code checks Go, Python, Rust, shell and JavaScript files; {given} is none of them"));
    }
    let rel = lossy(&rel_path(&tc.root, path.as_bytes()));
    md.insert("action".into(), s("check_code"));
    md.insert("path".into(), s(&rel));
    let note = note.replacen(
        "\nFix this before you answer; do not say the code works.",
        "\nThis is how it fails now; do not say the code works.",
        1,
    );
    Output { content: format!("check_code {rel}: {}", note.strip_prefix('\n').unwrap_or(&note)), metadata: md, error: None }
}

/// check_code with the Go build's definition.
pub fn check_code_tool() -> crate::tools::registry::Tool {
    crate::tools::defs::tool("check_code", std::sync::Arc::new(check_code))
}
