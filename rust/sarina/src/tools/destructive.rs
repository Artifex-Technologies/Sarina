//! Go: `go/tools/destructive.go` (with `realRoot` and `within` from `fsutil.go`). The bash guards: what the bash tool
//! refuses when destructive commands are not allowed ([`check_destructive`]) and what it refuses at every tier
//! ([`check_privileged`], and [`check_access`] in its own module).
//!
//! They read the command with the shell parser ([`crate::shellparse`]): every simple command is found whatever separates it,
//! nested in a subshell, a substitution or a `-c` string, and the program is identified by name after removing env
//! assignments, sudo/env/xargs-style wrappers, paths and quoting. Commands whose program or script only exists at run time are
//! refused rather than guessed at.
//!
//! Not in Go (docs/RUST_PORT.md): a shell or an interpreter that reads its program from standard input is checked on the
//! text where the command line shows it (a here-string, or a pipe from `echo`, `printf` or a `cat` that only passes a
//! here-document on), `xargs` likewise on the words it appends, and a relative redirection or `tee` target is judged
//! from every folder a `cd` or `pushd` in the command may have led to.
//!
//! This is a guard-rail against a model's mistakes, not a sandbox. The real boundaries are the shell permission itself and
//! the Limbo sandbox. Reasons are bytes, as Go's: a refused word that is not UTF-8 is quoted as it is.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::Regex;

use crate::gopath;
use crate::gotext::{lossy, quote, to_lower_bytes, trim_space};
use crate::shellparse::{self, After, Command, Word, DYN};

mod access;
mod pattern;
use access::Access;
pub use access::{check_access, Owner};

/// The outcome of a check.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub blocked: bool,
    pub reason: Vec<u8>,
}

fn verdict(why: Vec<u8>) -> Verdict {
    Verdict { blocked: !why.is_empty(), reason: why }
}

/// Go's `CheckDestructive`: whether a bash command should be refused when destructive commands are not allowed. `root` is the
/// workspace; redirections and tee targets outside it are refused.
pub fn check_destructive(command: &[u8], root: &[u8]) -> Verdict {
    check_destructive_keeping(command, root, &[])
}

/// Not in Go: [`check_destructive`] with folders inside the workspace that no redirection or `tee` may write into
/// (`kept`: the folder of the saved sessions, as `fsutil::session_store` names it). A redirection is the one write the
/// command's own text shows; what a program writes by itself is not seen here, as everywhere in this guard.
pub fn check_destructive_keeping(command: &[u8], root: &[u8], kept: &[Vec<u8>]) -> Verdict {
    verdict(Checker::judge(command, || Checker { cdpath: contains(command, b"CDPATH"), kept: Rc::from(kept), ..Checker::new(root, false) }))
}

/// Go's `CheckPrivileged`: whether a bash command would run something with root's (or another account's) rights, found
/// wherever it sits. The bash tool refuses such a command at every tier.
pub fn check_privileged(command: &[u8]) -> Verdict {
    verdict(Checker::judge(command, || Checker::new(b"", true)))
}

/// Not in Go: the files a command's own text shows it writing, as the command names them: the targets of its output
/// redirections and the operands of `tee`, in a subshell or a substitution too. For the answer checks, which look
/// there for a file an answer names without its folder. It is not a guard and refuses nothing, and it is no proof
/// that anything was written: a target built at run time and a device are left out, a command the parser cannot read
/// has none, what a program writes by itself (`cp`, `sed -i`, a script) is not seen, and whether the command that
/// holds a redirection ran (`false && ls > x`, a function never called) the text does not say. The caller asks the
/// file system.
pub fn write_targets(command: &[u8]) -> Vec<Vec<u8>> {
    let Ok(cmds) = shellparse::parse(command) else { return Vec::new() };
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut add = |w: &Word| {
        if !w.dynamic() && !w.text.is_empty() && !starts(&w.text, "/dev/") && !out.contains(&w.text) {
            out.push(w.text.clone());
        }
    };
    for cmd in cmds.iter().filter(|c| !c.data) {
        for r in cmd.redirects.iter().filter(|r| r.writes()) {
            add(&r.target);
        }
        if cmd.words.first().is_some_and(|w| base_name(&w.text) == b"tee") {
            for a in cmd.words[1..].iter().filter(|a| !starts(&a.text, "-")) {
                add(a);
            }
        }
    }
    out
}

struct Checker {
    root: Vec<u8>,
    depth: usize,
    /// look only for privileged programs; the destructive checks are skipped
    privileged: bool,
    /// where the shell may be while the script runs (used with a workspace root only)
    place: RefCell<Place>,
    /// the command line names CDPATH, so a `cd` to a relative folder may lead anywhere
    cdpath: bool,
    /// what the script's own standard input holds where that is known (a `sh -c` string under a pipe from `echo`): its
    /// commands read it unless they have an input of their own
    stdin: Texts,
    /// the folder the script starts in, where that is certain
    start: Option<Vec<u8>>,
    /// How many bytes of text the check may still read as a program of its own (`spend`), shared by the nested checks.
    left: Rc<Cell<usize>>,
    /// where the folders asked about so far really are (`real`): the file system is asked once for each
    links: RefCell<HashMap<Vec<u8>, Vec<u8>>>,
    /// folders inside the workspace that a redirection or `tee` may not write into (`check_destructive_keeping`)
    kept: Rc<[Vec<u8>]>,
    /// look only for what changes Sarina's own access; the destructive checks are skipped (`check_access`)
    access: Option<Rc<Access>>,
    /// something in the command line may switch bash's extended patterns on (`may_switch_extglob`), shared by the nested checks
    extglob: Rc<Cell<bool>>,
}

/// The texts a command may read on standard input. Shared, not copied: every command inside `echo TEXT | { ...; }`
/// reads the same one.
type Texts = Rc<Vec<Vec<u8>>>;

/// How much text one check reads as programs of their own, the command line itself included. A text can be given to
/// many readers (`echo TEXT | { sh; sh; ... }`), so the work is not bounded by the command's length; this bound is
/// sixteen times the longest command line the kernel lets `bash -c` take.
const MAX_CHECKED: usize = 2 << 20;
const TOO_MUCH: &str = "the command gives more text to shells and interpreters than can be checked";

/// The folders the shell may be in when a command runs. The command line starts in the workspace root. The parser's list
/// is flat, so whether a `cd` ran (`a || cd x`, a function's body, a pipeline's member) is not known: a `cd` adds the
/// folder it leads to and keeps those before it, and a relative write must stay in the workspace from every one of them.
#[derive(Clone, Default)]
struct Place {
    folders: Vec<Folder>,
    /// the index of the command being checked, and where its subshell ends (`usize::MAX`: it is in none)
    at: usize,
    subshell_end: usize,
    /// The one folder the shell is in when the command being checked starts, where the list says so (`Checker::sure`):
    /// it is judged from this folder alone.
    sure: Option<Vec<u8>>,
    /// Set when the command being checked changed folder (`cd`, `pushd`), to the folder it leads to when that is one
    /// folder for certain.
    changed: Option<Option<Vec<u8>>>,
}

#[derive(Clone, PartialEq, Eq)]
struct Folder {
    /// `None`: only known at run time (`cd "$dir"`, `cd -`, `cd ~`, a glob)
    dir: Option<Vec<u8>>,
    /// it holds for the commands before this index: a `cd` inside a subshell ends with the subshell
    until: usize,
}

impl Place {
    fn here(&self) -> impl Iterator<Item = &Folder> {
        self.folders.iter().filter(|f| self.at < f.until)
    }

    /// The folders a relative path is judged from: the one the shell is in for certain, else every one it may be in.
    fn judged(&self) -> Vec<Option<Vec<u8>>> {
        match &self.sure {
            Some(d) => vec![Some(d.clone())],
            None => self.here().map(|f| f.dir.clone()).collect(),
        }
    }

    fn add(&mut self, dir: Option<Vec<u8>>, until: usize) {
        if !self.folders.iter().any(|f| f.dir == dir && f.until >= until) {
            self.folders.push(Folder { dir, until });
        }
    }
}

/// With more folders than this (every `cd` to a relative folder can double them) a further `cd` is not followed: the
/// folder counts as unknown from there on.
const MAX_FOLDERS: usize = 16;

/// What is known of a command's standard input, for the programs that read their own program from it.
#[derive(Clone, Copy)]
struct Stdin<'a> {
    /// the bodies of its here-documents
    heredocs: &'a [Vec<u8>],
    /// its here-strings, and what the pipeline's member before it prints when the command line shows that text
    fed: &'a Texts,
    /// it is redirected from a process substitution
    proc_sub: bool,
}

thread_local! {
    /// No text at all, for a command that is given none.
    static NO_TEXT: Texts = Rc::new(Vec::new());
}

fn no_text() -> Texts {
    NO_TEXT.with(Rc::clone)
}

impl<'a> Stdin<'a> {
    /// A command that is given nothing to read.
    fn none(fed: &'a Texts) -> Stdin<'a> {
        Stdin { heredocs: &[], fed, proc_sub: false }
    }

    fn texts(&self) -> impl Iterator<Item = &'a Vec<u8>> {
        self.heredocs.iter().chain(self.fed.iter())
    }

    /// The texts, for a script that reads what its shell reads.
    fn all(&self) -> Texts {
        if self.heredocs.is_empty() {
            return Rc::clone(self.fed);
        }
        Rc::new(self.texts().cloned().collect())
    }
}

#[derive(Default)]
struct Member {
    prog: String,
    download: bool,
    shell_stdin: bool,
}

fn s(x: &str) -> Vec<u8> {
    x.as_bytes().to_vec()
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

// ---- program tables ---------------------------------------------------------

fn destructive_prog(p: &str) -> Option<&'static str> {
    Some(match p {
        "rm" => "removes files",
        "rmdir" => "removes directories",
        "unlink" => "removes files",
        "shred" => "destroys file contents",
        "srm" => "destroys file contents",
        "truncate" => "truncates files",
        "mv" => "moves or overwrites files",
        "dd" => "writes raw data to files or devices",
        "mke2fs" => "creates a filesystem",
        "mkswap" => "formats a device",
        "fdisk" | "sfdisk" | "cfdisk" | "parted" | "gdisk" | "sgdisk" => "edits partition tables",
        "wipefs" => "erases filesystem signatures",
        "blkdiscard" => "discards device contents",
        "shutdown" => "powers the machine off",
        "reboot" => "reboots the machine",
        "poweroff" => "powers the machine off",
        "halt" => "halts the machine",
        _ => return None,
    })
}

fn power_subcommand(t: &[u8]) -> bool {
    matches!(
        t,
        b"poweroff"
            | b"reboot"
            | b"halt"
            | b"kexec"
            | b"suspend"
            | b"hibernate"
            | b"hybrid-sleep"
            | b"suspend-then-hibernate"
            | b"rescue"
            | b"emergency"
            | b"isolate"
    )
}

#[derive(Default)]
struct WrapSpec {
    short: &'static [u8],
    long: &'static [&'static str],
    positional: usize,
    assigns: bool,
}

fn wrapper(p: &str) -> Option<WrapSpec> {
    let w = |short: &'static [u8], long: &'static [&'static str]| WrapSpec { short, long, ..WrapSpec::default() };
    Some(match p {
        "sudo" => w(
            b"ughprtUCDRT",
            &["user", "group", "host", "prompt", "role", "type", "other-user", "chdir", "chroot", "close-from", "command-timeout"],
        ),
        "doas" => w(b"uC", &[]),
        "env" => WrapSpec { assigns: true, ..w(b"uCS", &["unset", "chdir", "split-string"]) },
        "command" | "builtin" | "nohup" | "setsid" | "busybox" => WrapSpec::default(),
        "exec" => w(b"a", &[]),
        "time" => w(b"fo", &["format", "output"]),
        "nice" => w(b"n", &["adjustment"]),
        "ionice" => w(b"cnpPu", &["class", "classdata", "pid", "pgid", "uid"]),
        "timeout" => WrapSpec { positional: 1, ..w(b"sk", &["signal", "kill-after"]) },
        "stdbuf" => w(b"ioe", &["input", "output", "error"]),
        "xargs" => w(b"InPLsdEa", &["max-args", "max-procs", "max-lines", "max-chars", "delimiter", "arg-file", "eof"]),
        "watch" => w(b"nq", &["interval", "equexit"]),
        "flock" => WrapSpec { positional: 1, ..w(b"wE", &["timeout", "wait", "conflict-exit-code"]) },
        "chroot" => WrapSpec { positional: 1, ..WrapSpec::default() },
        "strace" | "ltrace" => w(
            b"eopsuaEPIbSUOX",
            &["trace", "signal", "status", "read", "write", "inject", "fault", "abbrev", "verbose", "raw", "output", "attach", "user"],
        ),
        // taskset [-c] MASK COMMAND, chrt [options] PRIORITY COMMAND
        "taskset" => WrapSpec { positional: 1, ..WrapSpec::default() },
        "chrt" => WrapSpec { positional: 1, ..w(b"TPD", &["sched-runtime", "sched-period", "sched-deadline"]) },
        "setpriv" => w(
            b"",
            &[
                "reuid",
                "euid",
                "ruid",
                "regid",
                "egid",
                "rgid",
                "groups",
                "inh-caps",
                "ambient-caps",
                "bounding-set",
                "securebits",
                "pdeathsig",
                "ptracer",
                "selinux-label",
                "apparmor-profile",
                "landlock-access",
                "landlock-rule",
                "seccomp-filter",
            ],
        ),
        "unshare" => w(b"SGRw", &["setuid", "setgid", "root", "wd", "propagation", "setgroups", "monotonic", "boottime", "load-interp"]),
        // script runs the command string it is given (-c), parallel the command before its `:::`
        "script" => WrapSpec::default(),
        "parallel" => w(
            b"jNnSaILsPdE",
            &[
                "jobs",
                "max-args",
                "max-procs",
                "max-lines",
                "max-chars",
                "sshlogin",
                "arg-file",
                "delimiter",
                "colsep",
                "tmpdir",
                "results",
                "joblog",
                "delay",
                "timeout",
                "retries",
                "halt",
                "workdir",
                "wd",
                "tagstring",
                "env",
                "block",
                "load",
                "nice",
            ],
        ),
        // claude-sudo CMD... and sarina-sudo CMD... run CMD as root through an agent account; pkexec and run0 through polkit
        "claude-sudo" | "sarina-sudo" => WrapSpec::default(),
        "pkexec" => w(b"", &["user"]),
        "run0" => w(
            b"ugD",
            &[
                "user",
                "group",
                "chdir",
                "unit",
                "property",
                "description",
                "slice",
                "nice",
                "setenv",
                "background",
                "machine",
                "shell-prompt-prefix",
                "area",
            ],
        ),
        _ => return None,
    })
}

/// Programs that run a command (or a shell) as root or as another account.
fn privileged_prog(p: &str) -> bool {
    matches!(p, "sudo" | "doas" | "pkexec" | "run0" | "su" | "runuser" | "claude-sudo" | "sarina-sudo")
}

/// A privileged program named in inline interpreter code (python -c "subprocess.run(['sudo', ...])").
static PRIVILEGED_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[^a-z0-9_-])(sudo|doas|pkexec|run0|claude-sudo|sarina-sudo)([^a-z0-9_-]|$)").expect("regex"));

fn is_shell(p: &str) -> bool {
    matches!(p, "sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "csh" | "tcsh" | "fish" | "rbash")
}

/// Whether a text holds what is arithmetic to bash, and to this shell commands: two subshells in `((sudo x))`, and all that
/// follows a `;` in `$[1; sudo x]`.
fn runs_arithmetic(shell: &str, text: &[u8]) -> bool {
    let subshells = || text.windows(2).enumerate().any(|(i, w)| w == b"((" && (i == 0 || text[i - 1] != b'$'));
    match shell {
        "sh" | "bash" | "rbash" | "zsh" => false,
        "ksh" | "mksh" => contains(text, b"$["),
        _ => contains(text, b"$[") || subshells(),
    }
}

fn is_downloader(p: &str) -> bool {
    matches!(p, "curl" | "wget" | "fetch" | "aria2c" | "nc" | "ncat" | "netcat" | "lwp-download")
}

const INLINE_RISK_TOKENS: &[&str] = &[
    "rmtree",
    "os.remove",
    "os.unlink",
    "os.rmdir",
    "os.removedirs",
    "os.rename",
    "os.replace",
    "os.system",
    "os.popen",
    "os.exec",
    "os.spawn",
    "os.kill",
    "subprocess",
    "shutil",
    "__import__",
    "importlib",
    "eval(",
    "exec(",
    "unlink",
    "rmdir",
    "rmsync",
    "writefile",
    "appendfile",
    "renamesync",
    ".write_text(",
    ".write_bytes(",
    "child_process",
    "execsync",
    "spawnsync",
    "fs.rm",
    "fs.unlink",
    "fs.write",
    "fs.rename",
    "system(",
    "popen(",
    "file.delete",
    "fileutils",
    "`",
    "mkfs",
    "dd if",
];

/// `\s` is Go's ASCII set, written out.
static RM_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^a-z0-9_])rm([\t\n\f\r ]|$)").expect("regex"));
static PYTHON_LIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(python[0-9.]*|pypy[0-9]*)$").expect("regex"));
static NODE_LIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(node|nodejs|bun|deno)$").expect("regex"));

// ---- command analysis -------------------------------------------------------

/// The program's name without its folder. A text with a run-time part may hold a whole command (`x='sudo id'`), and what
/// follows it is then an argument: a backslash does not cut it, and a `/` at its end leaves no empty name.
fn base_name(text: &[u8]) -> &[u8] {
    let unknown = text.contains(&DYN);
    match text.iter().rposition(|&c| c == b'/' || c == b'\\' && !unknown) {
        Some(i) if !unknown || i + 1 < text.len() => &text[i + 1..],
        _ => text,
    }
}

fn starts(t: &[u8], p: &str) -> bool {
    t.starts_with(p.as_bytes())
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

/// Go's `strings.Join` of the words' texts.
fn joined(ws: &[Word], sep: &[u8]) -> Vec<u8> {
    ws.iter().map(|w| w.text.as_slice()).collect::<Vec<_>>().join(sep)
}

impl Checker {
    /// Takes `n` bytes (at least a small command's worth) from what the check may still read; false when it is used up.
    fn spend(&self, n: usize) -> bool {
        let n = n.max(64);
        let left = self.left.get();
        self.left.set(left.saturating_sub(n));
        left >= n
    }

    /// The whole check, with a checker of `new`'s. Where the command line may switch `extglob` on it is made once more, with that on
    /// from the start: some words are read in another way then, and a loop or a function can run what stands before the switch
    /// after it.
    fn judge(command: &[u8], new: impl Fn() -> Checker) -> Vec<u8> {
        let first = new();
        let why = first.checked(command);
        if !why.is_empty() || !first.extglob.get() {
            return why;
        }
        let again = new();
        again.extglob.set(true);
        again.checked(command)
    }

    /// A refusal for want of budget, raised anywhere inside, is the answer whatever else was found.
    fn checked(&self, src: &[u8]) -> Vec<u8> {
        let why = self.script(src);
        match self.left.get() {
            0 if self.access.is_some() => s("the command is too long, or names too much, to be checked as one: split it into smaller ones"),
            0 => s(TOO_MUCH),
            _ => why,
        }
    }

    fn script(&self, src: &[u8]) -> Vec<u8> {
        if self.depth > 6 {
            return s("commands are nested too deeply to check");
        }
        if !self.spend(src.len()) {
            self.left.set(0);
            return s(TOO_MUCH);
        }
        let cmds = match shellparse::parse_with(src, self.extglob.get()) {
            Ok(c) => c,
            Err(e) => return s(&format!("the command could not be parsed safely ({e})")),
        };
        if cmds.iter().any(may_switch_extglob) {
            self.extglob.set(true);
        }
        let funcs: HashSet<&[u8]> = cmds.iter().filter(|c| !c.func_name.is_empty()).map(|c| c.func_name.as_slice()).collect();
        // Go keeps the pipelines in a map and reads it in its random order; the port reads them in source order (when two
        // pipelines are refused for different reasons, Go names either one)
        let mut pipes: BTreeMap<usize, Vec<Member>> = BTreeMap::new();
        // what each command prints, where the command line shows it (printed_text), and each group of them (group_text)
        let mut printed: Vec<Texts> = Vec::with_capacity(cmds.len());
        let mut groups: HashMap<(usize, usize), Texts> = HashMap::new();
        // Where the shell is for certain (see `sure`): `moved` once a command before this one may have changed folder,
        // `after` the folder once the command before this one has ended well.
        let follow = !self.privileged && !self.root.is_empty() && !self.cdpath && plain_list(&cmds, src);
        let (mut moved, mut after) = (false, None);
        for (i, cmd) in cmds.iter().enumerate() {
            let sure = match cmd.after {
                _ if !follow => None,
                After::Unknown => None,
                After::Plain if moved => None,
                After::Plain => self.start.clone(),
                After::And | After::Pipe => after.clone(),
            };
            {
                let mut place = self.place.borrow_mut();
                place.at = i;
                place.subshell_end = if cmd.subshell_end == 0 { usize::MAX } else { cmd.subshell_end };
                place.sure.clone_from(&sure);
                place.changed = None;
            }
            // what it reads: a pipe's text for the reader and the commands inside it, else what the script itself reads
            let piped = match (cmd.reads_from, cmd.reads) {
                (_, 0) => Rc::clone(&self.stdin),
                (from, to) if from + 1 == to => printed.get(from).cloned().unwrap_or_else(no_text),
                (from, to) => match groups.get(&(from, to)) {
                    Some(text) => Rc::clone(text),
                    None => {
                        let group = printed.get(from..to).unwrap_or_default();
                        if !self.spend(group.len() * 16) {
                            self.left.set(0);
                            return s(TOO_MUCH);
                        }
                        let text = Rc::new(group_text(group));
                        groups.insert((from, to), Rc::clone(&text));
                        text
                    }
                },
            };
            let (why, m, prints) = match &self.access {
                Some(access) => match self.access_command(access, cmd, &piped) {
                    Ok(prints) => (Vec::new(), Member::default(), Some(prints)),
                    Err(why) => return why,
                },
                None => {
                    let (why, m) = self.command(cmd, &piped);
                    (why, m, None)
                }
            };
            if !why.is_empty() {
                return why;
            }
            after = match self.place.borrow_mut().changed.take() {
                None => sure,
                Some(to) => {
                    moved = true;
                    // the shell itself moved, for certain, only by a `cd` of its own that is no pipeline's member
                    to.filter(|_| cmd.pipe_id == 0 && cmd.words.first().is_some_and(|w| w.text == b"cd"))
                }
            };
            printed.push(match prints {
                Some(texts) => texts,
                None if cmd.data => no_text(),
                None => printed_text(cmd, &piped),
            });
            if self.privileged || self.access.is_some() {
                continue;
            }
            if cmd.pipe_id != 0 {
                pipes.entry(cmd.pipe_id).or_default().push(m);
            }
        }
        for ms in pipes.values() {
            let (mut downloaded, mut own) = (false, 0);
            for m in ms {
                if downloaded && m.shell_stdin {
                    return s("it pipes downloaded content straight into a shell or interpreter");
                }
                if m.download {
                    downloaded = true;
                }
                if funcs.contains(m.prog.as_bytes()) {
                    own += 1;
                }
            }
            if own >= 2 {
                return s("it defines a function that pipes into itself (a fork bomb)");
            }
        }
        Vec::new()
    }

    fn command(&self, cmd: &Command, piped: &Texts) -> (Vec<u8>, Member) {
        if cmd.data {
            return (Vec::new(), Member::default());
        }
        // with the line break bash adds, which a `\` before it takes away
        let here = || cmd.redirects.iter().filter(|r| r.op == "<<<").map(|r| cat(&[&r.target.text, b"\n"]));
        let fed = match here().next() {
            None => Rc::clone(piped),
            Some(_) => Rc::new(piped.iter().cloned().chain(here()).collect()),
        };
        let stdin = Stdin { heredocs: &cmd.heredocs, fed: &fed, proc_sub: cmd.redirects.iter().any(|r| r.op == "<" && r.target.proc_sub) };
        if self.privileged {
            return self.words(&cmd.words, stdin, 0);
        }
        for r in &cmd.redirects {
            if r.writes() {
                let why = self.write_target(&r.target, "redirection");
                if !why.is_empty() {
                    return (why, Member::default());
                }
            }
        }
        if cmd.words.is_empty() {
            for r in &cmd.redirects {
                if r.writes() && r.op != ">>" {
                    return (s("a redirection with no command truncates a file"), Member::default());
                }
            }
            return (Vec::new(), Member::default());
        }
        let w = &cmd.words[0].text;
        if (w == b":" || w == b"true") && cmd.words.len() == 1 {
            for r in &cmd.redirects {
                if r.writes() && r.op != ">>" {
                    return (s("': > file' truncates a file"), Member::default());
                }
            }
        }
        self.words(&cmd.words, stdin, 0)
    }

    fn words(&self, ws: &[Word], stdin: Stdin, depth: usize) -> (Vec<u8>, Member) {
        if ws.is_empty() {
            return (Vec::new(), Member::default());
        }
        if depth > 8 {
            return (s("commands are wrapped too deeply to check"), Member::default());
        }
        if let Some(access) = &self.access {
            return (self.access_words(access, ws, stdin, depth).err().unwrap_or_default(), Member::default());
        }
        let base = base_name(&ws[0].text);
        // `@(a|b)` too, a pattern where `extglob` is on
        let pattern = base.windows(2).any(|w| [b"@(", b"+(", b"!("].iter().any(|open| w == *open));
        if pattern || base.iter().any(|c| [DYN, b'*', b'?', b'[', b'{'].contains(c)) {
            return (
                s("the command name is built at run time (variable, substitution, glob or brace expansion), so it cannot be checked"),
                Member::default(),
            );
        }
        let lower = to_lower_bytes(base);
        let prog = lower.strip_suffix(".exe").unwrap_or(&lower).to_owned();
        let args = &ws[1..];
        let mut m = Member { prog: prog.clone(), download: is_downloader(&prog), shell_stdin: false };
        if self.privileged {
            return (self.privileged_check(&prog, args, stdin, depth), m);
        }

        if let Some(why) = destructive_prog(&prog) {
            return (s(&format!("{prog} {why}")), m);
        }
        if prog.starts_with("mkfs") {
            return (s("mkfs creates a filesystem, destroying what is on the device"), m);
        }
        match prog.as_str() {
            "eval" => {
                // run-time parts stay marked, so a command made of them is refused
                return (self.nested(&joined(args, b" "), true, &stdin.all()), m);
            }
            "cd" | "pushd" => {
                self.change_folder(&prog, args);
                return (Vec::new(), m);
            }
            "init" | "telinit" => {
                if args.iter().any(|a| a.text == b"0" || a.text == b"6") {
                    return (s(&format!("{prog} would shut down or reboot the machine")), m);
                }
            }
            "systemctl" | "loginctl" => {
                for a in args {
                    if power_subcommand(&a.text) {
                        return (cat(&[prog.as_bytes(), b" ", &a.text, b" would change the machine's power state"]), m);
                    }
                }
            }
            "crontab" => {
                if has_flag(args, b'r', &[]) {
                    return (s("crontab -r deletes all scheduled jobs"), m);
                }
            }
            "chmod" | "chown" | "chgrp" => {
                if has_flag(args, b'R', &["--recursive"]) {
                    return (s(&format!("{prog} -R changes permissions or ownership of a whole tree")), m);
                }
            }
            "git" => return (git_risk(args), m),
            "rsync" => {
                if args.iter().any(|a| starts(&a.text, "--del") || starts(&a.text, "--remove-source")) {
                    return (s("rsync with deletion options removes files"), m);
                }
            }
            "tee" => {
                for a in args {
                    if !starts(&a.text, "-") || a.text == b"-" {
                        let why = self.write_target(a, "tee");
                        if !why.is_empty() {
                            return (why, m);
                        }
                    }
                }
            }
            "alias" => {
                for a in args {
                    if let Some(i) = a.text.iter().position(|&c| c == b'=') {
                        if i > 0 {
                            let why = self.nested(&a.text[i + 1..], true, &no_text());
                            if !why.is_empty() {
                                return (why, m);
                            }
                        }
                    }
                }
            }
            "source" | "." => {
                if args.iter().any(|a| a.proc_sub) {
                    return (s("it sources a process substitution, which cannot be checked"), m);
                }
                return (self.sourced(args, stdin), m);
            }
            "find" => return (self.find(args, depth), m),
            "su" | "runuser" => {
                if let Some(script) = find_dash_c(args, true) {
                    return (self.nested(&script, false, &stdin.all()), m);
                }
                return (Vec::new(), m);
            }
            _ => {}
        }

        if let Some(spec) = wrapper(&prog) {
            let (why, inner) = self.wrapped(&prog, &spec, args, stdin, depth);
            return (why, inner.unwrap_or(m));
        }

        if is_shell(&prog) {
            return self.shell(&prog, args, stdin, m);
        }
        if let Some((why, reads_stdin)) = self.interpreter(&prog, args, stdin) {
            m.shell_stdin = reads_stdin;
            return (why, m);
        }
        (Vec::new(), m)
    }

    /// Checks a text that is run as a script of its own. `same_shell`: the text runs in the shell that runs the command
    /// line (`eval`, an alias, a sourced text), so a folder it changes to holds for the commands after it; a `bash -c`
    /// starts where its command is and takes nothing back. `stdin`: what its commands read on standard input, where the
    /// command that runs it is fed a text.
    fn nested(&self, src: &[u8], same_shell: bool, stdin: &Texts) -> Vec<u8> {
        let (here, until, start) = {
            let place = self.place.borrow();
            let here = place.judged().into_iter().map(|dir| Folder { dir, until: usize::MAX }).collect();
            (here, place.subshell_end, place.sure.clone())
        };
        let access = match &self.access {
            // a shell of its own gives no variable back
            Some(a) if !same_shell => {
                if !self.spend(a.size()) {
                    self.left.set(0);
                    return s(TOO_MUCH);
                }
                Some(Rc::new(a.copy()))
            }
            access => access.clone(),
        };
        let sub = Checker {
            root: self.root.clone(),
            depth: self.depth + 1,
            privileged: self.privileged,
            place: RefCell::new(Place { folders: here, at: 0, subshell_end: usize::MAX, sure: None, changed: None }),
            cdpath: self.cdpath,
            stdin: Rc::clone(stdin),
            start,
            left: Rc::clone(&self.left),
            links: RefCell::default(),
            kept: Rc::clone(&self.kept),
            access,
            extglob: Rc::clone(&self.extglob),
        };
        let why = sub.script(src);
        if same_shell {
            let mut place = self.place.borrow_mut();
            // where the text left the shell is one of these: no longer one folder for certain
            place.changed.get_or_insert(None);
            for f in sub.place.into_inner().folders.into_iter().filter(|f| f.until == usize::MAX) {
                place.add(f.dir, until);
            }
        }
        why
    }

    /// A wrapper's own command strings (env -S) and the command it runs, checked; the member is the wrapped command's,
    /// `None` when the wrapper runs none.
    fn wrapped(&self, prog: &str, spec: &WrapSpec, args: &[Word], stdin: Stdin, depth: usize) -> (Vec<u8>, Option<Member>) {
        if prog == "script" {
            // script [options] [file]: it runs nothing but the string after -c, in a shell
            let why = find_dash_c(args, true).map_or(Vec::new(), |sc| self.nested(&sc, false, &stdin.all()));
            return (why, None);
        }
        let Unwrapped { mut rest, mut scripts, no_exec, moved, unsure } = unwrap(prog, spec, args);
        if unsure {
            return (s(&format!("an option of {prog} is built at run time, so the command it runs cannot be checked")), None);
        }
        match prog {
            // flock FILE -c 'command': a command string, run in a shell
            "flock" if rest.first().is_some_and(|w| matches!(w.text.as_slice(), b"-c" | b"--command")) => {
                scripts.extend(rest.get(1).cloned());
                rest.clear();
            }
            // watch hands its words to `sh -c` as one line (run as they are with -x, which the check below covers)
            "watch" if !rest.is_empty() => scripts.push(Word { text: joined(&rest, b" "), ..Word::default() }),
            // parallel runs the words before `:::` as a shell's command line, once for each argument after it
            "parallel" => {
                let end = rest.iter().position(|w| starts(&w.text, ":::")).unwrap_or(rest.len());
                rest.truncate(end);
                if !rest.is_empty() {
                    scripts.push(Word { text: joined(&rest, b" "), ..Word::default() });
                }
            }
            _ => {}
        }
        for sc in &scripts {
            let why = self.nested(&sc.text, false, &stdin.all());
            if !why.is_empty() {
                return (why, None);
            }
        }
        if no_exec {
            return (Vec::new(), None);
        }
        if prog == "xargs" {
            if !self.spend(stdin.texts().map(Vec::len).sum()) {
                self.left.set(0);
                return (s(TOO_MUCH), None);
            }
            if let Some(mark) = xargs_replace(spec, args) {
                // -I: the command as it is written (a mark that is part of a word hides no option), then with what
                // xargs reads in the mark's place, line by line, where the command line shows that text
                let (why, _) = self.words(&rest, Stdin::none(&no_text()), depth + 1);
                if !why.is_empty() {
                    return (why, None);
                }
                for line in stdin.texts().flat_map(|t| t.split(|&c| c == b'\n')).filter(|l| !l.is_empty() && !mark.is_empty()) {
                    let made: Vec<Word> = rest.iter().map(|w| Word { text: replace_bytes(&w.text, &mark, line), ..w.clone() }).collect();
                    let (why, _) = self.words(&made, Stdin::none(&no_text()), depth + 1);
                    if !why.is_empty() {
                        return (why, None);
                    }
                }
                // and with a mark for what is only known at run time
                for w in &mut rest {
                    w.text = replace_bytes(&w.text, &mark, &[DYN]);
                }
            } else {
                // it appends the words it reads to the command (`echo` when it is given none): where the command line
                // shows that text, the command it makes is checked as a whole (`echo id | xargs sudo` is caught by its
                // program already; this is for `echo sudo id | xargs env`)
                for text in stdin.texts() {
                    let mut made = if rest.is_empty() { vec![Word { text: s("echo"), ..Word::default() }] } else { rest.clone() };
                    let read = text.split(|c| c.is_ascii_whitespace()).filter(|t| !t.is_empty());
                    made.extend(read.map(|t| Word { text: t.to_vec(), ..Word::default() }));
                    let (why, _) = self.words(&made, Stdin::none(&no_text()), depth + 1);
                    if !why.is_empty() {
                        return (why, None);
                    }
                }
            }
        }
        if rest.is_empty() {
            return (Vec::new(), None);
        }
        if moved {
            // the wrapper starts the command in another folder (env -C): unknown, for this command only
            let mut place = self.place.borrow_mut();
            let (at, next) = (place.at, place.at + 1);
            place.folders.retain(|f| at < f.until);
            place.add(None, next);
            place.sure = None;
        }
        let (why, m) = self.words(&rest, stdin, depth + 1);
        (why, Some(m))
    }

    /// `cd` and `pushd`: the folder they lead to joins those the shell may be in.
    fn change_folder(&self, prog: &str, args: &[Word]) {
        if self.root.is_empty() {
            return;
        }
        let mut i = 0;
        while i < args.len() {
            let t = &args[i].text;
            let option = match prog {
                "cd" => t.len() > 1 && t[0] == b'-' && t[1..].iter().all(|c| b"LPe@".contains(c)),
                _ => t == b"-n",
            };
            if t == b"--" {
                i += 1;
                break;
            }
            if !option {
                break;
            }
            i += 1;
        }
        let mut place = self.place.borrow_mut();
        let until = place.subshell_end;
        // which folder it leads to is not certain unless the end of this says so
        place.changed = Some(None);
        // folders of subshells that are over count no more
        let at = place.at;
        place.folders.retain(|f| at < f.until);
        if place.folders.len() > MAX_FOLDERS {
            place.add(None, until);
            return;
        }
        // `cd -P ..` goes to the folder above the one the shell is really in, which a link may have led out of here
        let physical = prog == "cd" && args[..i.min(args.len())].iter().any(|a| a.text != b"--" && a.text.contains(&b'P'));
        let dots = |t: &[u8]| t.split(|&c| c == b'/').any(|part| part == b"..");
        let names = |t: &[u8]| t.split(|&c| c == b'/').any(|part| !matches!(part, b"" | b"." | b".."));
        let to = match args.get(i) {
            // `pushd` alone swaps the two folders on top, and `pushd +2` turns the stack: folders already counted
            None if prog == "pushd" => return,
            Some(w) if prog == "pushd" && w.text.len() > 1 && b"+-".contains(&w.text[0]) && w.text[1..].iter().all(u8::is_ascii_digit) => {
                return
            }
            Some(w) if w.text.is_empty() => return,
            // home, the folder before, a name made at run time or by a glob: not known here
            None => None,
            Some(w) if w.dynamic() || w.text == b"-" || starts(&w.text, "~") || w.text.iter().any(|c| b"*?[".contains(c)) => None,
            // bash looks a plain relative name up in CDPATH's folders first
            Some(w) if self.cdpath && !gopath::is_abs(&w.text) && !starts(&w.text, "./") && !starts(&w.text, "../") => None,
            Some(w) if physical && dots(&w.text) => None,
            Some(w) => Some(w.text.clone()),
        };
        let Some(to) = to else {
            place.add(None, until);
            return;
        };
        // Bash drops `name/..` from the path as text and goes there; where that folder does not exist it follows the
        // path as it is, through whatever links it holds. A path that mixes the two leads to the folder its text names
        // only when that folder exists.
        let led = |path: Vec<u8>| Some(path).filter(|p| !(dots(&to) && names(&to)) || std::fs::metadata(gopath::os_path(p)).is_ok());
        // one folder for certain: a single plain operand (`cd a b` fails, a brace may expand to several)
        let single = args.len() == i + 1 && prog == "cd" && !to.contains(&b'{');
        if gopath::is_abs(&to) {
            let dir = led(gopath::clean(&to));
            place.changed = Some(dir.clone().filter(|_| single));
            place.add(dir, until);
            return;
        }
        // relative: from the folder it is in for certain, else from every folder it may be in (one only known at run
        // time stays, so the result is covered by it)
        let sure = place.sure.clone();
        let from: Vec<Vec<u8>> = match &sure {
            Some(d) => vec![d.clone()],
            None => place.here().filter_map(|f| f.dir.clone()).collect(),
        };
        for d in &from {
            place.add(led(gopath::clean(&gopath::join(&[d, &to]))), until);
        }
        if let (Some(d), true) = (sure, single) {
            place.changed = Some(led(gopath::clean(&gopath::join(&[&d, &to]))));
        }
    }

    /// `source` and `.` given standard input as the file: the text is run in this shell.
    fn sourced(&self, args: &[Word], stdin: Stdin) -> Vec<u8> {
        if !args.first().is_some_and(|a| is_stdin_path(&a.text)) {
            return Vec::new();
        }
        if stdin.proc_sub {
            return s("it sources a process substitution, which cannot be checked");
        }
        for text in stdin.texts() {
            let why = self.nested(text, true, &no_text());
            if !why.is_empty() {
                return why;
            }
        }
        Vec::new()
    }

    /// words() for check_privileged: it names a privileged program and otherwise only follows what runs another command
    /// (wrappers, shells, eval, find -exec, interpreters' inline code).
    fn privileged_check(&self, prog: &str, args: &[Word], stdin: Stdin, depth: usize) -> Vec<u8> {
        const NEVER: &str = "runs a command with root's or another account's rights; privileged commands are never run from this tool";
        if privileged_prog(prog) {
            return s(&format!("{prog} {NEVER}"));
        }
        if prog == "systemd-run" {
            if !has_flag(args, 0, &["--user"]) {
                return s(
                    "systemd-run outside --user starts a system unit with root's rights; privileged commands are never run from this tool",
                );
            }
            // its many options take values: any word naming a privileged program is enough
            for a in args {
                let p = to_lower_bytes(base_name(&a.text));
                if privileged_prog(&p) {
                    return s(&format!("{p} {NEVER}"));
                }
            }
            return Vec::new();
        }
        match prog {
            "eval" => return self.nested(&joined(args, b" "), true, &stdin.all()),
            "source" | "." => return self.sourced(args, stdin),
            "find" => {
                let mut i = 0;
                while i < args.len() {
                    if matches!(args[i].text.as_slice(), b"-exec" | b"-execdir" | b"-ok" | b"-okdir") {
                        let mut j = i + 1;
                        while j < args.len() && args[j].text != b";" && args[j].text != b"+" {
                            j += 1;
                        }
                        let (why, _) = self.words(&args[i + 1..j], Stdin::none(&no_text()), depth + 1);
                        if !why.is_empty() {
                            return why;
                        }
                        i = j;
                    }
                    i += 1;
                }
                return Vec::new();
            }
            _ => {}
        }
        if let Some(spec) = wrapper(prog) {
            return self.wrapped(prog, &spec, args, stdin, depth).0;
        }
        if is_shell(prog) {
            return self.shell(prog, args, stdin, Member::default()).0;
        }
        if PYTHON_LIKE.is_match(prog)
            || NODE_LIKE.is_match(prog)
            || matches!(prog, "perl" | "ruby" | "php" | "lua" | "luajit" | "pwsh" | "powershell")
            || prog.ends_with("awk")
        {
            let mut code = joined(args, b" ");
            code.push(b'\n');
            code.extend_from_slice(&stdin.heredocs.join(&b'\n'));
            // a here-string or a pipe's text is its program only when it reads one from standard input; else it is data
            if !self.spend(stdin.texts().map(Vec::len).sum()) {
                self.left.set(0);
                return s(TOO_MUCH);
            }
            if self.interpreter(prog, args, Stdin::none(&no_text())).is_some_and(|(_, reads_stdin)| reads_stdin) {
                for text in stdin.fed.iter() {
                    code.push(b'\n');
                    code.extend_from_slice(text);
                }
            }
            let lower = to_lower_bytes(&code);
            if let Some(c) = PRIVILEGED_WORD.captures(&lower) {
                return s(&format!(
                    "{prog} code names {}, which runs a command with root's rights; privileged commands are never run from this tool",
                    &c[2]
                ));
            }
        }
        Vec::new()
    }

    fn shell(&self, prog: &str, args: &[Word], stdin: Stdin, mut m: Member) -> (Vec<u8>, Member) {
        let judged = |text: &[u8], stdin: &Texts| match runs_arithmetic(prog, text) {
            true => s(&format!("{prog} runs as commands what is arithmetic in bash, and it cannot be checked")),
            false => self.nested(text, false, stdin),
        };
        if args.iter().any(|a| a.proc_sub) {
            return (s("a shell is run on a process substitution, which cannot be checked"), m);
        }
        if let Some(script) = find_dash_c(args, false) {
            // the script's commands read what the shell reads
            return (judged(&script, &stdin.all()), m);
        }
        // No -c: a script file runs unseen; otherwise the shell reads stdin. A lone "-" ends the options like "--", and
        // standard input named as the file is standard input.
        let mut file_arg = false;
        let mut i = 0;
        while i < args.len() {
            let t = &args[i].text;
            if starts(t, "-") || starts(t, "+") && t.len() > 1 {
                if matches!(t.as_slice(), b"-o" | b"+o" | b"-O" | b"+O") {
                    i += 1;
                }
                if starts(t, "-") && !starts(t, "--") && t[1..].contains(&b's') {
                    break;
                }
                i += 1;
                continue;
            }
            file_arg = !is_stdin_path(t);
            break;
        }
        if file_arg {
            return (Vec::new(), m);
        }
        m.shell_stdin = true;
        if stdin.proc_sub {
            return (s("a shell reads its commands from a process substitution, which cannot be checked"), m);
        }
        for text in stdin.texts() {
            let why = judged(text, &no_text());
            if !why.is_empty() {
                return (why, m);
            }
        }
        (Vec::new(), m)
    }

    /// Go's interpreter(): `None` when prog is not an interpreter it knows (Go's handled=false), else the reason and
    /// whether it reads its program from stdin.
    fn interpreter(&self, prog: &str, args: &[Word], stdin: Stdin) -> Option<(Vec<u8>, bool)> {
        let flags: &[&str] = if PYTHON_LIKE.is_match(prog) {
            &["-c"]
        } else if prog == "perl" {
            &["-e", "-E"]
        } else if prog == "ruby" {
            &["-e"]
        } else if NODE_LIKE.is_match(prog) {
            &["-e", "--eval", "-p", "--print", "eval"]
        } else if prog == "php" {
            &["-r"]
        } else if prog == "lua" || prog == "luajit" {
            &["-e"]
        } else if prog == "pwsh" || prog == "powershell" {
            &["-c", "-command", "-encodedcommand"]
        } else if matches!(prog, "awk" | "gawk" | "mawk" | "nawk") {
            for a in args {
                if contains(&a.text, b"system(") || a.dynamic() && contains(&a.text, b"system") {
                    return Some((s("an awk program calls system()"), false));
                }
            }
            return Some((Vec::new(), false));
        } else {
            return None;
        };
        for (i, a) in args.iter().enumerate() {
            let t = to_lower_bytes(&a.text);
            let tb = t.as_bytes();
            for f in flags {
                let fb = f.as_bytes();
                let cluster = (prog == "perl" || prog == "ruby")
                    && tb.len() > 2
                    && t.starts_with('-')
                    && !t.starts_with("--")
                    && fb.len() == 2
                    && tb[tb.len() - 1] == fb[1];
                if (t == *f || cluster) && i + 1 < args.len() {
                    let code = &args[i + 1];
                    let without: Vec<u8> = code.text.iter().copied().filter(|&c| c != DYN).collect();
                    if trim_space(&lossy(&without)).is_empty() {
                        return Some((s(&format!("{prog} {f} is given code built at run time, so it cannot be checked")), false));
                    }
                    if let Some(tok) = risky_inline(&code.text) {
                        return Some((
                            s(&format!(
                                "inline {prog} code uses {} to touch files or processes; put it in a script file with write_file and run that, or re-run with --unsafe",
                                quote(tok)
                            )),
                            false,
                        ));
                    }
                    return Some((Vec::new(), false));
                }
            }
        }
        // Reads its program from stdin when no script file or inline code is given.
        let non_opt = args.iter().filter(|a| !starts(&a.text, "-") || a.text == b"-").count();
        if non_opt == 0 || args.len() == 1 && args[0].text == b"-" {
            for h in stdin.texts() {
                if !self.spend(h.len()) {
                    self.left.set(0);
                    return Some((s(TOO_MUCH), true));
                }
                if let Some(tok) = risky_inline(h) {
                    return Some((
                        s(&format!("{prog} reads a program from stdin that uses {} to touch files or processes", quote(tok))),
                        true,
                    ));
                }
            }
            // a here-string or a pipe's text made only of run-time parts, as for -c
            if stdin.fed.iter().any(|t| t.contains(&DYN) && t.iter().all(|&c| c == DYN || c.is_ascii_whitespace())) {
                return Some((s(&format!("{prog} reads a program built at run time from stdin, so it cannot be checked")), true));
            }
            return Some((Vec::new(), true));
        }
        Some((Vec::new(), false))
    }

    fn find(&self, args: &[Word], depth: usize) -> Vec<u8> {
        let mut i = 0;
        while i < args.len() {
            match args[i].text.as_slice() {
                b"-delete" => return s("find -delete removes files"),
                b"-exec" | b"-execdir" | b"-ok" | b"-okdir" => {
                    let mut j = i + 1;
                    while j < args.len() && args[j].text != b";" && args[j].text != b"+" {
                        j += 1;
                    }
                    let (why, _) = self.words(&args[i + 1..j], Stdin::none(&no_text()), depth + 1);
                    if !why.is_empty() {
                        return why;
                    }
                    i = j;
                }
                _ => {}
            }
            i += 1;
        }
        Vec::new()
    }

    /// Refuses a write that is built at run time, goes to a device, or leaves the workspace.
    fn write_target(&self, w: &Word, what: &str) -> Vec<u8> {
        let t = &w.text;
        if w.dynamic() {
            return s(&format!("a {what} target is built at run time, so it cannot be checked"));
        }
        if t.is_empty() {
            return Vec::new();
        }
        if starts(t, "/dev/") {
            if matches!(t.as_slice(), b"/dev/null" | b"/dev/zero" | b"/dev/stdout" | b"/dev/stderr" | b"/dev/tty") {
                return Vec::new();
            }
            if starts(t, "/dev/fd/") {
                return Vec::new();
            }
            return cat(&[b"a ", what.as_bytes(), b" writes to the device ", t]);
        }
        if self.root.is_empty() {
            return Vec::new();
        }
        if starts(t, "~") || gopath::is_abs(t) {
            if starts(t, "~") || self.outside_root(&gopath::clean(t)) {
                return cat(&[b"a ", what.as_bytes(), b" writes to ", t, b", outside the workspace"]);
            }
            return self.kept_target(&gopath::clean(t), t, what);
        }
        // relative: it must stay in the workspace from the folder the shell is in, or from every folder it may be in
        let place = self.place.borrow();
        let certain = place.sure.is_some();
        for dir in &place.judged() {
            let Some(dir) = dir else {
                if self.outside_root(b"/") {
                    return cat(&[
                        b"a ",
                        what.as_bytes(),
                        b" writes to ",
                        t,
                        b" after the command changed to a folder only known at run time, so it cannot be checked",
                        b" (name the file by its full path instead)",
                    ]);
                }
                continue;
            };
            if *dir == self.root {
                let full = gopath::clean(&gopath::join(&[dir, t]));
                if self.outside_root(&full) {
                    return cat(&[b"a ", what.as_bytes(), b" writes to ", t, b", outside the workspace"]);
                }
                let why = self.kept_target(&full, t, what);
                if !why.is_empty() {
                    return why;
                }
                continue;
            }
            // a folder the command changed to: where it really is, when it exists (a link may lead out of the workspace)
            let real = self.real(dir);
            let full = gopath::clean(&gopath::join(&[&real, t]));
            let why = self.kept_target(&full, t, what);
            if !why.is_empty() {
                return why;
            }
            if self.outside_root(&full) {
                // where the list does not say which `cd` ran, the shell may be in a folder the command never meant
                let hint: &[u8] = if certain {
                    b""
                } else {
                    b" (the shell may be there when this runs: which cd ran is not certain. Name the file by its full path, \
                      or join the steps with && on one line)"
                };
                return cat(&[
                    b"a ",
                    what.as_bytes(),
                    b" writes to ",
                    t,
                    b" after the command changed folder to ",
                    dir,
                    b", outside the workspace",
                    hint,
                ]);
            }
        }
        Vec::new()
    }

    /// Refuses a write whose cleaned path `full` lies in a kept folder, as it is named or with the links of its folder
    /// followed (the file itself may not exist yet).
    fn kept_target(&self, full: &[u8], t: &[u8], what: &str) -> Vec<u8> {
        if self.kept.is_empty() {
            return Vec::new();
        }
        let real = gopath::join(&[&self.real(&gopath::dir(full)), &gopath::base(full)]);
        // the file's own name may be a link into the folder
        let target = gopath::eval_symlinks(full).unwrap_or_else(|_| real.clone());
        if self.kept.iter().any(|k| within(k, full) || within(k, &real) || within(k, &target)) {
            return cat(&[
                b"a ",
                what.as_bytes(),
                b" writes to ",
                t,
                b", in the folder of the saved sessions (a saved conversation can be read, never changed or added)",
            ]);
        }
        Vec::new()
    }

    /// Whether a cleaned path is outside the workspace (as it is named and with its links followed).
    fn outside_root(&self, p: &[u8]) -> bool {
        !within(&self.root, p) && !within(&self.real(&self.root), p)
    }

    /// fsutil.go's realRoot, for any folder: where it is with its links followed, or as given when that fails.
    fn real(&self, dir: &[u8]) -> Vec<u8> {
        let mut links = self.links.borrow_mut();
        if let Some(real) = links.get(dir) {
            return real.clone();
        }
        let real = gopath::eval_symlinks(dir).unwrap_or_else(|_| dir.to_vec());
        links.insert(dir.to_vec(), real.clone());
        real
    }
}

impl Checker {
    fn new(root: &[u8], privileged: bool) -> Checker {
        let start = Folder { dir: Some(root.to_vec()), until: usize::MAX };
        Checker {
            root: root.to_vec(),
            depth: 0,
            privileged,
            place: RefCell::new(Place { folders: vec![start], at: 0, subshell_end: usize::MAX, sure: None, changed: None }),
            cdpath: false,
            stdin: no_text(),
            start: Some(root.to_vec()).filter(|r| !r.is_empty()),
            left: Rc::new(Cell::new(MAX_CHECKED)),
            links: RefCell::default(),
            kept: Rc::from([]),
            access: None,
            extglob: Rc::default(),
        }
    }
}

/// Whether a command may switch bash's extended patterns on, in the shell itself or in one it starts (`shopt -s extglob`,
/// `bash -O extglob`, `BASHOPTS=extglob`), also where a part of that is made at run time.
fn may_switch_extglob(cmd: &Command) -> bool {
    let words = || cmd.assigns.iter().chain(&cmd.words);
    let switch = |t: &[u8]| base_name(t) == b"shopt" || starts(t, "BASHOPTS=") || starts(t, "-") && !starts(t, "--") && t.contains(&b'O');
    let made = |w: &Word| w.text.iter().any(|c| [DYN, b'*', b'?', b'[', b'{'].contains(c));
    words().any(|w| contains(&w.text, b"extglob")) || words().any(|w| switch(&w.text)) && words().any(made)
}

/// Whether nothing in a list of commands can move the shell or change what `cd` does except a `cd` the list shows:
/// no text run in the shell itself (`eval`, `source`, a trap, a `mapfile` callback), no `pushd` or `popd`, no shell
/// option or builtin switched, no word that is not a plain name, and no mention of PWD.
fn plain_list(cmds: &[Command], src: &[u8]) -> bool {
    const NOT_PLAIN: &[&[u8]] = &[
        b"eval",
        b"source",
        b".",
        b"trap",
        b"alias",
        b"unalias",
        b"shopt",
        b"set",
        b"enable",
        b"builtin",
        b"command",
        b"pushd",
        b"popd",
        b"exec",
        b"mapfile",
        b"readarray",
        b"fc",
        b"bind",
        b"complete",
        b"declare",
        b"typeset",
        b"local",
        b"unset",
    ];
    !contains(src, b"PWD")
        && cmds.iter().all(|c| {
            c.data || c.func_name.is_empty() && c.words.first().is_none_or(|w| !w.dynamic() && !NOT_PLAIN.contains(&base_name(&w.text)))
        })
}

/// What a subshell or a compound command prints (`(a; b) | sh`): what each of its commands prints, each alone and all
/// in a row (`{ printf su; printf 'do x'; } | sh`). A command inside it that prints nothing the command line shows adds
/// nothing, so this is a lower bound, for refusing only. With more texts than [`MAX_GROUP_TEXTS`] (a group can hold
/// groups, and each level can double them) or more bytes than [`MAX_GROUP_BYTES`], what it prints counts as made at run
/// time.
fn group_text(printed: &[Texts]) -> Vec<Vec<u8>> {
    let mut seen: HashSet<&[u8]> = HashSet::new();
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut bytes = 0;
    for text in printed.iter().flat_map(|p| p.iter()) {
        if seen.insert(text) {
            bytes += text.len();
            if out.len() >= MAX_GROUP_TEXTS || bytes > MAX_GROUP_BYTES {
                return vec![vec![DYN]];
            }
            out.push(text.clone());
        }
    }
    if printed.iter().filter(|p| !p.is_empty()).count() > 1 {
        let all: usize = printed.iter().filter_map(|p| p.first().max(p.last())).map(Vec::len).sum();
        if bytes + 2 * all > MAX_GROUP_BYTES {
            return vec![vec![DYN]];
        }
        for pick in [<[Vec<u8>]>::first, <[Vec<u8>]>::last] {
            let row: Vec<u8> = printed.iter().filter_map(|p| pick(p)).flatten().copied().collect();
            if !out.contains(&row) {
                out.push(row);
            }
        }
    }
    out
}

const MAX_GROUP_TEXTS: usize = 64;
const MAX_GROUP_BYTES: usize = 1 << 20;

/// Standard input named as a file.
fn is_stdin_path(t: &[u8]) -> bool {
    matches!(t, b"/dev/stdin" | b"/dev/fd/0" | b"/proc/self/fd/0")
}

fn replace_bytes(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if !from.is_empty() && hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

/// The mark `xargs -I MARK` (`-i`, `--replace`) replaces in its command, when it is given one.
fn xargs_replace(spec: &WrapSpec, args: &[Word]) -> Option<Vec<u8>> {
    let mut i = 0;
    while i < args.len() {
        let t = &args[i].text;
        if !starts(t, "-") || t == b"--" || t.len() < 2 {
            return None;
        }
        if t == b"--replace" {
            return Some(s("{}"));
        }
        if let Some(mark) = t.strip_prefix(b"--replace=") {
            return Some(mark.to_vec());
        }
        if starts(t, "--") {
            // a long option whose value is the next word
            if spec.long.iter().any(|l| t[2..] == *l.as_bytes()) {
                i += 1;
            }
            i += 1;
            continue;
        }
        // short options, alone or in a row (-0I%): the first that takes a value ends the word
        for (j, &c) in t.iter().enumerate().skip(1) {
            let value = &t[j + 1..];
            match c {
                b'I' if value.is_empty() => return args.get(i + 1).map(|w| w.text.clone()),
                b'I' => return Some(value.to_vec()),
                b'i' if value.is_empty() => return Some(s("{}")),
                b'i' => return Some(value.to_vec()),
                _ if spec.short.contains(&c) => {
                    if value.is_empty() {
                        i += 1;
                    }
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// What a command prints, where its own words show it: `echo` and `printf` with their arguments, and a `cat` or `tee`
/// that only passes on its here-documents and here-strings or what it reads itself (`piped`). Parts made at run time stay
/// marked. A text with backslash escapes comes as written and as `echo -e`, a POSIX `echo` or `printf` would print it,
/// since which one runs is not known here. Empty for anything else: what a program prints is not known (`cat file | sh`
/// is as unseen as `sh file`, and so is a text that went through `sed` or `base64 -d`).
fn printed_text(cmd: &Command, piped: &Texts) -> Texts {
    // behind the wrappers that run a command as it is given (`env echo`, `nice printf`)
    let mut ws = cmd.words.clone();
    for _ in 0..8 {
        let Some(first) = ws.first() else { break };
        let prog = lossy(base_name(&first.text));
        let Some(spec) = wrapper(&prog).filter(|_| !matches!(prog.as_str(), "xargs" | "watch" | "parallel" | "script")) else { break };
        ws = unwrap(&prog, &spec, &ws[1..]).rest;
    }
    let Some((first, mut args)) = ws.split_first() else { return no_text() };
    let text = match base_name(&first.text) {
        b"echo" => {
            while args.first().is_some_and(|a| a.text.len() > 1 && a.text[0] == b'-' && a.text[1..].iter().all(|c| b"neE".contains(c))) {
                args = &args[1..];
            }
            // with its line break, so that what the next command prints starts a line of its own
            cat(&[&joined(args, b" "), b"\n"])
        }
        // no other reading: `printf` decodes its format and what `%b` takes, and nothing else
        b"printf" => return Rc::new(vec![printf_text(args)]),
        prog @ (b"cat" | b"tee") if prog == b"tee" || args.iter().all(|a| starts(&a.text, "-")) => {
            let mut here = cmd.redirects.iter().filter(|r| r.op == "<<<").map(|r| cat(&[&r.target.text, b"\n"])).peekable();
            if cmd.heredocs.is_empty() && here.peek().is_none() {
                return Rc::clone(piped);
            }
            return Rc::new(cmd.heredocs.iter().cloned().chain(here).chain(piped.iter().cloned()).collect());
        }
        _ => return no_text(),
    };
    let mut out = vec![unescape(&text, false), unescape(&text, true), text];
    out.dedup();
    Rc::new(out)
}

/// `printf FORMAT ARGUMENTS` as text: each conversion takes the next argument as it is, and the format is used again
/// while arguments are left.
fn printf_text(args: &[Word]) -> Vec<u8> {
    let mut args = args;
    if args.first().is_some_and(|a| a.text == b"--") {
        args = &args[1..];
    }
    let Some((format, mut rest)) = args.split_first() else { return Vec::new() };
    if format.text == b"-v" {
        return Vec::new(); // into a variable: nothing is printed
    }
    let f = &format.text;
    let mut out = Vec::new();
    loop {
        let before = rest.len();
        let mut i = 0;
        while i < f.len() {
            let plain = f[i..].iter().take_while(|c| **c != b'%').count();
            if plain > 0 {
                out.extend(unescape(&f[i..i + plain], false));
                i += plain;
                continue;
            }
            i += 1;
            if f.get(i) == Some(&b'%') {
                out.push(b'%');
                i += 1;
                continue;
            }
            let plain = i;
            while f.get(i).is_some_and(|c| b"-+ #0123456789.*".contains(c)) {
                i += 1;
            }
            let conversion = f.get(i).copied();
            i += 1;
            if let Some((a, r)) = rest.split_first() {
                rest = r;
                match conversion {
                    Some(b's' | b'd' | b'i' | b'u') if i == plain + 1 => out.extend_from_slice(&a.text),
                    Some(b'b') if i == plain + 1 => out.extend(unescape(&a.text, a.text.windows(2).any(|w| w == br"\0"))),
                    Some(b'c') if i == plain + 1 => out.extend(a.text.first()),
                    // cut, padded or rewritten (%.2s, %5s, %q, %x): not worked out here
                    _ => out.push(DYN),
                }
            }
        }
        if rest.is_empty() || rest.len() == before || out.len() > 1 << 16 {
            return out;
        }
    }
}

/// The backslash escapes `echo -e`, a POSIX `echo` and `printf` share, decoded; `echo_octal`: an octal byte is written
/// `\0NNN` (echo) instead of `\NNN` (printf). Anything else stays as it is.
fn unescape(text: &[u8], echo_octal: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        let Some(&n) = text.get(i + 1).filter(|_| c == b'\\') else {
            out.push(c);
            i += 1;
            continue;
        };
        i += 2;
        let number = |i: &mut usize, radix: u32, max: usize| {
            let (mut v, mut k) = (0u32, 0);
            while k < max {
                let Some(d) = text.get(*i).and_then(|&x| (x as char).to_digit(radix)) else { break };
                v = v * radix + d;
                *i += 1;
                k += 1;
            }
            (v, k)
        };
        match n {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'e' | b'E' => out.push(27),
            b'f' => out.push(12),
            b'v' => out.push(11),
            b'\\' => out.push(b'\\'),
            b'c' => return out, // nothing more is printed
            b'x' => match number(&mut i, 16, 2) {
                (_, 0) => out.extend_from_slice(b"\\x"),
                (v, _) => out.push(v as u8),
            },
            b'u' | b'U' => match number(&mut i, 16, if n == b'u' { 4 } else { 8 }) {
                (_, 0) => out.extend_from_slice(&[b'\\', n]),
                (v, _) => out.extend_from_slice(char::from_u32(v).unwrap_or('\u{FFFD}').encode_utf8(&mut [0; 4]).as_bytes()),
            },
            b'0' if echo_octal => out.push(number(&mut i, 8, 3).0 as u8),
            b'0'..=b'7' if !echo_octal => {
                i -= 1;
                out.push(number(&mut i, 8, 3).0 as u8);
            }
            _ => out.extend_from_slice(&[b'\\', n]),
        }
    }
    out
}

/// fsutil.go's within.
fn within(root: &[u8], p: &[u8]) -> bool {
    match gopath::rel(root, p) {
        Ok(r) => r != b".." && !r.starts_with(b"../"),
        Err(_) => false,
    }
}

/// Whether args hold the short option letter (alone or in a cluster such as -rf) or one of the long options (also as
/// --name=value). Go passes the byte 0 for "no short option", and a word holding a run-time part (byte 0) after its first
/// byte then matches: kept.
fn has_flag(args: &[Word], short: u8, long: &[&str]) -> bool {
    for a in args {
        let t = &a.text;
        if t == b"--" {
            return false;
        }
        if starts(t, "--") {
            for l in long {
                if t == l.as_bytes() || t.len() > l.len() && t.starts_with(l.as_bytes()) && t[l.len()] == b'=' {
                    return true;
                }
            }
            continue;
        }
        if starts(t, "-") && t.len() > 1 && t.iter().position(|&c| c == short).is_some_and(|i| i > 0) {
            return true;
        }
    }
    false
}

/// What a wrapper's arguments come to.
struct Unwrapped {
    /// the command it would run
    rest: Vec<Word>,
    /// command strings it takes directly (env -S)
    scripts: Vec<Word>,
    /// it only looks a command up without running it (command -v)
    no_exec: bool,
    /// it starts the command in another folder
    moved: bool,
    /// an option's name is made at run time (`nice -$o 5 sudo x`): whether it takes a value, and so which word is the
    /// command, is not known
    unsure: bool,
}

/// Strips a wrapper's own options (and env assignments).
fn unwrap(prog: &str, spec: &WrapSpec, args: &[Word]) -> Unwrapped {
    let mut scripts = Vec::new();
    // env -C and --chdir, sudo's and run0's -D and --chdir, and chroot start the command in another folder
    let chdir = |short: u8| matches!((prog, short), ("env", b'C') | ("sudo" | "run0", b'D'));
    let mut moved = prog == "chroot";
    let mut unsure = false;
    let mut i = 0;
    while i < args.len() {
        let t = &args[i].text;
        if t == b"--" {
            i += 1;
            break;
        } else if starts(t, "--") && t.len() > 2 {
            let mut name = &t[2..];
            let mut has_eq = false;
            if let Some(j) = name.iter().position(|&c| c == b'=') {
                name = &name[..j];
                has_eq = true;
            }
            moved |= name == b"chdir" && spec.long.contains(&"chdir");
            unsure |= name.contains(&DYN);
            i += 1;
            for l in spec.long {
                if l.as_bytes() == name && !has_eq && i < args.len() {
                    if name == b"split-string" {
                        scripts.push(args[i].clone());
                    }
                    i += 1;
                    break;
                }
            }
            if has_eq && name == b"split-string" {
                let eq = t.iter().position(|&c| c == b'=').unwrap_or(0);
                scripts.push(Word { text: t[eq + 1..].to_vec(), ..Word::default() });
            }
        } else if starts(t, "-") && t.len() > 1 {
            let mut consumed = false;
            let mut j = 1;
            while j < t.len() && !consumed {
                if prog == "command" && (t[j] == b'v' || t[j] == b'V') {
                    return Unwrapped { rest: Vec::new(), scripts: Vec::new(), no_exec: true, moved: false, unsure: false };
                }
                unsure |= t[j] == DYN;
                if spec.short.contains(&t[j]) {
                    consumed = true;
                    moved |= chdir(t[j]);
                    if j == t.len() - 1 {
                        if i + 1 < args.len() {
                            if prog == "env" && t[j] == b'S' {
                                scripts.push(args[i + 1].clone());
                            }
                            i += 1;
                        }
                    } else if prog == "env" && t[j] == b'S' {
                        scripts.push(Word { text: t[j + 1..].to_vec(), ..Word::default() });
                    }
                }
                j += 1;
            }
            i += 1;
        } else if spec.assigns && t.contains(&b'=') && !starts(t, "=") {
            i += 1;
        } else {
            break;
        }
    }
    let i = (i + spec.positional).min(args.len());
    Unwrapped { rest: args[i..].to_vec(), scripts, no_exec: false, moved, unsure }
}

/// The script of a "-c" style invocation.
fn find_dash_c(args: &[Word], anywhere: bool) -> Option<Vec<u8>> {
    let mut seen_c = false;
    let mut i = 0;
    while i < args.len() {
        let t = &args[i].text;
        if t == b"--command" || starts(t, "--command=") {
            if let Some(rest) = t.strip_prefix(b"--command=") {
                return Some(rest.to_vec());
            }
            seen_c = true;
            i += 1;
            continue;
        }
        if starts(t, "-") && !starts(t, "--") && t.len() > 1 {
            if t[1..].contains(&b'c') {
                seen_c = true;
            }
            if matches!(t.as_slice(), b"-o" | b"+o" | b"-O" | b"+O") {
                i += 1;
            }
            i += 1;
            continue;
        }
        if seen_c {
            return Some(t.clone());
        }
        if !anywhere {
            return None;
        }
        i += 1;
    }
    None
}

fn risky_inline(code: &[u8]) -> Option<&'static str> {
    let lc = to_lower_bytes(code);
    for t in INLINE_RISK_TOKENS {
        if lc.contains(t) {
            return Some(t.trim());
        }
    }
    if RM_WORD.is_match(&lc) {
        return Some("rm");
    }
    None
}

fn git_risk(args: &[Word]) -> Vec<u8> {
    let mut i = 0;
    while i < args.len() {
        let t = &args[i].text;
        if !starts(t, "-") {
            break;
        }
        match t.as_slice() {
            b"-C" | b"--git-dir" | b"--work-tree" | b"--namespace" | b"--super-prefix" | b"--config-env" => i += 1,
            b"-c" => {
                if i + 1 < args.len() {
                    let kv = &args[i + 1].text;
                    if to_lower_bytes(kv).starts_with("alias.") && contains(kv, b"=!") {
                        return s("a git alias is defined to run a shell command");
                    }
                }
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    if i >= args.len() {
        return Vec::new();
    }
    if args[i].dynamic() {
        return s("the git subcommand is built at run time, so it cannot be checked");
    }
    let (sub, rest) = (args[i].text.as_slice(), &args[i + 1..]);
    let first_positional: &[u8] = rest.iter().find(|a| !starts(&a.text, "-")).map_or(b"", |a| a.text.as_slice());
    let long = |names: &[&str]| has_flag(rest, 0, names);
    match sub {
        b"reset" if long(&["--hard"]) => s("git reset --hard discards uncommitted work"),
        b"clean" if !has_flag(rest, b'n', &["--dry-run"]) => s("git clean deletes untracked files"),
        b"push" => {
            if has_flag(rest, b'f', &["--force", "--force-with-lease", "--force-if-includes", "--delete", "--mirror", "--prune"])
                || has_flag(rest, b'd', &[])
            {
                return s("git push with force or delete rewrites or removes remote history");
            }
            for a in rest {
                if !starts(&a.text, "-") && (starts(&a.text, "+") || starts(&a.text, ":")) {
                    return s("git push with a forcing or deleting refspec rewrites or removes remote history");
                }
            }
            Vec::new()
        }
        b"checkout" => {
            if has_flag(rest, b'f', &["--force"]) || long(&["--"]) || first_positional == b"." || rest.iter().any(|a| a.text == b"--") {
                return s("git checkout would discard working-tree changes");
            }
            Vec::new()
        }
        b"restore" if !(long(&["--staged"]) && !long(&["--worktree"]) && !has_flag(rest, b'W', &[])) => {
            s("git restore would discard working-tree changes")
        }
        b"switch" if has_flag(rest, b'f', &["--force", "--discard-changes"]) => s("git switch would discard working-tree changes"),
        b"branch" if has_flag(rest, b'D', &[]) || has_flag(rest, b'd', &[]) && has_flag(rest, b'f', &["--force"]) => {
            s("git branch -D deletes a branch regardless of its merge state")
        }
        b"stash" if first_positional == b"drop" || first_positional == b"clear" => s("git stash drop/clear destroys saved work"),
        b"reflog" if first_positional == b"expire" || first_positional == b"delete" => {
            s("git reflog expire/delete destroys recovery history")
        }
        b"gc" if rest.iter().any(|a| starts(&a.text, "--prune=") && a.text != b"--prune=never") => {
            s("git gc --prune discards unreachable objects")
        }
        b"prune" | b"filter-branch" | b"filter-repo" => cat(&[b"git ", sub, b" rewrites or destroys history"]),
        b"update-ref" if has_flag(rest, b'd', &[]) => s("git update-ref -d deletes a ref"),
        b"rm" if !long(&["--cached"]) => s("git rm deletes files from the working tree"),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{check_destructive, check_privileged, write_targets};
    use crate::gotext::to_lower;

    /// A workspace that exists on no machine, so nothing of the machine decides an answer.
    const WS: &str = "/nonexistent-sarina-test/ws";

    fn privileged(c: &str) -> String {
        String::from_utf8_lossy(&check_privileged(c.as_bytes()).reason).into_owned()
    }

    fn destructive(c: &str) -> String {
        String::from_utf8_lossy(&check_destructive(c.as_bytes(), WS.as_bytes()).reason).into_owned()
    }

    /// `time` with its options, and `coproc` with a name, hide no command: what bash would run is refused as its plain
    /// form is, and by both guards.
    #[test]
    fn time_options_and_coproc_names_do_not_hide_the_command() {
        let plain = privileged("sudo x");
        assert!(plain.starts_with("sudo runs a command with root's"), "{plain}");
        for c in [
            "time -p sudo x",
            "time -- sudo x",
            "time -p -- sudo x",
            "! time -p sudo x",
            "if time -p sudo x; then :; fi",
            "true && time -p sudo x",
            "time -p { sudo x; }",
            "time -p for i in 1; do sudo x; done",
            // not bash's own options: a shell without the reserved word runs the time program with them
            "time -f %e sudo x",
            "time -p -o out sudo x",
            "time \"-p\" sudo x",
            "sh -c 'time -v sudo x'",
            "coproc N { sudo x; }",
            "coproc N if sudo x; then :; fi",
            "coproc N while sudo x; do :; done",
            "coproc N (sudo x)",
            "coproc sudo x",
            "coproc { sudo if; }",
        ] {
            assert_eq!(privileged(c), plain, "{c}");
        }
        assert_eq!(destructive("time -p rm -rf build"), destructive("rm -rf build"));
        assert_eq!(destructive("time -p rm -rf build"), "rm removes files");
        assert_eq!(destructive("coproc W { rm -rf build; }"), "rm removes files");
        for c in
            ["time -p ls", "time ls -p", "time -- ls", "echo \"time -p\"", "echo time -p sudo", "coproc ls -l", "coproc N { ls; }", "time"]
        {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// A name that is only known at run time may be a whole command (`x='sudo id'`): what follows it hides nothing.
    #[test]
    fn a_name_made_at_run_time_stays_one() {
        for c in [
            "$x",
            "$x\\\\",
            "$x\\\\a",
            "$x$'\\u'",
            "$x$'\\x'",
            "$x$'\\U'",
            "$x/",
            "a\\\\$x",
            "eval \"$(a)\"\\\\",
            "bash -c \"$(a)\"\\\\",
            "bash -c \"$x\\\\\"",
            "bash -c 'eval \"$1\"\\' x 'sudo id'",
        ] {
            assert!(privileged(c).starts_with("the command name is built at run time"), "{c}: {}", privileged(c));
            assert!(destructive(c).starts_with("the command name is built at run time"), "{c}: {}", destructive(c));
        }
        assert_eq!(privileged("$HOME/bin/tool; $D/a/b"), "");
        assert_eq!(privileged("'C:\\tools\\sudo.exe' x"), privileged("sudo x"));
    }

    /// A shell or an interpreter that reads its program from standard input is checked on the text the command line
    /// shows: a here-string, standard input named as the script, a pipe from `echo`, `printf` or a passing `cat`.
    #[test]
    fn a_program_fed_on_standard_input_is_checked() {
        let plain = privileged("sudo x");
        for c in [
            "bash <<< 'sudo x'",
            "bash -s <<< 'sudo x'",
            "bash - <<< 'sudo x'",
            "bash /dev/stdin <<< 'sudo x'",
            "sh /proc/self/fd/0 <<< 'sudo x'",
            "env FOO=1 nice bash <<< 'sudo x'",
            "source /dev/stdin <<< 'sudo x'",
            ". /dev/stdin <<'E'\nsudo x\nE",
            "bash <<< $'sudo\\x20x'",
            "echo 'sudo x' | sh",
            "echo sudo x | bash -s",
            "echo 'sudo x' |& sh",
            "echo -n 'sudo x' | sh",
            "/bin/echo 'sudo x' | sh",
            "command echo 'sudo x' | sh",
            "echo 'ls; sudo x' | sh",
            "echo 'sudo x' | nohup sh",
            "printf '%s\\n' 'sudo x' | sh",
            "printf 'su%s x' do | sh",
            "printf '%s %s\\n' ls -l sudo x | sh",
            "echo -e 'su\\x64o x' | sh",
            "echo 'su\\0144o x' | sh",
            "printf 'su\\144o x' | sh",
            "cat <<'E' | sh\nsudo x\nE",
            "cat - <<< 'sudo x' | sh",
            "echo 'echo sudo x | sh' | sh",
            "echo sudo x | xargs env",
            "echo 'sudo x' | xargs -0 sh -c",
            "echo x | xargs sudo",
            "xargs nice <<< 'sudo x'",
            // the commands inside what reads the pipe read it too
            "echo 'sudo x' | (sh)",
            "echo 'sudo x' | { :; sh; }",
            "echo 'sudo x' | while true; do sh; done",
            "echo 'sudo x' | if true; then sh; fi",
            "echo 'sudo x' | echo $(sh)",
            "echo 'sudo x' | sh -c 'sh'",
            "echo 'sudo x' | sh -c 'cat | sh'",
            "echo 'sudo x' | eval sh",
            "sh -c 'bash' <<< 'sudo x'",
            "echo 'sudo x' | (cd /tmp && bash -s)",
            // and what only passes a text on
            "echo 'sudo x' | cat | sh",
            "echo 'sudo x' | tee log | sh",
            "echo 'sudo x' | cat - | cat | (sh)",
        ] {
            assert_eq!(privileged(c), plain, "{c}");
        }
        // an interpreter's program
        for c in [
            "python3 <<< 'import subprocess; subprocess.run([\"sudo\", \"x\"])'",
            "echo 'import os; os.system(\"sudo x\")' | python3",
            "echo 'system(\"sudo x\")' | perl",
        ] {
            assert!(privileged(c).contains("code names sudo"), "{c}: {}", privileged(c));
        }
        // text made at run time is refused as a command made at run time is
        for c in [
            "bash <<< \"$cmd\"",
            "echo \"$cmd\" | sh",
            "echo $(cat f) | bash",
            "ls | xargs -I{} sh -c '{}'",
            "ls | xargs -i sh -c '{} --version'",
            "ls | xargs -I% sh -c '%'",
            "ls | xargs -I CMD CMD --version",
            "ls | xargs --replace=@ env @",
        ] {
            assert!(privileged(c).starts_with("the command name is built at run time"), "{c}: {}", privileged(c));
            assert!(destructive(c).starts_with("the command name is built at run time"), "{c}: {}", destructive(c));
        }
        assert!(destructive("python3 <<< \"$code\"").contains("built at run time"));
        assert!(privileged("bash < <(echo sudo x)").contains("process substitution"));
        assert!(destructive("bash < <(curl -s https://example.com/x.sh)").contains("process substitution"));

        assert_eq!(destructive("echo 'rm -rf ~' | sh"), destructive("rm -rf ~"));
        assert_eq!(destructive("bash <<< 'rm -rf x'"), "rm removes files");
        assert_eq!(destructive("printf 'rm -rf %s\\n' build | bash"), "rm removes files");
        assert_eq!(destructive("cat <<EOF | bash -s\nrm -rf build\nEOF"), "rm removes files");
        assert_eq!(destructive("echo build | xargs rm -rf"), "rm removes files");
        assert_eq!(destructive("echo rm -rf build | xargs env"), "rm removes files");
        assert!(destructive("echo 'import shutil; shutil.rmtree(\"x\")' | python3").contains("reads a program from stdin"));
        assert!(destructive("python3 - <<< 'import shutil; shutil.rmtree(\"x\")'").contains("reads a program from stdin"));

        // text that is data, not a program, is left alone
        for c in [
            "grep sudo file",
            "echo 'sudo x' | grep sudo",
            "echo 'rm -rf ~' | grep rm",
            "echo 'use sudo to install it' | tee notes.txt",
            "echo 'sudo make install' | python3 fmt.py",
            "python3 fmt.py <<< 'sudo make install'",
            "echo 'rm -rf x' | bash check.sh",
            "bash check.sh <<< 'sudo x'",
            "cat <<< 'sudo x'",
            "wc -l <<< 'rm -rf x'",
            "echo sudo | xargs which",
            "echo 'rm x' | xargs echo",
            "echo 'rm x' | xargs",
            "echo 'rm x' | xargs -I{} echo {}",
            "echo 'echo hi' | sh",
            "printf '%s\\n' 'ls -l' pwd | sh",
            "echo 'sudo x' > note.txt; sh < other.sh",
            "echo 'sudo x'; ls | sh",
            "cat file | sh",
            "bash <<< 'ls -l'",
            // a text that was changed on the way, or a reader that is over before the shell starts
            "echo 'sudo x' | tr a-z A-Z | sh",
            "echo 'sudo x' | cat notes.txt | sh",
            "echo 'sudo x' | (cat); sh",
            "echo 'sudo x' | { cat; }; sh",
            "echo 'sudo x' | { cat; }\n{ sh; }",
            "echo 'sudo x' | cat\n(sh)",
            "echo 'sudo x' | grep x && sh",
            "echo 'sudo x' | (grep x | sh)",
            "sh -c 'ls | sh' <<< 'sudo x'",
        ] {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// A wrapper the table knows hides no command: what runs behind it gets its plain form's answer, also where the
    /// wrapper takes a command string for a shell.
    #[test]
    fn more_wrappers_and_their_command_strings() {
        let (sudo, rm) = (privileged("sudo x"), destructive("rm x"));
        for w in [
            "strace",
            "strace -f -o trace.log",
            "ltrace -e malloc",
            "taskset -c 0",
            "taskset 0x3",
            "chrt 1",
            "chrt -f 10",
            "setpriv --reuid 1000 --clear-groups",
            "setpriv --regid=100",
            "unshare -r",
            "unshare --net --map-root-user",
            "flock /tmp/lock",
            "flock -w 5 /tmp/lock",
            "watch",
            "watch -n 1",
            "watch -n1 X=1",
            "parallel",
            "parallel -j 4",
        ] {
            assert_eq!(privileged(&format!("{w} sudo x")), sudo, "{w}");
            assert_eq!(destructive(&format!("{w} rm x")), rm, "{w}");
            assert_eq!(privileged(&format!("{w} ls -l")), "", "{w}");
            assert_eq!(destructive(&format!("{w} ls -l")), "", "{w}");
        }
        for c in [
            "script -c 'sudo x'",
            "script -qc 'sudo x' /dev/null",
            "script --command 'ls; sudo x' out.log",
            "script --command='sudo x'",
            "flock /tmp/lock -c 'sudo x'",
            "flock -n /tmp/lock --command 'ls && sudo x'",
            "watch 'ls; sudo x'",
            "watch -n 5 \"sudo x\"",
            "parallel 'sudo x' ::: a b",
            "parallel sudo ::: a b",
            "parallel -j2 'echo {}; sudo x' ::: a",
            "echo a | parallel sudo",
        ] {
            assert_eq!(privileged(c), sudo, "{c}");
        }
        assert_eq!(destructive("script -c 'rm x'"), rm);
        assert_eq!(destructive("flock /tmp/lock -c 'rm x'"), rm);
        assert_eq!(destructive("watch 'rm x'"), rm);
        assert_eq!(destructive("parallel 'rm x' ::: a"), rm);
        assert_eq!(destructive("parallel rm ::: a b"), rm);
        for c in [
            "script -q session.log",
            "script -c 'make test' build.log",
            "flock /tmp/lock -c 'make'",
            "watch -n 2 'git status'",
            "watch df -h",
            "parallel gzip ::: a b",
            "parallel echo ::: sudo rm",
            "strace -p 1234",
            "taskset -p 1234",
        ] {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// A wrapper's option whose name is made at run time may take the next word for its value, so the command is not
    /// found. An option's value made at run time hides nothing.
    #[test]
    fn a_wrapper_option_made_at_run_time() {
        for c in [
            "nice -$o 5 sudo x",
            "o=n; nice -$o 5 sudo x",
            "timeout -${o} KILL 5 sudo x",
            "env --$o x sudo x",
            "nice -$(echo n) 5 rm -rf build",
        ] {
            assert!(privileged(c).contains("is built at run time, so the command it runs cannot be checked"), "{c}: {}", privileged(c));
            assert!(destructive(c).contains("is built at run time, so the command it runs cannot be checked"), "{c}: {}", destructive(c));
        }
        let plain = privileged("sudo x");
        for c in ["nice -n$n sudo x", "nice -n $n sudo x", "timeout --signal=$s 5 sudo x", "timeout -s $s $t sudo x", "env -u $v sudo x"] {
            assert_eq!(privileged(c), plain, "{c}");
        }
        for c in [
            "nice -n$n ls",
            "nice -n \"$n\" ls",
            "timeout --signal=$s 5 ls",
            "timeout $t ls",
            "xargs -P$(nproc) -n1 gzip",
            "env -u \"$v\" ls",
        ] {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// `xargs -I` in a row of options, a mark that is part of an option, and what it reads put in the mark's place.
    #[test]
    fn xargs_marks() {
        for c in ["ls | xargs -0I% sh -c '%'", "ls | xargs -0I% % x", "ls | xargs -rI@ env @", "ls | xargs -n1 -0i sh -c '{}'"] {
            assert!(privileged(c).starts_with("the command name is built at run time"), "{c}: {}", privileged(c));
            assert!(destructive(c).starts_with("the command name is built at run time"), "{c}: {}", destructive(c));
        }
        // the mark is a letter of an option: the command is still refused as it is written
        assert_eq!(destructive("xargs -I f git push -f"), destructive("git push -f"));
        assert_eq!(destructive("xargs -I r chmod -R 777 ."), destructive("chmod -R 777 ."));
        // the text xargs reads is on the command line: it is what stands in the mark's place
        assert_eq!(privileged("echo 'x; sudo y' | xargs -I{} sh -c 'echo {}'"), privileged("sudo y"));
        assert_eq!(privileged("printf 'a\\nsudo x\\n' | xargs -I% sh -c '%'"), privileged("sudo x"));
        assert_eq!(destructive("echo 'x; rm -rf y' | xargs -I{} bash -c 'echo {}'"), "rm removes files");
        for c in
            ["ls | xargs -0I% echo %", "ls | xargs -I{} sh -c 'echo {}'", "echo a | xargs -I{} sh -c 'echo {}'", "ls | xargs -0 -n1 echo"]
        {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// A subshell or a compound command that feeds a shell, a printing command behind a wrapper, and `printf`
    /// conversions that cut or pad their argument.
    #[test]
    fn what_a_group_or_a_wrapped_command_prints_is_checked() {
        let plain = privileged("sudo x");
        for c in [
            "(echo sudo x) | sh",
            "{ echo sudo x; } | sh",
            "{ echo ls; echo sudo x; } | bash -s",
            "(echo ls; echo 'sudo x') | sh",
            "if true; then echo sudo x; fi | sh",
            "for i in 1 2; do echo sudo x; done | sh",
            "while read l; do echo sudo x; done | sh",
            "{ printf 'sudo '; printf 'x\\n'; } | sh",
            "{ echo ls; } | { echo sudo x; } | sh",
            "(echo 'sudo x') | (sh)",
            "{ echo 'sudo x'; } | cat | sh",
            "echo 'sudo x' | (cat) | sh",
            "(echo sudo x) | xargs env",
            "env echo 'sudo x' | sh",
            "nice -n 5 echo 'sudo x' | sh",
            "env LC_ALL=C printf 'sudo x\\n' | sh",
            "stdbuf -o0 echo sudo x | sh",
            "printf '%c%s x\\n' sZZ udo | sh",
        ] {
            assert_eq!(privileged(c), plain, "{c}");
        }
        assert_eq!(destructive("(echo 'rm -rf build') | sh"), "rm removes files");
        assert_eq!(destructive("{ echo cd /; echo 'rm -rf build'; } | bash"), "rm removes files");
        assert_eq!(destructive("{ printf 'r'; printf 'm -rf build\\n'; } | sh"), "rm removes files");
        // a conversion that cuts or pads: what it prints is not worked out, so it counts as made at run time
        for c in ["printf '%.2s%s x\\n' suXX do | sh", "printf '%-4s x\\n' sudo | sh", "printf '%q x\\n' sudo | sh"] {
            assert!(privileged(c).starts_with("the command name is built at run time"), "{c}: {}", privileged(c));
        }
        for c in [
            "(echo ls) | sh",
            "{ echo ls; echo pwd; } | sh",
            "(echo 'sudo x'; echo 'rm y') | grep sudo",
            "{ echo 'sudo x'; } | tee notes.txt",
            "(echo sudo x); ls | sh",
            "(echo sudo x) | cat; sh < script.sh",
            "printf '%5d\\n' 3 | cat",
            "printf 'ls %s\\n' -l | sh",
            "env echo ls | sh",
        ] {
            assert_eq!(privileged(c), "", "{c}");
            assert_eq!(destructive(c), "", "{c}");
        }
    }

    /// A process substitution inside an unquoted `${...}` runs, and `time` with an option made at run time names no
    /// program the guards could look behind.
    #[test]
    fn a_process_substitution_in_an_expansion_and_a_run_time_option_of_time() {
        let plain = privileged("sudo x");
        assert_eq!(privileged("echo ${x:-<(sudo x)}"), plain);
        assert_eq!(privileged("echo ${x:->(sudo x)}"), plain);
        assert_eq!(privileged("cat <<E\n${x:-$(sudo x)}\nE"), plain);
        assert_eq!(destructive("echo ${x:-<(rm -rf build)}"), "rm removes files");
        assert_eq!(privileged("echo \"${x:-<(sudo x)}\""), "", "inside double quotes it is text");
        // the `)` of a case pattern does not end the substitution the case is in
        let unread = "the command could not be parsed safely (a case inside $(...) or <(...) cannot be checked)";
        for c in ["echo $(case x in x) sudo x;; esac)", "echo \"$(case x in x) sudo x;; esac)\"", "cat <(case x in x) sudo x;; esac)"] {
            assert_eq!(privileged(c), unread, "{c}");
            assert_eq!(destructive(c), unread, "{c}");
        }
        assert_eq!(privileged("case x in x) sudo x;; esac"), plain);
        assert_eq!(privileged("case x in x) echo a;; esac"), "");
        // bash 5.3 runs the command of `${ command; }` in the shell itself
        let unread = "the command could not be parsed safely (${ command; } runs a command where a parameter is expected)";
        for c in ["echo ${ sudo x; }", "echo \"${| sudo x; }\"", "echo ${x:-${\nsudo x\n}}", "cat <<E\n${ sudo x; }\nE"] {
            assert_eq!(privileged(c), unread, "{c}");
            assert_eq!(destructive(c), unread, "{c}");
        }
        for c in
            ["time -$o out sudo x", "o=o; time -$o out sudo x", "time -${o}p sudo x", "time -[fo] out sudo x", "time -{f,o} out sudo x"]
        {
            assert!(privileged(c).starts_with("the command name is built at run time"), "{c}: {}", privileged(c));
            assert!(destructive(c).starts_with("the command name is built at run time"), "{c}: {}", destructive(c));
        }
    }

    /// A relative redirection or `tee` target is judged from every folder a `cd` before it may have led to.
    #[test]
    fn relative_writes_follow_the_folder_the_command_changed_to() {
        // checked against /tmp, not against the workspace
        let why = destructive("cd /tmp && echo x > f");
        assert_eq!(why, "a redirection writes to f after the command changed folder to /tmp, outside the workspace");
        assert_eq!(
            destructive("cd /tmp && tee out < in"),
            "a tee writes to out after the command changed folder to /tmp, outside the workspace"
        );
        for c in [
            "cd .. && echo x > f",
            "cd /tmp; echo x > f",
            "cd /tmp\necho x > f",
            "cd -P /tmp && echo x > f",
            "cd -- /tmp && echo x > f",
            "builtin cd .. ; echo x > f",
            "command cd /tmp && echo x >> f",
            "cd /tmp || cd sub; echo x > f",
            "cd sub && cd ../.. && echo x > f",
            "pushd .. ; echo x > f",
            "pushd -n /tmp; echo x > f",
            "(cd /tmp && echo x > f)",
            "(cd /tmp; (echo x > f))",
            "x=$(cd /tmp && echo x > f)",
            "bash -c 'cd .. && echo x > f'",
            "cd /tmp && bash -c 'echo x > f'",
            "eval 'cd /tmp'; echo x > f",
            "{ cd /tmp; }; echo x > f",
            "if cd /tmp; then echo x > f; fi",
            "cd sub && echo x > ../../f",
        ] {
            assert!(destructive(c).contains(", outside the workspace"), "{c}: {}", destructive(c));
        }
        // a folder only known at run time: the stricter reading, the target cannot be checked
        for c in [
            "cd \"$D\" && echo x > f",
            "cd ~ && echo x >> .bashrc",
            "cd && echo x >> .bashrc",
            "cd - && echo x > f",
            "cd ~/src; make | tee build.log",
            "cd $(mktemp -d) && echo x > f",
            "cd bui* && echo x > f",
            "env -C /tmp tee f",
            "env --chdir=sub tee f",
            "CDPATH=/ cd tmp && echo x > f",
            "export CDPATH=/tmp; cd sub; echo x > f",
        ] {
            assert!(destructive(c).contains("only known at run time, so it cannot be checked"), "{c}: {}", destructive(c));
        }
        for c in [
            "echo x > f",
            "cd sub && echo x > f",
            "cd sub && make 2>&1 | tee build.log",
            "cd ./sub/deeper && echo x > f",
            "cd sub && echo x > /nonexistent-sarina-test/ws/f",
            "cd /tmp && echo x > /nonexistent-sarina-test/ws/f",
            "cd /nonexistent-sarina-test/ws/sub && echo x > f",
            "cd \"$D\" && echo x > /nonexistent-sarina-test/ws/f",
            "cd /tmp && ls > /dev/null",
            "cd .. > log",
            "cd sub && ls",
            "cd /tmp && ls",
            // a subshell's folder ends with it, and a `bash -c` takes none back
            "(cd /tmp && ls); echo x > f",
            "x=$(cd .. && pwd); echo \"$x\" > f",
            "bash -c 'cd /tmp && ls'; echo x > f",
            "pushd sub && make > log && popd && echo done > status",
            "echo x > f; cd /tmp",
            "echo 'cd /tmp' > note.txt",
            "env -C sub ls > log",
            "CDPATH=/tmp cd ./sub && echo x > f",
        ] {
            assert_eq!(destructive(c), "", "{c}");
        }
        // too many folders to follow: unknown from there on
        let many = "cd a; cd b; cd c; cd d; cd e; cd f; echo x > g";
        assert!(destructive(many).contains("only known at run time, so it cannot be checked"), "{}", destructive(many));
        // without a workspace nothing is judged, and the root folder holds every path
        assert!(!check_destructive(b"cd /tmp && echo x > f", b"").blocked);
        assert!(!check_destructive(b"cd \"$D\" && echo x > f", b"/").blocked);
    }

    /// Where `&&` says that each `cd` before a command ran, the command is judged from the one folder they lead to, so a
    /// step into a folder and back out is not taken for leaving the workspace. Anything the list does not say for
    /// certain is judged from every folder the shell may be in, as before.
    #[test]
    fn a_chain_of_cd_is_followed_where_the_list_says_each_one_ran() {
        for c in [
            "cd sub && make && cd .. && echo x > f",
            "cd sub && make -j4 2>&1 | tee build.log && cd .. && echo done > status",
            "cd sub && cd .. && cd sub && cd ../ && tee f",
            "cd sub/deeper && make && cd ../.. && echo x > f",
            "cd sub && echo x > ../f",
            "cd sub && time make && cd .. && echo x > f",
            "X=1 cd sub && cd .. && echo x > f",
            "cd sub && cd .. \\\n && echo x > f",
            "ls; cd sub && make && cd .. && echo x > f",
            "cd sub && bash -c 'cd .. && echo x > f'",
            "cd sub && bash -c 'echo x > f' && cd .. && echo x > f",
            "cd /nonexistent-sarina-test/ws/a/b && cd ../.. && echo x > f",
            "cd /tmp && cd /nonexistent-sarina-test/ws && echo x > f",
            "cd sub && ls > /dev/null && cd .. && echo x >> f",
        ] {
            assert_eq!(destructive(c), "", "{c}");
        }
        // certain, and outside: said without the hint
        assert_eq!(
            destructive("cd sub && cd ../.. && echo x > f"),
            "a redirection writes to f after the command changed folder to /nonexistent-sarina-test, outside the workspace"
        );
        assert_eq!(
            destructive("cd /tmp && echo x > f"),
            "a redirection writes to f after the command changed folder to /tmp, outside the workspace"
        );
        assert_eq!(
            destructive("cd sub && echo x > ../../f"),
            destructive("cd sub && cd ../.. && echo x > f")
                .replace(" f ", " ../../f ")
                .replace("/nonexistent-sarina-test,", "/nonexistent-sarina-test/ws/sub,")
        );
        // Not said for certain: a `cd` that may have failed or been skipped, or a list that is more than plain commands.
        // Each of these can write outside the workspace (when `sub` is missing, or the first step fails).
        for c in [
            "cd sub; make; cd ..; echo x > f",
            "cd sub\nmake\ncd ..\necho x > f",
            "cd sub || true && cd .. && echo x > f",
            "cd sub & cd .. && echo x > f",
            "! cd sub && cd .. && echo x > f",
            "coproc cd sub && cd .. && echo x > f",
            "(cd sub) && cd .. && echo x > f",
            "{ cd sub; } && cd .. && echo x > f",
            "ls | cd sub && cd .. && echo x > f",
            "cd sub | cat && cd .. && echo x > f",
            "if true; then cd sub && cd .. && cd .. && echo x > f; fi",
            "for i in 1 2; do cd sub && false && cd ..; cd .. && echo x > sub/f; done",
            "while read l; do case x in fi) ;; esac; cd .. && make && cd ws && echo x > f; done",
            "f() { cd ..; }; cd sub && f && cd .. && echo x > f",
            "[[ x && cd ]] && cd .. && echo x > ws/f",
            "/usr/bin/cd sub && cd .. && echo x > f",
            "cd sub x && cd .. && echo x > f",
            "eval 'cd sub' && cd .. && echo x > f",
            "trap 'cd /' DEBUG; cd sub && cd .. && echo x > f",
            "shopt -s cdable_vars; sub=/tmp; cd sub && cd .. && echo x > f",
            "set -P; cd sub && cd .. && echo x > f",
            "cd sub && echo $(cd /tmp) && cd .. && cd .. && echo x > ws/f",
            "cd sub && builtin cd .. && cd .. && echo x > ws/f",
            "cd sub && pushd .. && cd .. && echo x > ws/f",
            "cd sub && env -C .. tee f",
            "cd sub && cd -P .. && echo x > f",
            "cd \"$PWD/..\" && cd ws && echo x > f",
        ] {
            let why = destructive(c);
            assert!(why.contains("outside the workspace") || why.contains("cannot be checked"), "{c}: {why}");
        }
        // the hint says what to do
        let why = destructive("cd sub; make; cd ..; echo x > f");
        assert!(why.ends_with("or join the steps with && on one line)"), "{why}");
        let why = destructive("cd \"$D\" && echo x > f");
        assert!(why.ends_with("(name the file by its full path instead)"), "{why}");
    }

    /// Bash drops `name/..` from a path as text only when the folder that names exists; otherwise it follows the path
    /// through its links. A `cd` whose path mixes the two and names no folder that exists is not followed.
    #[test]
    fn a_path_through_a_link_and_back_is_not_taken_as_text() {
        let top = std::env::temp_dir().join(format!("sarina-destructive-dots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("ws/sub")).unwrap();
        std::fs::create_dir_all(top.join("outside/deep")).unwrap();
        std::fs::create_dir_all(top.join("outside/beside")).unwrap();
        std::os::unix::fs::symlink(top.join("outside/deep"), top.join("ws/link")).unwrap();
        let ws = top.join("ws");
        let check =
            |c: &str| String::from_utf8_lossy(&check_destructive(c.as_bytes(), ws.to_str().unwrap().as_bytes()).reason).into_owned();
        // ws/beside does not exist: bash goes to outside/beside
        assert!(check("cd link/../beside && echo x > f").contains("cannot be checked"), "{}", check("cd link/../beside && echo x > f"));
        assert!(check("cd link && cd ../beside && echo x > f").contains("outside the workspace"));
        assert!(check("cd link; cd ../beside; echo x > f").contains("outside the workspace"));
        assert!(check("cd link && cd -P .. && echo x > beside/f").contains("outside the workspace"));
        // ws/sub exists: the text is where bash goes
        assert_eq!(check("cd link/../sub && echo x > f"), "");
        assert_eq!(check("cd sub && cd ../sub && echo x > f"), "");
        assert_eq!(check("cd sub && cd .. && echo x > f"), "");
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A folder the command changes to is taken where it really is: a link inside the workspace that leads out of it.
    #[test]
    fn a_folder_reached_through_a_link_is_judged_where_it_is() {
        let top = std::env::temp_dir().join(format!("sarina-destructive-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("ws/sub")).unwrap();
        std::fs::create_dir_all(top.join("outside")).unwrap();
        std::os::unix::fs::symlink(top.join("outside"), top.join("ws/out-link")).unwrap();
        std::os::unix::fs::symlink(top.join("ws/sub"), top.join("ws/in-link")).unwrap();
        let ws = top.join("ws");
        let check =
            |c: &str| String::from_utf8_lossy(&check_destructive(c.as_bytes(), ws.to_str().unwrap().as_bytes()).reason).into_owned();
        assert!(check("cd out-link && echo x > f").ends_with(", outside the workspace"), "{}", check("cd out-link && echo x > f"));
        assert!(check("cd out-link && tee f").ends_with(", outside the workspace"));
        assert_eq!(check("cd in-link && echo x > f"), "");
        assert_eq!(check("cd sub && echo x > f"), "");
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A quote inside `${...}` does not end it early, and a bare `{` opens no level: the commands after it are seen.
    #[test]
    fn a_parameter_expansion_hides_no_command() {
        let plain = privileged("sudo x");
        for c in [
            "echo ${x:-\"}\"}\nsudo x\n#\"",
            "echo ${x:-'$('}; sudo x; echo ')'}",
            "echo ${x:-'`'}; sudo x; echo '`'}",
            "echo ${x:-{}; sudo x; echo }",
            "echo ${x:-$'}'}; sudo x",
            "echo ${x:-$'\\'}'}; sudo x",
            "echo \"${x:-\"}\"}\"; sudo x",
            "echo ${x:-${y:-'}'}}; sudo x",
        ] {
            assert_eq!(privileged(c), plain, "{c:?}");
        }
        // bash and sh read these differently (one of them runs the command in the middle): refused, not guessed at
        for c in ["echo \"${x:-'}\"; sudo x; echo \"'}\"", "echo \"${x:-$'}'}\"; sudo x", "cat <<E\n${x:-'}'}\nE\nsudo x"] {
            assert!(privileged(c).starts_with("the command could not be parsed safely"), "{c:?}: {}", privileged(c));
        }
        for c in [
            "echo ${x:-'}'}",
            "echo \"${x:-'a b'}\"",
            "echo \"${x:-\"}\"}\"",
            "echo ${x:-{}",
            "echo \"${name:-none}\" ${#list[@]} ${path%/*} ${v//\\'/}",
            "echo ${x:-'it''s'}",
        ] {
            assert_eq!(privileged(c), "", "{c:?}");
            assert_eq!(destructive(c), "", "{c:?}");
        }
    }

    /// A command on a line the parser once took for a here-document's or a comment's, or gave to another program.
    #[test]
    fn nothing_hides_behind_arithmetic_a_here_document_or_a_list() {
        for before in [
            "echo $((1 << 20))\n",
            "echo \"$((1 << 20))\"\n",
            "(( x = 1 << 20 ))\n",
            "echo $[1 << 20]\n",
            "a[1<<2]=3\n",
            "echo ${x:1<<2}\n",
            "cat <<E\n$((1 << 20))\nE\n",
            "cat <<E\nx\nE\r\nE\n",
            "cat <<-E\n\tx\n\tE\n",
            "a=(b)#; ",
            "echo \r#; ",
            "f ( ) { :; }; ",
            "for x do ",
            "echo >&-; >&-",
            "echo $((",
            "coproc time ",
        ] {
            let end = if before.ends_with("$((") { "); :)" } else { "" };
            assert_ne!(privileged(&format!("{before}sudo id{end}")), "", "{before:?}");
            assert_ne!(destructive(&format!("{before}rm -rf /{end}")), "", "{before:?}");
        }
        // commands inside one another without end: refused, not a crash
        assert_ne!(destructive(&"find . -exec ".repeat(20_000)), "");
        // what a shell reads from a here-document is what it is given: `\$` is a `$` there
        assert_ne!(privileged("bash <<E\n\\$(sudo id)\nE"), "");
        assert_ne!(privileged("bash <<-E\n\tsudo id\n\tE"), "");
    }

    /// Lines whose `sudo` bash runs, and the parser once did not list, or listed as another word.
    #[test]
    fn nothing_hides_in_a_pattern_an_index_or_a_text_for_a_shell() {
        let hidden = [
            // a process in an extended pattern, and a quoted start of an expansion there
            "shopt -s extglob\necho @(<(sudo id))",
            "shopt -s extglob\nls !(<(sudo id))",
            "shopt -s extglob\ncase a in @(<(sudo id))) ;; esac",
            "shopt -s extglob\nx=@(<(sudo id))",
            "shopt -s extglob\necho @(a|>(sudo id))",
            "bash -O extglob -c 'echo @(<(sudo id))'",
            "shopt -s extglob; eval 'echo @(<(sudo id))'",
            "shopt -s extglob\necho @('${x:-'$(sudo id))",
            "shopt -s extglob\nls !(a|'${'$(sudo id))",
            "shopt -s extglob\necho @('`'$(sudo id))",
            // the pattern finds the program
            "shopt -s extglob\n/usr/bin/@(sudo) id",
            "shopt -s extglob\n/usr/bin/sud@(o) id",
            "shopt -s extglob\ncd /usr/bin; ./@(sudo) id",
            "shopt -s extglob\ncd /usr/bin\n+(sudo) id",
            "shopt -s extglob\ncd /usr/bin\nenv @(sudo|y) id",
            "bash -O extglob -c '/usr/bin/@(sudo) id'",
            // the same where it is read as a subshell or as a function without extglob, wherever that is switched on
            "shopt -s extglob\ncd /usr/bin\n!(x) id",
            "shopt -s extglob\ncd /usr/bin\nif !(x) id; then :; fi",
            "shopt -s extglob\ncd /usr/bin\ntime !(x) id",
            "shopt -s extglob\ncd /usr/bin\necho $(!(x) id)",
            "shopt -s extglob\ncd /usr/bin\nsud!() id",
            // where no reserved word and no function can stand, and with a joined line in it
            "shopt -s extglob\ncd /usr/bin\na=1 !(x) id",
            "shopt -s extglob\ncd /usr/bin\na=1 sudo@() id",
            "shopt -s extglob\ncd /usr/bin\na=(1) sudo?() id",
            "shopt -s extglob\ncd /usr/bin\n>f !(x) id",
            "shopt -s extglob\ncd /usr/bin\ncoproc sudo@() id",
            "shopt -s extglob\ncd /usr/bin\nsudo@\\\n() id",
            "shopt -s extglob\ncd /usr/bin\na=1 !\\\n(x) id",
            // found by nothing it stays as it is written, and the shell that is given it runs it as a subshell
            "shopt -s extglob\nbash -c !(sudo\\ id)",
            "shopt -s extglob\necho !(sudo\\ id) | bash",
            "cd /usr/bin; f() { eval '!(x) id'; }; shopt -s extglob; f",
            "bash -O extglob -c 'cd /usr/bin; !(x) id'",
            "o=extglob; bash -O $o -c 'cd /usr/bin; !(x) id'",
            "bash -c 'cd /usr/bin\n!(x) id' -O; shopt -s ext\"\"glob",
            "BASHOPTS=extglob bash -c 'cd /usr/bin; !(x) id'",
            "export BASHOPTS=$x; bash -c 'cd /usr/bin; !(x) id'",
            "env shopt -s \"$o\"; !(x) id",
            "bash <<'E'\nshopt -s extglob\ncd /usr/bin\n!(x) id\nE",
            // in the index of a list
            "a=([${x-<(sudo id)}]=1)",
            "a+=([${x:-<(sudo id)}]=1)",
            "declare a=([${x:=<(sudo id)}]=1)",
            "x=1; a=([${x:+>(sudo id)}]=1)",
            "a=([\"${x-<(sudo id)}\"]=1)",
            // without extglob bash gives up on the list and goes on with the next line
            "m=(!(\nsudo id\n))",
            "files=(*.c !(x).h\nsudo id\n)",
            "m=(@(a)\nsudo id\n)",
            "m=(!(a)) <<'E'\nsudo id\nE",
            "m=(!(a)); x='\nsudo id\n'",
            // bash joins the lines of a `...` before it reads it, and those of a number's text before it takes its quotes for text
            "echo `su'\\\n'do id`",
            "echo \"`su'\\\n'do id`\"",
            "echo ${x-`su'\\\n'do id`}",
            "echo `echo \\`su'\\\\\n'do id\\``",
            "eval 'echo `su'\\''\\\n'\\''do id`'",
            "echo $(('$(su'\\\n'do id)'))",
            "(('a[$(su'\\\n'do id)]=1'))",
            "echo ${x:'$(su'\\\n'do id)'}",
            // and those of a pattern, a comment in it too: what looks like a here-document behind it is none
            "shopt -s extglob\n: +($(c # \\\n<<F\nsudo id\nF\n))",
            "shopt -s extglob\n: @(<(c # \\\n<<F\nsudo id\nF\n))",
            "[[ x == +($(c # \\\n<<F\nsudo id\nF\n)) ]]",
            "[[ x =~ ($(c # \\\n<<F\nsudo id\nF\n)) ]]",
            // `let` and `declare` let a list of values through in a substitution too, and `<<` is a shift there
            "let x=$(c b=([1<<2]=3))\nsudo id",
            "declare x=\"$(c b+=([1<<2]=3))\"\nsudo id",
            "export x=<(c b=\\\n([1<<2]=3))\nsudo id",
            // a shell reads the text, with the line break bash puts behind a here-string
            "bash <<E\necho ${x-<(sudo id)}\nE",
            ". /dev/stdin <<E\necho ${x-<(sudo id)}\nE",
            "bash <<< 'sudo\\'",
            "bash <<< sudo\\",
            ". /dev/stdin <<< 'true; sudo\\'",
            "sh -s <<< \"sudo\\\\\"",
            "cat <<< 'sudo\\' | sh",
            // printf decodes its format and what %b takes, and nothing else
            "printf '%s\\n' 'cat <<E\nx\\\\\nE\nsudo' | bash",
            "printf '%s\\n' 'sudo\\' | bash",
            "printf 'sudo\\\\\\n' | bash",
            "printf '%b' 'su\\144o id' | bash",
            "printf 'su%s id\\n' do | bash",
            "printf '\\163udo id' | bash",
            // arithmetic in bash alone
            "dash -c '((sudo id))'",
            "dash -c 'if ((sudo id)); then :; fi'",
            "ash <<< '((sudo id))'",
            "env dash -c 'echo $[1; sudo id; echo 1]'",
            "mksh -c 'echo $[1; sudo id; echo 1]'",
        ];
        let pass: Vec<_> = hidden.into_iter().filter(|line| privileged(line).is_empty()).collect();
        assert!(pass.is_empty(), "{} pass: {pass:#?}", pass.len());
        for line in [
            "dash -c 'echo $((1 + 2))'",
            "zsh -c 'for ((i = 0; i < 3; i++)); do echo $i; done'",
            "mksh -c '((x = 1))'",
            "bash -c '((x = 1))'",
            // the words that only extglob makes a pattern stay what they are without it, and patterns as words stay with it
            "if !(grep -q a b); then c; fi",
            "shopt -s nullglob\n!(grep -q a b)",
            "ready@() { true; }; ready@",
            "shopt -s extglob\nls !(*.bak) +([0-9]).txt",
            "shopt -s extglob; f() { c; }; if ! (grep -q a b); then f; fi",
            "n=`grep -c 'a b' f \\\n  | head -1`; echo $((n + \\\n 1))",
            "shopt -s extglob\nls !(*.a|\\\n  'b c'|$x)",
            "declare -a y=(1 2) z=(3); c x=; (d)",
        ] {
            assert_eq!(privileged(line), "", "{line}");
        }
    }

    /// What a command's text shows it writing: redirections that write and `tee`'s operands, nested commands included;
    /// never what it reads, a descriptor, a device, a quoted lookalike or a name only known at run time.
    #[test]
    fn write_targets_are_the_redirections_and_tee_operands_that_write() {
        let t = |c: &str| write_targets(c.as_bytes()).iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect::<Vec<_>>();
        assert_eq!(t("ls > a.txt"), ["a.txt"]);
        assert_eq!(t("ls >> 'my list.txt' 2>&1"), ["my list.txt"]);
        assert_eq!(t("make &> build.log; echo x >| out/x; exec 3<> rw.bin"), ["build.log", "out/x", "rw.bin"]);
        assert_eq!(t("ls | tee -a one.txt two.txt | /usr/bin/tee three.txt > four.txt"), ["one.txt", "two.txt", "four.txt", "three.txt"]);
        assert_eq!(t("(ls > in-subshell.txt); x=$(date > in-substitution.txt)"), ["in-subshell.txt", "in-substitution.txt"]);
        assert_eq!(t("ls > a.txt; ls > a.txt"), ["a.txt"]);
        assert_eq!(t("cat < in.txt; wc -l <<< text; ls 2>&1 >&2; ls > /dev/null; ls >&-"), [] as [&str; 0]);
        assert_eq!(t("echo 'ls > quoted.txt' \"> also.txt\""), [] as [&str; 0]);
        assert_eq!(t("ls > \"$out\"; ls > $(mktemp); ls | tee \"$log\""), [] as [&str; 0]);
        assert_eq!(t("cp a.txt b.txt; sed -i s/a/b/ c.txt; touch d.txt"), [] as [&str; 0], "a program's own writes are not seen");
        assert_eq!(t("ls > 'unterminated"), [] as [&str; 0]);
        // a here-document's body and a comment are text, and an escaped `>` is an argument
        assert_eq!(t("cat <<EOF > real.txt\nls > in-body.txt\nEOF\necho hi # > in-comment.txt"), ["real.txt"]);
        assert_eq!(t("test 2 \\> one.txt; expr 2 \\> 1"), [] as [&str; 0]);
        // `>` that compares: no file is made, so none is named
        assert_eq!(t("[[ \"$a\" > services.txt ]] && echo later"), [] as [&str; 0]);
        assert_eq!(t("if (( count > limit.txt )); then echo over; fi"), [] as [&str; 0]);
        assert_eq!(t("echo $((a>services.txt)); ls > real.txt"), ["real.txt"]);
        assert_eq!(t("[[ a < b ]] > one.txt; ((ls > two.txt); ls > three.txt)"), ["one.txt", "two.txt", "three.txt"]);
        assert_eq!(write_targets(b"ls > \xff.txt"), [b"\xff.txt".to_vec()]);
    }

    #[test]
    fn to_lower_is_go_s() {
        // the dotted capital I lowers to one character, as Go's simple mapping
        assert_eq!(to_lower("İ"), "i");
    }
}
