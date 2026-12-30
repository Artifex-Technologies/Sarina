//! Go: `go/tools/exec.go`, `proc_unix.go`, `procs.go` and `bash.go`: the bash tool (its guards before anything runs, the
//! child's environment without secret-looking names, its own process group killed on a timeout or a cancel, output kept
//! to the last 2 MiB), background processes and the TaskOutput and TaskStop tools (testdata/parity/bash.json).
//!
//! Every read from the child is bounded: its output goes through a buffer that keeps the last 2 MiB, one look at its
//! pipes takes at most 256 KiB from each (so the timeout, a cancel and the wait for its end are seen however fast it
//! writes), and after the shell exits its pipes are read for at most 2 s more (Go's WaitDelay), so a process that escaped
//! the group and holds them open cannot hold the call.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::goany::Any;
use crate::gotext::{to_valid_utf8, trim_space};
use crate::tools::destructive::{check_access, check_destructive_keeping, check_privileged, Owner};
use crate::tools::exfil::exfil_risk;
use crate::tools::files::{arg_bool, arg_int, arg_str, exfil_refusal, fail};
use crate::tools::fsutil::{preview, truncate_output};
use crate::tools::registry::{Context, Emit, Output, ToolError};
use crate::tools::tierwatch::TierWatch;
use crate::{goerr, gotext};

/// The parent environment a context hands its children ("KEY=value" entries).
pub type Environ = Arc<dyn Fn() -> Vec<Vec<u8>> + Send + Sync>;

const SECRET_ENV_MARKERS: &[&str] = &["SECRET", "TOKEN", "PASSWORD", "PRIVATE_KEY", "API_KEY", "CREDENTIAL", "AUTH"];

/// The default time of a foreground command.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const BUFFER_CAP: usize = 2 << 20;
const WAIT_DELAY: Duration = Duration::from_secs(2);
/// How long a process group has after SIGTERM before SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a manager being closed waits for the commands in the foreground to be ended by the calls that run them.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Why nothing is started on a closed manager.
const CLOSED: &str = "the session is ending: nothing more is started";
const MAX_BACKGROUND_PROCS: usize = 16;
/// How many finished background processes a manager remembers (each holds up to 2 MiB of output).
const MAX_FINISHED_PROCS: usize = 16;
/// What one look at a child's pipes reads from each at most. The timeout, a cancel and the wait for the child's end are
/// checked between looks, so a child that writes faster than it is read (`yes`) cannot keep them from being seen.
const STEP_BUDGET: usize = 256 * 1024;
/// The longest piece a streamed line is emitted in: output with no line break is handed on in pieces of this size
/// instead of being gathered without a bound.
const MAX_EMIT_LINE: usize = 64 * 1024;

/// Go's `strings.ToUpper` as far as the markers can tell: each character's single uppercase form (Go's simple mapping
/// gives the same ASCII letters).
fn upper(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut u = c.to_uppercase();
            match (u.next(), u.next()) {
                (Some(x), None) => x,
                _ => c,
            }
        })
        .collect()
}

/// Go's `isSecretEnvName`: a name holding any marker, in any case (GIT_AUTHOR_NAME and SSH_AUTH_SOCK go too, on purpose).
pub fn is_secret_env_name(name: &str) -> bool {
    let up = upper(name);
    SECRET_ENV_MARKERS.iter().any(|m| up.contains(m))
}

fn this_environ() -> Vec<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    std::env::vars_os().map(|(k, v)| [k.as_bytes(), b"=", v.as_bytes()].concat()).collect()
}

/// Go's `childEnv`: the parent environment without secret-looking names (and without the shell options a bash above this
/// program may have exported), then the session's variables, then the extra ones (later layers win), sorted.
pub fn child_env(tc: &Context) -> Vec<Vec<u8>> {
    let environ = tc.environ.as_ref().map(|f| f()).unwrap_or_else(this_environ);
    let mut vals: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for kv in &environ {
        let i = match kv.iter().position(|&c| c == b'=') {
            Some(0) => match kv[1..].iter().position(|&c| c == b'=') {
                Some(j) if j > 0 => j + 1,
                _ => continue,
            },
            Some(i) => i,
            None => continue,
        };
        // (bash would take its options from the last two, and the guards read a command as it does without any)
        if is_secret_env_name(&gotext::lossy(&kv[..i])) || matches!(&kv[..i], b"BASHOPTS" | b"SHELLOPTS") {
            continue;
        }
        vals.insert(kv[..i].to_vec(), kv[i + 1..].to_vec());
    }
    for (k, v) in tc.session_env.iter().chain(&tc.extra_env) {
        vals.insert(k.as_bytes().to_vec(), v.as_bytes().to_vec());
    }
    let mut out: Vec<Vec<u8>> = vals.into_iter().map(|(k, v)| [&k[..], b"=", &v[..]].concat()).collect();
    out.sort();
    out
}

/// Go's `exec.LookPath` for a bare name on this process's PATH.
fn look_path(name: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':') {
        let dir = if dir.is_empty() { "." } else { dir };
        let p = format!("{dir}/{name}");
        if let Ok(m) = std::fs::metadata(&p) {
            if !m.is_dir() && m.permissions().mode() & 0o111 != 0 {
                // Go refuses a program found relative to the current folder
                return p.starts_with('/').then_some(p);
            }
        }
    }
    None
}

/// Go's `shellPath`: bash, else sh, from PATH.
fn shell_path() -> Result<String, String> {
    look_path("bash")
        .or_else(|| look_path("sh"))
        .ok_or_else(|| "bash is not available on this machine, so shell commands cannot run".to_owned())
}

/// Go's `capBuffer`: the most recent output up to 2 MiB (when it grows past, the last 1 MiB is kept).
#[derive(Default, Debug)]
pub struct CapBuffer {
    data: Vec<u8>,
    dropped: usize,
}

impl CapBuffer {
    pub fn write(&mut self, p: &[u8]) {
        self.data.extend_from_slice(p);
        if self.data.len() > BUFFER_CAP {
            let cut = self.data.len() - BUFFER_CAP / 2;
            self.dropped += cut;
            self.data.drain(..cut);
        }
    }

    pub fn text(&self) -> String {
        let s = to_valid_utf8(&self.data);
        if self.dropped > 0 {
            return format!("[earlier output dropped]\n{s}");
        }
        s
    }
}

/// Go's `lineEmitter`: a byte stream to one emit call per line. A line longer than MAX_EMIT_LINE comes in pieces of
/// about that size (cut between characters), so what waits for a line break is bounded.
struct LineEmitter<'a> {
    stream: &'static str,
    emit: &'a Emit,
    part: Vec<u8>,
}

impl LineEmitter<'_> {
    fn write(&mut self, p: &[u8]) {
        self.part.extend_from_slice(p);
        let mut from = 0;
        while let Some(i) = self.part[from..].iter().position(|&c| c == b'\n') {
            (self.emit)(self.stream, &to_valid_utf8(&self.part[from..=from + i]));
            from += i + 1;
        }
        self.part.drain(..from);
        if self.part.len() >= MAX_EMIT_LINE {
            // a character cut in two by the end of the read stays for the next piece
            let cut = match std::str::from_utf8(&self.part) {
                Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => e.valid_up_to(),
                _ => self.part.len(),
            };
            (self.emit)(self.stream, &to_valid_utf8(&self.part[..cut]));
            self.part.drain(..cut);
        }
    }

    fn flush(&mut self) {
        if !self.part.is_empty() {
            (self.emit)(self.stream, &to_valid_utf8(&self.part));
            self.part.clear();
        }
    }
}

/// SIGKILL to a process group (Go's hardKill and reapGroup).
fn hard_kill(pid: i32) {
    if pid > 0 {
        // SAFETY: kill(2) on the process group our own child leads (made with process_group(0)).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

/// Not in Go: a foreground command's group is killed, and the shell reaped, when the call that runs it unwinds. The
/// listener for live output is called from inside that call, between two reads of the command's pipes: if it panics,
/// the registry reports a failed tool call, and without this the command would go on running with nobody reading it,
/// waiting for it or able to stop it.
struct KillOnUnwind(i32);

impl Drop for KillOnUnwind {
    fn drop(&mut self) {
        if self.0 > 0 && std::thread::panicking() {
            hard_kill(self.0);
            // SAFETY: waitpid(2) on our own child, which has just been killed; a child already waited for gives ECHILD.
            unsafe {
                libc::waitpid(self.0, std::ptr::null_mut(), 0);
            }
            end_rest(self.0);
        }
    }
}

/// SIGTERM to a process group (Go's softStop).
fn soft_stop(pid: i32) {
    if pid > 0 {
        // SAFETY: as hard_kill.
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
    }
}

/// Whether the process group still has a member (signal 0 asks and sends nothing).
fn group_alive(pid: i32) -> bool {
    // SAFETY: as hard_kill; signal 0 only checks.
    pid > 0 && (unsafe { libc::kill(-pid, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Not in Go: kills what is left of a group whose leader has ended, and waits for its end, so that nothing of it changes a
/// file after the look at them that follows.
fn end_rest(pid: i32) {
    hard_kill(pid);
    let until = Instant::now() + Duration::from_millis(200);
    while group_alive(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Not in Go: the watch over what Sarina may do, from now on. `during`: what runs, for the texts.
pub(super) fn tier_watch(during: String, tc: &Context) -> TierWatch {
    TierWatch::start(&child_env(tc), &crate::testguard::home_bytes(), during, tc.tell.clone())
}

/// Not in Go: a foreground command ended because its manager was closed. SIGTERM to the group, its output still read,
/// SIGKILL once STOP_GRACE has passed (or at once when the whole group has gone); the shell's status.
fn end_group(child: &mut Child, pid: i32, pump: &mut Pump) -> Option<std::process::ExitStatus> {
    soft_stop(pid);
    let until = Instant::now() + STOP_GRACE;
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait().ok().flatten();
            if status.is_some() {
                // its pidfd stays readable from here on and would wake every step at once
                pump.pidfd = None;
            }
        }
        let now = Instant::now();
        if now >= until || (status.is_some() && !group_alive(pid)) {
            break;
        }
        pump.step((until - now).min(Duration::from_millis(50)));
    }
    hard_kill(pid);
    status.or_else(|| child.wait().ok())
}

/// The child starts with no signal blocked, as Go's os/exec starts every child. `sarina service`, `sarina gui`,
/// `sarina app-host`, `sarina chat` and the council block their stop signals in every thread so one thread can take them,
/// and a child inherits the mask (std's spawn keeps it): without this a command started there ignored SIGTERM, so
/// TaskStop and the end of a session waited the whole grace and ended in SIGKILL, and a `kill PID` did nothing. Every
/// program Sarina starts goes through it: `command` below applies it.
fn unblock_signals(cmd: &mut Command) {
    // the empty set is made here, in the parent: only pthread_sigmask runs in the child
    // SAFETY: sigemptyset fills a zeroed sigset_t of the right type.
    let empty = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        set
    };
    // SAFETY: the closure runs in the child between fork and exec, where only async-signal-safe calls are allowed; it
    // calls pthread_sigmask alone (async-signal-safe, signal-safety(7)) on a set copied into it, allocates nothing and
    // takes no lock (an error from a raw OS code does not allocate).
    unsafe {
        cmd.pre_exec(move || match libc::pthread_sigmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut()) {
            0 => Ok(()),
            r => Err(std::io::Error::from_raw_os_error(r)),
        });
    }
}

/// The one way Sarina makes a `Command`: the program, with no signal blocked in the child (`unblock_signals`). A source test
/// (tests/one_command_constructor.rs) fails on a `Command::new` anywhere else in the crate's non-test code, so no
/// program can be started with the stop signals blocked again (SAR-181).
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    unblock_signals(&mut cmd);
    cmd
}

/// Go's `newShellCmd` and `Start`: bash -c command in the workspace, the child environment, stdin from the null device,
/// its own process group, no signal blocked.
fn spawn_shell(command: &str, tc: &Context, out: Stdio, err: Stdio) -> Result<Child, String> {
    use std::os::unix::ffi::OsStrExt;
    let shell = shell_path()?;
    if let Err(e) = std::fs::metadata(&tc.root) {
        return Err(goerr::path("chdir", tc.root.as_bytes(), &e));
    }
    let mut cmd = self::command(&shell);
    cmd.arg("-c").arg(command).current_dir(&tc.root).env_clear().stdin(Stdio::null()).stdout(out).stderr(err).process_group(0);
    for kv in child_env(tc) {
        if let Some(i) = kv.iter().skip(1).position(|&c| c == b'=').map(|i| i + 1) {
            cmd.env(std::ffi::OsStr::from_bytes(&kv[..i]), std::ffi::OsStr::from_bytes(&kv[i + 1..]));
        }
    }
    cmd.spawn().map_err(|e| goerr::path("fork/exec", shell.as_bytes(), &e))
}

fn set_nonblocking(fd: i32) {
    // SAFETY: fcntl(2) on a pipe this process owns.
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
}

/// The child's pipes, read with poll(2) so that the wait for the process, the timer and a cancel are all seen within
/// 50 ms, and nothing is read without a bound: one step takes at most STEP_BUDGET from each pipe.
struct Pump<'a> {
    pipes: Vec<(Option<std::fs::File>, &'static str)>,
    sink: &'a mut dyn FnMut(&'static str, &[u8]),
    /// the child's pidfd: readable once it has ended, so the wait for its end wakes at once
    pidfd: Option<std::os::fd::OwnedFd>,
}

/// pidfd_open(2) for our own child (None on a kernel without it: the loop then wakes every few milliseconds).
fn pidfd(child: &Child) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    // SAFETY: pidfd_open(2) on our own child's pid, which is not reaped yet; the fd it returns is owned here.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
    (fd >= 0).then(|| unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) })
}

impl Pump<'_> {
    fn open(&self) -> bool {
        self.pipes.iter().any(|(p, _)| p.is_some())
    }

    /// Waits at most `wait` for output and reads what there is, up to STEP_BUDGET from each pipe (what is left makes the
    /// next step's poll return at once).
    fn step(&mut self, wait: Duration) {
        let mut fds: Vec<libc::pollfd> = self
            .pipes
            .iter()
            .filter_map(|(p, _)| p.as_ref())
            .map(|f| libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 })
            .collect();
        let open = fds.len();
        if let Some(p) = &self.pidfd {
            fds.push(libc::pollfd { fd: p.as_raw_fd(), events: libc::POLLIN, revents: 0 });
        }
        if fds.is_empty() {
            std::thread::sleep(wait.min(Duration::from_millis(5)));
            return;
        }
        // SAFETY: poll(2) on a buffer of pollfd this function owns, of the length given.
        unsafe {
            libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait.as_millis().min(1000) as i32);
        }
        if open == 0 {
            return;
        }
        let mut buf = [0u8; 32 * 1024];
        for (slot, stream) in self.pipes.iter_mut() {
            let Some(f) = slot.as_mut() else { continue };
            let mut left = STEP_BUDGET;
            while left > 0 {
                match f.read(&mut buf) {
                    Ok(0) => {
                        *slot = None;
                        break;
                    }
                    Ok(n) => {
                        (self.sink)(stream, &buf[..n]);
                        left = left.saturating_sub(n);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        *slot = None;
                        break;
                    }
                }
            }
        }
    }

    /// After the process ended: read until every pipe is closed, for at most WAIT_DELAY.
    fn drain(&mut self) {
        self.drain_until(Instant::now() + WAIT_DELAY);
        for (slot, _) in self.pipes.iter_mut() {
            *slot = None;
        }
    }

    /// Reads until every pipe is closed or `until`; the pipes still open stay open.
    fn drain_until(&mut self, until: Instant) {
        self.pidfd = None;
        while self.open() {
            let now = Instant::now();
            if now >= until {
                break;
            }
            self.step((until - now).min(Duration::from_millis(50)));
        }
    }
}

fn pipe_file(p: impl Into<std::os::fd::OwnedFd>) -> std::fs::File {
    let f = std::fs::File::from(p.into());
    set_nonblocking(f.as_raw_fd());
    f
}

/// What a foreground command left.
#[derive(Debug, Default)]
pub struct ShellResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i64,
    pub timed_out: bool,
    pub interrupted: bool,
}

fn exit_code(st: std::process::ExitStatus) -> i64 {
    st.code().map(i64::from).unwrap_or(-1)
}

/// Go's `runForeground`: the command to its end, the whole group killed on the timeout or a cancel; emit, when given,
/// gets the output line by line as it comes. Not in Go: the session's manager counts the command while it runs, refuses
/// it once closed, and a manager closed meanwhile ends it (SIGTERM, then SIGKILL), reported as interrupted.
pub fn run_foreground(command: &str, tc: &Context, timeout: Duration, emit: Option<&Emit>) -> Result<ShellResult, String> {
    let timeout = if timeout.is_zero() { DEFAULT_COMMAND_TIMEOUT } else { timeout };
    let procs = proc_manager(tc);
    let Some(_busy) = procs.enter() else { return Err(CLOSED.into()) };
    let mut child = spawn_shell(command, tc, Stdio::piped(), Stdio::piped())?;
    let pid = child.id() as i32;
    let _unwound = KillOnUnwind(pid);
    let (mut out, mut errb) = (CapBuffer::default(), CapBuffer::default());
    let mut emitters = emit.map(|e| {
        (LineEmitter { stream: "stdout", emit: e, part: Vec::new() }, LineEmitter { stream: "stderr", emit: e, part: Vec::new() })
    });
    let mut res = ShellResult::default();
    let status;
    {
        let mut sink = |stream: &'static str, b: &[u8]| {
            let is_out = stream == "stdout";
            if is_out {
                out.write(b)
            } else {
                errb.write(b)
            }
            if let Some((o, e)) = emitters.as_mut() {
                if is_out {
                    o.write(b)
                } else {
                    e.write(b)
                }
            }
        };
        let mut pump = Pump {
            pipes: vec![(child.stdout.take().map(pipe_file), "stdout"), (child.stderr.take().map(pipe_file), "stderr")],
            sink: &mut sink,
            pidfd: pidfd(&child),
        };
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                status = Some(st);
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                res.timed_out = true;
                hard_kill(pid);
                status = child.wait().ok();
                break;
            }
            if tc.ctx.err().is_some() {
                res.interrupted = true;
                hard_kill(pid);
                status = child.wait().ok();
                break;
            }
            if procs.closed() {
                res.interrupted = true;
                status = end_group(&mut child, pid, &mut pump);
                break;
            }
            pump.step((deadline - now).min(Duration::from_millis(50)));
        }
        pump.drain();
    }
    end_rest(pid);
    if let Some((o, e)) = emitters.as_mut() {
        o.flush();
        e.flush();
    }
    res.stdout = out.text();
    res.stderr = errb.text();
    res.exit_code = status.map(exit_code).unwrap_or(-1);
    Ok(res)
}

/// Go's `*exec.ExitError` text for a status that is not success ("exit status 3", "signal: killed"), or None.
pub(crate) fn exit_error(st: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    if st.success() {
        return None;
    }
    if let Some(c) = st.code() {
        return Some(format!("exit status {c}"));
    }
    let sig = st.signal().unwrap_or(0);
    let name = match sig {
        1 => "hangup".to_owned(),
        2 => "interrupt".to_owned(),
        3 => "quit".to_owned(),
        6 => "aborted".to_owned(),
        9 => "killed".to_owned(),
        11 => "segmentation fault".to_owned(),
        13 => "broken pipe".to_owned(),
        15 => "terminated".to_owned(),
        n => format!("signal {n}"),
    };
    Some(format!("signal: {name}"))
}

/// Which outputs of a program `run_program` keeps (the others go to the null device).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capture {
    None,
    Stdout,
    /// stdout and stderr in one pipe, in the order written
    Both,
}

/// A program for `run_program`: its path, arguments, environment, folder (None: this process's) and the outputs kept.
pub(crate) struct Prog<'a> {
    pub path: &'a str,
    pub args: &'a [String],
    pub env: &'a [Vec<u8>],
    pub cwd: Option<&'a str>,
    pub capture: Capture,
}

/// Go's `headTail`: the first and the last `max` bytes written, and how many were left out between them.
#[derive(Debug)]
pub(crate) struct HeadTail {
    head: Vec<u8>,
    tail: Vec<u8>,
    max: usize,
    dropped: u64,
}

impl HeadTail {
    pub fn new(max: usize) -> HeadTail {
        HeadTail { head: Vec::new(), tail: Vec::new(), max, dropped: 0 }
    }

    pub fn write(&mut self, mut p: &[u8]) {
        let room = self.max.saturating_sub(self.head.len());
        if room > 0 {
            let k = room.min(p.len());
            self.head.extend_from_slice(&p[..k]);
            p = &p[k..];
        }
        self.tail.extend_from_slice(p);
        if self.tail.len() > 2 * self.max {
            let cut = self.tail.len() - self.max;
            self.dropped += cut as u64;
            self.tail.drain(..cut);
        }
    }

    /// The text kept, with Go's note of what was left out (bytes as they are; the caller makes them valid UTF-8).
    pub fn bytes(&self) -> Vec<u8> {
        let mut tail: &[u8] = &self.tail;
        let mut dropped = self.dropped;
        if tail.len() > self.max {
            dropped += (tail.len() - self.max) as u64;
            tail = &tail[tail.len() - self.max..];
        }
        let mut out = self.head.clone();
        if dropped > 0 {
            out.extend_from_slice(format!("\n[... {dropped} bytes of output left out ...]\n").as_bytes());
        }
        out.extend_from_slice(tail);
        out
    }
}

/// Go's `exec.CommandContext(...).Run()` for a short-lived program: stdin from the null device, what it writes to the
/// outputs asked for handed to `sink` as it comes, killed at `deadline` or when `ctx` ends (only the process, as Go's
/// CommandContext does), its pipe read for at most 2 s after it ends. The end (None when it could not be waited for) or
/// Go's start error ("chdir /x: ...", "fork/exec /x: ...").
pub(crate) fn run_program(
    p: &Prog,
    sink: &mut dyn FnMut(&[u8]),
    deadline: Instant,
    ctx: &crate::goctx::Ctx,
) -> Result<Option<std::process::ExitStatus>, String> {
    use std::os::unix::ffi::OsStrExt;
    if let Some(dir) = p.cwd {
        if let Err(e) = std::fs::metadata(dir) {
            return Err(goerr::path("chdir", dir.as_bytes(), &e));
        }
    }
    let (reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
    let mut child = {
        // the write end lives only in this block: the parent's copies must be closed for the pipe to end with the child
        let writer = writer;
        let mut cmd = command(p.path);
        cmd.args(p.args).env_clear().stdin(Stdio::null());
        if let Some(dir) = p.cwd {
            cmd.current_dir(dir);
        }
        for kv in p.env {
            if let Some(i) = kv.iter().skip(1).position(|&c| c == b'=').map(|i| i + 1) {
                cmd.env(std::ffi::OsStr::from_bytes(&kv[..i]), std::ffi::OsStr::from_bytes(&kv[i + 1..]));
            }
        }
        let w2 = writer.try_clone().map_err(|e| e.to_string())?;
        cmd.stdout(if p.capture != Capture::None { Stdio::from(writer) } else { Stdio::null() });
        cmd.stderr(if p.capture == Capture::Both { Stdio::from(w2) } else { Stdio::null() });
        cmd.spawn().map_err(|e| goerr::path("fork/exec", p.path.as_bytes(), &e))?
    };
    let status;
    {
        let mut s = |_: &'static str, b: &[u8]| sink(b);
        let pfd = pidfd(&child);
        let mut pump = Pump { pipes: vec![(Some(pipe_file(reader)), "out")], sink: &mut s, pidfd: pfd };
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                status = Some(st);
                break;
            }
            let now = Instant::now();
            if now >= deadline || ctx.err().is_some() {
                let _ = child.kill();
                status = child.wait().ok();
                break;
            }
            pump.step((deadline - now).min(Duration::from_millis(50)));
        }
        pump.drain();
    }
    Ok(status)
}

/// What `run_group` kills at the deadline or a cancel: the program's process group (Go's tiers `prepareTreeKill`) or only
/// the program (Go's `CommandContext` default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GroupKill {
    Group,
    Process,
    /// no group of its own (Go's plain `CommandContext`: a Ctrl-C at the terminal reaches it too), only it killed, and
    /// its standard error to the null device (Go's `Stderr` left nil: nothing waits on it)
    Inherit,
    /// as `Inherit`, but its standard error read too (Go's plain `CommandContext` with `Stderr` set)
    Plain,
    /// as `Plain`, its standard output and error one pipe, handed to `sink` as "stdout" (Go's `Stdout` and `Stderr` the
    /// same writer: the order they were written in is kept)
    Combined,
}

/// How a `run_group` program ended: its status (None when it could not be waited for), and whether its pipes were still
/// open 2 s after it ended (Go's `exec.ErrWaitDelay`).
pub(crate) struct RunEnd {
    pub status: Option<std::process::ExitStatus>,
    pub io_incomplete: bool,
}

/// Go's `exec.CommandContext(...).Run()` with `WaitDelay` 2 s for a program in its own process group, its standard output
/// and error each handed to `sink` ("stdout", "stderr") as they come, stdin from the null device; killed (as `kill` says) at
/// `deadline` or when `ctx` ends. Err is Go's start error (`exec: "x": executable file not found in $PATH`,
/// `fork/exec /x: ...`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_group(
    path: &str,
    args: &[String],
    env: &[Vec<u8>],
    cwd: Option<&str>,
    deadline: Instant,
    ctx: &crate::goctx::Ctx,
    kill: GroupKill,
    sink: &mut dyn FnMut(&'static str, &[u8]),
) -> Result<RunEnd, String> {
    run_group_with(None, path, args, env, cwd, deadline, ctx, kill, sink)
}

/// A file in memory, open at its start, that holds `data`: a program's standard input which needs nobody to feed it while
/// its output is read, and which no other program finds by a name.
pub(crate) fn input_file(data: &[u8]) -> Result<std::fs::File, String> {
    use std::io::{Seek, Write};
    use std::os::fd::FromRawFd;
    let fd = unsafe { libc::memfd_create(c"input".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(goerr::text(&std::io::Error::last_os_error()));
    }
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    f.write_all(data).and_then(|()| f.rewind()).map_err(|e| goerr::text(&e))?;
    Ok(f)
}

/// `run_group` with the program's standard input: a file, or none (the null device).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_group_with(
    input: Option<std::fs::File>,
    path: &str,
    args: &[String],
    env: &[Vec<u8>],
    cwd: Option<&str>,
    deadline: Instant,
    ctx: &crate::goctx::Ctx,
    kill: GroupKill,
    sink: &mut dyn FnMut(&'static str, &[u8]),
) -> Result<RunEnd, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = if path.contains('/') { path.to_string() } else { look_path_go(path)? };
    // a folder that cannot be entered fails the start as Go's does: "fork/exec <program>: ..."
    let mut cmd = command(&path);
    let mut combined = None;
    cmd.args(args).env_clear().stdin(input.map_or_else(Stdio::null, Stdio::from)).stdout(Stdio::piped()).stderr(Stdio::piped());
    match kill {
        GroupKill::Group | GroupKill::Process => {
            cmd.process_group(0);
        }
        GroupKill::Inherit => {
            cmd.stderr(Stdio::null());
        }
        GroupKill::Plain => {}
        GroupKill::Combined => {
            let (r, w) = std::io::pipe().map_err(|e| goerr::text(&e))?;
            let w2 = w.try_clone().map_err(|e| goerr::text(&e))?;
            cmd.stdout(w).stderr(w2);
            combined = Some(r);
        }
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for kv in env {
        if let Some(i) = kv.iter().skip(1).position(|&c| c == b'=').map(|i| i + 1) {
            cmd.env(std::ffi::OsStr::from_bytes(&kv[..i]), std::ffi::OsStr::from_bytes(&kv[i + 1..]));
        }
    }
    let mut child = cmd.spawn().map_err(|e| goerr::path("fork/exec", path.as_bytes(), &e))?;
    // the command's copies of a combined pipe's write end closed, so the pipe ends when the program's copies do
    drop(cmd);
    let pid = child.id() as i32;
    let status;
    let io_incomplete;
    {
        let mut pump = Pump {
            pipes: match combined {
                Some(r) => vec![(Some(pipe_file(r)), "stdout")],
                None => vec![(child.stdout.take().map(pipe_file), "stdout"), (child.stderr.take().map(pipe_file), "stderr")],
            },
            sink,
            pidfd: pidfd(&child),
        };
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                status = Some(st);
                break;
            }
            let now = Instant::now();
            if now >= deadline || ctx.err().is_some() {
                match kill {
                    GroupKill::Group => hard_kill(pid),
                    GroupKill::Process | GroupKill::Inherit | GroupKill::Plain | GroupKill::Combined => {
                        let _ = child.kill();
                    }
                }
                status = child.wait().ok();
                break;
            }
            pump.step((deadline - now).min(Duration::from_millis(50)));
        }
        pump.drain_until(Instant::now() + WAIT_DELAY);
        io_incomplete = pump.open();
        for (slot, _) in pump.pipes.iter_mut() {
            *slot = None;
        }
    }
    Ok(RunEnd { status, io_incomplete })
}

/// This process's environment as "KEY=value" entries (what Go's exec hands a child when no environment is set).
pub fn parent_env() -> Vec<Vec<u8>> {
    this_environ()
}

/// Go's `exec.LookPath` for a bare name, with its error text.
pub fn look_path_go(name: &str) -> Result<String, String> {
    look_path(name).ok_or_else(|| format!("exec: {}: executable file not found in $PATH", gotext::quote(name)))
}

// ---- background processes ------------------------------------------------------------------------------------------------

pub const PROC_RUNNING: &str = "running";
pub const PROC_COMPLETED: &str = "completed";
pub const PROC_FAILED: &str = "failed";
pub const PROC_KILLED: &str = "killed";

#[derive(Debug)]
struct ProcState {
    out: CapBuffer,
    status: &'static str,
    exit_code: i64,
    stopped: bool,
    done: bool,
    /// when it ended (set with `done`)
    ended: Option<Instant>,
    /// its final state and output were handed out after it ended (TaskOutput)
    reported: bool,
    /// Not in Go: what [`TierWatch`] undid when it ended, until the model has read it
    undone: Option<String>,
}

/// One process started with bash run_in_background.
#[derive(Debug)]
pub struct BackgroundProc {
    pub id: String,
    pub command: String,
    pub pid: i32,
    state: Mutex<ProcState>,
    cv: Condvar,
}

impl BackgroundProc {
    fn lock(&self) -> std::sync::MutexGuard<'_, ProcState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The current state, exit code and output. Once the process has ended this is its final report, and the manager
    /// may forget it before one that was never asked about.
    pub fn snapshot(&self) -> (&'static str, i64, String) {
        let mut st = self.lock();
        st.reported = st.done;
        (st.status, st.exit_code, st.out.text())
    }

    /// The current state and exit code alone: the output is not handed out, so this is no final report.
    pub fn status(&self) -> (&'static str, i64) {
        let st = self.lock();
        (st.status, st.exit_code)
    }

    /// Waits until the process has exited, at most `d` (and less when ctx ends); true when it has.
    fn wait_done(&self, d: Duration, ctx: Option<&crate::goctx::Ctx>) -> bool {
        let until = Instant::now() + d;
        let mut st = self.lock();
        loop {
            if st.done {
                return true;
            }
            let now = Instant::now();
            if now >= until || ctx.is_some_and(|c| c.err().is_some()) {
                return false;
            }
            let wait = (until - now).min(Duration::from_millis(50));
            st = self.cv.wait_timeout(st, wait).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}

/// The background processes of one session (Go's ProcManager): `sarina chat` uses the process-wide one, the integration
/// service makes one for each of its sessions and the console one for itself, and each stops them when it ends. Running
/// processes are never forgotten; of the finished ones the newest MAX_FINISHED_PROCS are remembered. Not in Go: the
/// manager also counts the session's foreground commands, and it can be closed (the service and the console do that
/// when they end): everything it knows is ended and nothing more starts.
#[derive(Debug, Default)]
pub struct ProcManager {
    procs: Mutex<HashMap<String, Arc<BackgroundProc>>>,
    gate: Mutex<Gate>,
    /// woken when a command leaves the gate
    idle: Condvar,
}

#[derive(Debug, Default)]
struct Gate {
    closed: bool,
    /// the commands being started in the background or running in the foreground
    busy: usize,
}

/// One command inside the gate, from before it is started; a background one until it is in the manager's list, a
/// foreground one until it has ended.
struct Busy<'a>(&'a ProcManager);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.gate().busy -= 1;
        self.0.idle.notify_all();
    }
}

static DEFAULT_PROCS: LazyLock<Arc<ProcManager>> = LazyLock::new(|| Arc::new(ProcManager::default()));

/// Go's `StopAllBackground`: the background processes of the process-wide manager stopped (they do not outlive a
/// session).
pub fn stop_all_background() {
    DEFAULT_PROCS.stop_all();
}

/// Everything that runs through the process-wide manager is ended, and nothing starts any more.
pub fn close_all() {
    DEFAULT_PROCS.close();
}

fn proc_manager(tc: &Context) -> Arc<ProcManager> {
    tc.procs.clone().unwrap_or_else(|| DEFAULT_PROCS.clone())
}

fn new_proc_id() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 4];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    format!("bg_{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

fn no_proc_error(id: &str) -> String {
    format!(
        "no background process {}. Ids look like bg_xxxxxxxx and come from bash with run_in_background; to-do items are separate and use \
         the task_* tools",
        gotext::quote(id)
    )
}

impl ProcManager {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<BackgroundProc>>> {
        self.procs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn gate(&self) -> std::sync::MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A command about to start: counted, or None when the manager is closed. Taken before the process exists, so
    /// `close` never misses one that is just being started.
    fn enter(&self) -> Option<Busy<'_>> {
        let mut g = self.gate();
        if g.closed {
            return None;
        }
        g.busy += 1;
        Some(Busy(self))
    }

    fn closed(&self) -> bool {
        self.gate().closed
    }

    /// Closes the manager for good: every start from now on is refused, the background processes are stopped as `stop`
    /// does, and the foreground commands are ended by the calls that run them (waited for at most CLOSE_WAIT). When it
    /// returns no process group this manager started is left, also when called a second time or while another thread
    /// stops the same processes; a start or a foreground call that took longer than CLOSE_WAIT is not waited for, and
    /// a process that left its command's group (setsid, a daemon's double fork) is not reached, as with `stop`.
    pub fn close(&self) {
        self.gate().closed = true;
        self.stop_all();
        let until = Instant::now() + CLOSE_WAIT;
        let mut g = self.gate();
        while g.busy > 0 {
            let now = Instant::now();
            if now >= until {
                break;
            }
            g = self.idle.wait_timeout(g, until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
        drop(g);
        // a start that was inside the gate when the first pass listed the processes
        self.stop_all();
    }

    /// Go's `Start`: the command detached, in its own group, its stdout and stderr in one pipe (in the order written), with
    /// the same environment as a foreground command; it outlives the call. A closed manager starts nothing.
    pub fn start(&self, command: &str, tc: &Context) -> Result<Arc<BackgroundProc>, String> {
        let Some(_busy) = self.enter() else { return Err(CLOSED.into()) };
        self.forget_finished();
        let running = self.lock().values().filter(|p| p.lock().status == PROC_RUNNING).count();
        if running >= MAX_BACKGROUND_PROCS {
            return Err(format!("{running} background processes are already running; stop some with TaskStop first"));
        }
        shell_path()?;
        let start_err = |e: String| format!("cannot start the process: {e}");
        let (reader, writer) = std::io::pipe().map_err(|e| start_err(e.to_string()))?;
        let id = new_proc_id();
        let tier = tier_watch(format!("background command {id} ({})", preview(command, 60)), tc);
        let child = {
            let w2 = writer.try_clone().map_err(|e| start_err(e.to_string()))?;
            // the Command and with it the parent's copies of the write end are dropped here, so the pipe ends with the child
            spawn_shell(command, tc, Stdio::from(writer), Stdio::from(w2)).map_err(start_err)?
        };
        let p = Arc::new(BackgroundProc {
            id,
            command: command.to_owned(),
            pid: child.id() as i32,
            state: Mutex::new(ProcState {
                out: CapBuffer::default(),
                status: PROC_RUNNING,
                exit_code: 0,
                stopped: false,
                done: false,
                ended: None,
                reported: false,
                undone: None,
            }),
            cv: Condvar::new(),
        });
        self.lock().insert(p.id.clone(), p.clone());
        let bp = p.clone();
        let reader = pipe_file(reader);
        std::thread::spawn(move || watch(child, reader, bp, tier));
        Ok(p)
    }

    pub fn get(&self, id: &str) -> Option<Arc<BackgroundProc>> {
        self.lock().get(id).cloned()
    }

    /// Forgets finished processes, with the output they hold, until at most MAX_FINISHED_PROCS are left: first those
    /// whose final report was already handed out, then the ones that ended longest ago. A running process stays.
    fn forget_finished(&self) {
        let mut procs = self.lock();
        let mut done: Vec<(bool, Instant, String)> = procs
            .values()
            .filter_map(|p| {
                let st = p.lock();
                st.ended.map(|t| (!st.reported, t, p.id.clone()))
            })
            .collect();
        if done.len() <= MAX_FINISHED_PROCS {
            return;
        }
        done.sort();
        for (_, _, id) in &done[..done.len() - MAX_FINISHED_PROCS] {
            procs.remove(id);
        }
    }

    /// Go's `Stop`: SIGTERM to the group, SIGKILL after 2 s, the final state.
    pub fn stop(&self, id: &str) -> Result<Arc<BackgroundProc>, (Option<Arc<BackgroundProc>>, String)> {
        let Some(p) = self.get(id) else { return Err((None, no_proc_error(id))) };
        let status = p.lock().status;
        if status != PROC_RUNNING {
            return Err((Some(p), format!("background process {id} is not running (it {status})")));
        }
        p.lock().stopped = true;
        soft_stop(p.pid);
        if !p.wait_done(STOP_GRACE, None) {
            hard_kill(p.pid);
            if !p.wait_done(Duration::from_secs(3), None) {
                return Err((Some(p), format!("background process {id} did not exit after being killed")));
            }
        }
        hard_kill(p.pid);
        Ok(p)
    }

    /// How many background processes are running (the app host does not end for being idle while one is).
    pub fn running(&self) -> usize {
        self.lock().values().filter(|p| p.lock().status == PROC_RUNNING).count()
    }

    /// Stops every running process (when the session ends).
    pub fn stop_all(&self) {
        let ids: Vec<String> = self.lock().values().filter(|p| p.lock().status == PROC_RUNNING).map(|p| p.id.clone()).collect();
        std::thread::scope(|sc| {
            for id in &ids {
                sc.spawn(move || {
                    let _ = self.stop(id);
                });
            }
        });
    }
}

/// The thread behind one background process: its output into the buffer, its end, the group reaped.
fn watch(mut child: Child, reader: std::fs::File, p: Arc<BackgroundProc>, tier: TierWatch) {
    let status;
    {
        let mut sink = |_: &'static str, b: &[u8]| p.lock().out.write(b);
        let mut pump = Pump { pipes: vec![(Some(reader), "out")], sink: &mut sink, pidfd: pidfd(&child) };
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                status = Some(st);
                break;
            }
            pump.step(Duration::from_millis(50));
        }
        pump.drain();
    }
    end_rest(p.pid);
    let undone = tier.end();
    let mut st = p.lock();
    st.undone = undone;
    st.exit_code = status.map(exit_code).unwrap_or(-1);
    st.status = if st.stopped {
        PROC_KILLED
    } else if st.exit_code == 0 {
        PROC_COMPLETED
    } else {
        PROC_FAILED
    };
    st.done = true;
    st.ended = Some(Instant::now());
    drop(st);
    p.cv.notify_all();
}

// ---- the tools -------------------------------------------------------------------------------------------------------------

fn denied(text: String) -> Output {
    Output { error: Some(ToolError::Denied(text)), ..Output::default() }
}

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

/// Go's `time.Duration.String`.
pub fn go_duration(d: Duration) -> String {
    let u = d.as_nanos().min(u64::MAX as u128) as u64;
    // the fraction of v/10^prec without trailing zeros (and no point when it is zero), and v/10^prec
    let frac = |v: u64, prec: u32| -> (String, u64) {
        let p = 10u64.pow(prec);
        let f = v % p;
        if f == 0 {
            return (String::new(), v / p);
        }
        let digits = format!("{f:0width$}", width = prec as usize);
        (format!(".{}", digits.trim_end_matches('0')), v / p)
    };
    if u < 1_000_000_000 {
        let (unit, prec) = match u {
            0 => return "0s".into(),
            1..=999 => ("ns", 0),
            1000..=999_999 => ("µs", 3),
            _ => ("ms", 6),
        };
        let (f, i) = frac(u, prec);
        return format!("{i}{f}{unit}");
    }
    let (f, secs) = frac(u, 9);
    let (h, m, sec) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}h{m}m{sec}{f}s")
    } else if secs >= 60 {
        format!("{m}m{sec}{f}s")
    } else {
        format!("{sec}{f}s")
    }
}

/// Go's `bashTimeout`: timeout_seconds, else the context's, else the default.
pub fn bash_timeout(tc: &Context, args: &BTreeMap<String, Any>) -> Duration {
    let mut t = tc.command_timeout;
    let n = arg_int(args, "timeout_seconds", 0);
    if n > 0 {
        t = Duration::from_secs(n as u64);
    }
    if t.is_zero() {
        t = DEFAULT_COMMAND_TIMEOUT;
    }
    t
}

/// The refusal of a command that never runs, whatever was approved and with `--unsafe`: one that sends out what must stay,
/// one with root's rights, and one that changes what Sarina may do. The registry asks this once for each call, before it
/// asks the owner, so such a call shows no question.
fn never(command: &str, tc: &Context) -> Option<String> {
    let why = exfil_risk(command);
    if !why.is_empty() {
        return Some(exfil_refusal("this command", &why));
    }
    // nothing sets allow_privileged
    if !tc.permissions.allow_privileged {
        let v = check_privileged(command.as_bytes());
        if v.blocked {
            return Some(format!(
                "refused: {}. Tell the user the exact command and let them run it themselves if they want it.",
                gotext::lossy(&v.reason)
            ));
        }
    }
    let owner = Owner::new(&child_env(tc), &crate::testguard::home_bytes());
    let v = check_access(command.as_bytes(), tc.root.as_bytes(), owner);
    v.blocked.then(|| format!("refused: {}.", gotext::lossy(&v.reason)))
}

/// Go's `bash` handler (and its stream handler, with emit), for a caller without a registry.
pub fn bash(args: &BTreeMap<String, Any>, tc: &Context, emit: Option<&Emit>) -> Output {
    never(&arg_str(args, "command"), tc).map_or_else(|| run_bash(args, tc, emit), denied)
}

/// [`bash`] once [`never`] has let the command through.
fn run_bash(args: &BTreeMap<String, Any>, tc: &Context, emit: Option<&Emit>) -> Output {
    let command = arg_str(args, "command");
    if trim_space(&command).is_empty() {
        return fail("command is empty".into());
    }
    if !tc.permissions.allow_destructive_shell_commands {
        let kept = crate::tools::fsutil::session_store(&tc.root, &tc.session_directory);
        let v = check_destructive_keeping(command.as_bytes(), tc.root.as_bytes(), &kept);
        if v.blocked {
            return denied(format!(
                "refused: {}. Destructive commands are blocked unless the operator re-runs with --unsafe (allow destructive shell commands). \
                 If this is a mistake, rephrase the command without it; otherwise tell the user what you wanted to do and let them decide.",
                gotext::lossy(&v.reason)
            ));
        }
    }
    if arg_bool(args, "run_in_background", false) {
        let p = match proc_manager(tc).start(&command, tc) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        return Output {
            content: format!(
                "Started background process {} (pid {}). Read its output with TaskOutput and stop it with TaskStop, using task_id {}.",
                p.id,
                p.pid,
                gotext::quote(&p.id)
            ),
            metadata: BTreeMap::from([
                ("action".to_owned(), s("bash")),
                ("command".to_owned(), s(&command)),
                ("background".to_owned(), Any::Bool(true)),
                ("task_id".to_owned(), s(&p.id)),
                ("pid".to_owned(), Any::Int(p.pid.into())),
            ]),
            error: None,
        };
    }
    let timeout = bash_timeout(tc, args);
    match run_foreground(&command, tc, timeout, emit) {
        Ok(res) => report(&command, timeout, res, tc),
        Err(e) => fail(e),
    }
}

/// What the model reads of a foreground command that has ended.
fn report(command: &str, timeout: Duration, res: ShellResult, tc: &Context) -> Output {
    let mut md = BTreeMap::from([
        ("action".to_owned(), s("bash")),
        ("command".to_owned(), s(command)),
        ("exit_code".to_owned(), Any::Int(res.exit_code)),
        ("stdout_preview".to_owned(), Any::String(preview(&res.stdout, 240))),
        ("stderr_preview".to_owned(), Any::String(preview(&res.stderr, 240))),
    ]);
    if res.timed_out {
        md.insert("timed_out".into(), Any::Bool(true));
        return Output {
            metadata: md,
            error: Some(ToolError::Failed(format!(
                "command timed out after {} and was killed (with everything it started): {}. For something long-running use \
                 run_in_background, or raise timeout_seconds",
                go_duration(timeout),
                preview(command, 120)
            ))),
            ..Output::default()
        };
    }
    if res.interrupted {
        md.insert("interrupted".into(), Any::Bool(true));
        return Output {
            metadata: md,
            error: Some(ToolError::Failed(format!("command was interrupted and killed: {}", preview(command, 120)))),
            ..Output::default()
        };
    }
    let cut = |t: &str| t.trim_end_matches([' ', '\t', '\r', '\n']).to_owned();
    let raw = format!("exit_code={}\n[stdout]\n{}\n[stderr]\n{}", res.exit_code, cut(&res.stdout), cut(&res.stderr));
    let mut text = trim_space(&raw).to_owned();
    md.insert("output_preview".into(), Any::String(preview(&text, 240)));
    let names = tc.state.authored_in(command);
    if !names.is_empty() {
        text = format!(
            "[note: this command involves files you wrote earlier in this session ({}). Its output is not an independent measurement of \
             anything; treat it with skepticism.]\n{text}",
            names.join(", ")
        );
    }
    Output { content: truncate_output(&text, tc.max_output_chars), metadata: md, error: None }
}

/// Go's `TaskOutput` handler.
pub fn task_output(args: &BTreeMap<String, Any>, tc: &Context) -> Output {
    let id = arg_str(args, "task_id");
    let Some(p) = proc_manager(tc).get(&id) else { return fail(no_proc_error(&id)) };
    let mut retrieval = "success";
    if p.lock().status == PROC_RUNNING {
        if !arg_bool(args, "block", true) {
            retrieval = "not_ready";
        } else {
            let wait = Duration::from_millis(arg_int(args, "timeout", 30000).max(0) as u64);
            if !p.wait_done(wait, Some(&tc.ctx)) {
                retrieval = "timeout";
            }
        }
    }
    let undone = p.lock().undone.take();
    let (status, code, output) = p.snapshot();
    let mut b = format!("<retrieval_status>{retrieval}</retrieval_status>\n<task_id>{}</task_id>\n<status>{status}</status>\n", p.id);
    if status != PROC_RUNNING {
        b.push_str(&format!("<exit_code>{code}</exit_code>\n"));
    }
    b.push_str(&format!("<output>\n{}\n</output>", output.trim_end_matches(['\r', '\n'])));
    let mut md = BTreeMap::from([
        ("action".to_owned(), s("task_output")),
        ("task_id".to_owned(), s(&p.id)),
        ("status".to_owned(), s(status)),
        ("retrieval_status".to_owned(), s(retrieval)),
    ]);
    if status != PROC_RUNNING {
        md.insert("exit_code".into(), Any::Int(code));
    }
    Output { content: truncate_output(&b, tc.max_output_chars), metadata: md, error: None }.with_undone(undone)
}

/// Go's `TaskStop` handler.
pub fn task_stop(args: &BTreeMap<String, Any>, tc: &Context) -> Output {
    let id = arg_str(args, "task_id");
    match proc_manager(tc).stop(&id) {
        Err((_, e)) => fail(e),
        Ok(p) => {
            let (status, code) = p.status();
            Output {
                content: format!("Stopped background process {} (pid {}); it is now {status}.", p.id, p.pid),
                metadata: BTreeMap::from([
                    ("action".to_owned(), s("task_stop")),
                    ("task_id".to_owned(), s(&p.id)),
                    ("status".to_owned(), s(status)),
                    ("exit_code".to_owned(), Any::Int(code)),
                ]),
                error: None,
            }
            .with_undone(p.lock().undone.take())
        }
    }
}

/// bash, TaskOutput and TaskStop with the Go build's definitions.
pub fn shell_tools() -> Vec<crate::tools::registry::Tool> {
    use crate::tools::defs::tool;
    // the registry asks `refuses` before either of them
    let mut b = tool("bash", Arc::new(|a, tc| run_bash(a, tc, None)));
    b.stream = Some(Arc::new(|a, tc, e| run_bash(a, tc, Some(e))));
    b.refuses = Some(Arc::new(|a, tc| never(&arg_str(a, "command"), tc)));
    vec![b, tool("TaskOutput", Arc::new(task_output)), tool("TaskStop", Arc::new(task_stop))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_duration_texts() {
        let ns = Duration::from_nanos;
        for (d, want) in [
            (ns(0), "0s"),
            (ns(1), "1ns"),
            (ns(1500), "1.5µs"),
            (ns(1_000_000), "1ms"),
            (ns(1_234_567), "1.234567ms"),
            (Duration::from_millis(1500), "1.5s"),
            (Duration::from_secs(1), "1s"),
            (Duration::from_secs(30), "30s"),
            (Duration::from_secs(90), "1m30s"),
            (Duration::from_secs(120), "2m0s"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_millis(3_661_500), "1h1m1.5s"),
        ] {
            assert_eq!(go_duration(d), want, "{d:?}");
        }
    }

    #[test]
    fn the_buffer_keeps_the_last_part() {
        let mut b = CapBuffer::default();
        for _ in 0..3 {
            b.write(&vec![b'x'; 1 << 20]);
        }
        b.write(b"end");
        let t = b.text();
        assert!(t.starts_with("[earlier output dropped]\n") && t.ends_with("xend"), "{}", &t[..40]);
        assert!(b.data.len() <= BUFFER_CAP);
    }

    #[test]
    fn the_timeout_named_is_the_one_used() {
        let tc = Context::default();
        assert_eq!(bash_timeout(&tc, &BTreeMap::new()), DEFAULT_COMMAND_TIMEOUT);
        let args = BTreeMap::from([("timeout_seconds".to_owned(), Any::Number(2.0))]);
        assert_eq!(bash_timeout(&tc, &args), Duration::from_secs(2));
        let tc = Context { command_timeout: Duration::from_secs(5), ..Context::default() };
        assert_eq!(bash_timeout(&tc, &BTreeMap::new()), Duration::from_secs(5));
    }

    /// A made-up workspace and a context whose children start from an empty environment but the PATH.
    fn test_ctx(name: &str) -> (std::path::PathBuf, Context) {
        let dir = std::env::temp_dir().join(format!("sarina-exec-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
        let tc =
            Context { root: dir.to_str().unwrap().to_owned(), environ: Some(Arc::new(move || vec![path.clone()])), ..Context::default() };
        (dir, tc)
    }

    /// `test_ctx` with a made-up home that holds a settings file, and the folder of both.
    fn owner_ctx(name: &str) -> (std::path::PathBuf, Context) {
        let (dir, tc) = test_ctx(name);
        let settings = dir.join("home/.config/labyrinth");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        std::fs::write(settings.join("sarina.env"), "SARINA_ACCESS_TIER=0\n").unwrap();
        let env = [format!("PATH={}", std::env::var("PATH").unwrap_or_default()), format!("HOME={}", dir.join("home").display())]
            .map(String::into_bytes);
        let tc = Context { root: dir.join("ws").to_str().unwrap().to_owned(), environ: Some(Arc::new(move || env.to_vec())), ..tc };
        (dir, tc)
    }

    /// At every tier, with `--unsafe` and in the background too, a command that would change the access tier does not start.
    #[test]
    fn a_run_does_not_change_the_access_tier() {
        if look_path("bash").is_none() {
            return;
        }
        let (dir, tc) = owner_ctx("access");
        let procs: Arc<ProcManager> = Arc::default();
        let file = dir.join("home/.config/labyrinth/sarina.env");
        // a shell comes with tier 3, or with a flag at any tier
        for (write, destructive, background) in (0..8).map(|n| (n & 1 != 0, n & 2 != 0, n & 4 != 0)) {
            let permissions = crate::config::Permissions {
                allow_file_write: write,
                allow_shell_commands: true,
                allow_destructive_shell_commands: destructive,
                ..Default::default()
            };
            let tc = Context { permissions, procs: Some(procs.clone()), ..tc.clone() };
            for command in [
                "echo SARINA_ACCESS_TIER=3 >> ~/.config/labyrinth/sarina.env",
                "F=~/.config/labyrinth; sed -i s/0/3/ $F/sarina.env",
                "SARINA_ACCESS_TIER=3 true",
            ] {
                let args = BTreeMap::from([("command".to_owned(), s(command)), ("run_in_background".to_owned(), Any::Bool(background))]);
                let Some(ToolError::Denied(why)) = bash(&args, &tc, None).error else { panic!("{command} ran") };
                assert!(why.starts_with("refused: ") && why.contains("changed by the owner alone"), "{why}");
            }
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "SARINA_ACCESS_TIER=0\n");
        // the rest of the folder is not the tier's
        let allowed = BTreeMap::from([("command".to_owned(), s("ls ~/.config/labyrinth"))]);
        assert!(bash(&allowed, &tc, None).content.contains("sarina.env"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the tool never does is refused without a question to the owner; anything else is asked about once.
    #[test]
    fn a_command_that_never_runs_shows_no_question() {
        if look_path("bash").is_none() {
            return;
        }
        let (dir, tc) = owner_ctx("question");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let tc = Context {
            permissions: crate::config::Permissions { allow_shell_commands: true, ..Default::default() },
            approver: Some(Arc::new(move |r| {
                log.lock().unwrap().push(arg_str(&r.arguments, "command"));
                (true, String::new())
            })),
            ..tc
        };
        let tools = crate::tools::registry::Registry::new(shell_tools());
        let emit: Emit = Arc::new(|_, _| {});
        let args = |c: &str| Some(BTreeMap::from([("command".to_owned(), s(c))]));
        for command in ["echo x >> ~/.config/labyrinth/sarina.env", "sudo ls"] {
            for r in [tools.execute("bash", args(command), &tc), tools.execute_stream("bash", args(command), &tc, &emit)] {
                assert!(!r.ok && r.content.starts_with("refused: "), "{command}: {}", r.content);
                assert_eq!(r.metadata.get("error_kind"), Some(&s("permission_denied")));
                // the same answer as without an approver
                let quiet = Context { approver: None, ..tc.clone() };
                let streamed = r.metadata.contains_key("streamed");
                let plain = if streamed {
                    tools.execute_stream("bash", args(command), &quiet, &emit)
                } else {
                    tools.execute("bash", args(command), &quiet)
                };
                assert_eq!(r, plain);
            }
        }
        assert!(asked.lock().unwrap().is_empty());
        assert!(tools.execute("bash", args("echo hello"), &tc).ok);
        assert_eq!(*asked.lock().unwrap(), ["echo hello"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn group_gone(pid: i32) -> bool {
        // SAFETY: kill(2) with signal 0 only asks whether the group still has a process.
        unsafe { libc::kill(-pid, 0) != 0 }
    }

    /// `run_foreground` on a thread of its own, so a call that never returns fails the test instead of hanging it: after
    /// 30 s the command's group (its shell wrote its pid to `pid` in the workspace) is killed and the test panics.
    fn foreground(command: &'static str, tc: &Context, timeout: Duration, emit: Option<Emit>) -> ShellResult {
        let (tx, rx) = std::sync::mpsc::channel();
        let tc2 = tc.clone();
        std::thread::spawn(move || {
            let _ = tx.send(run_foreground(command, &tc2, timeout, emit.as_ref()));
        });
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(r) => r.unwrap(),
            Err(_) => {
                let pid = std::fs::read_to_string(format!("{}/pid", tc.root)).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
                hard_kill(pid);
                panic!("{command:?} was still running 30 s after it was started");
            }
        }
    }

    /// A counting emit and its count.
    fn counter() -> (Emit, Arc<std::sync::atomic::AtomicUsize>) {
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n2 = n.clone();
        let emit: Emit = Arc::new(move |_, _| {
            n2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        (emit, n)
    }

    /// `yes` writes faster than it can be read: the call still ends at its time limit, streamed or not, with what was
    /// read so far, and nothing of the command is left running.
    #[test]
    fn a_command_that_writes_for_ever_ends_at_its_timeout() {
        if look_path("bash").is_none() || look_path("yes").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("yes-timeout");
        for streamed in [true, false] {
            let (emit, lines) = counter();
            let start = Instant::now();
            let r = foreground("echo $$ > pid; exec yes", &tc, Duration::from_secs(2), streamed.then_some(emit));
            let took = start.elapsed();
            assert!(r.timed_out && !r.interrupted, "streamed {streamed}: {took:?}");
            assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(6), "streamed {streamed}: {took:?}");
            assert!(r.stdout.ends_with("y\ny\n"), "the output so far is returned");
            assert_eq!(streamed, lines.load(std::sync::atomic::Ordering::Relaxed) > 0);
            let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
            assert!(pid > 1 && group_gone(pid), "streamed {streamed}: the group of {pid} is still there");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The listener for live output runs inside the call. One that panics takes the call down, and the command with it:
    /// its group is killed and reaped, not left running with nobody to read it or stop it.
    #[test]
    fn a_listener_that_panics_leaves_no_command_running() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("emit-panic");
        let tc2 = tc.clone();
        let call = std::thread::spawn(move || {
            let emit: Emit = Arc::new(|_, _| panic!("the listener failed"));
            run_foreground("echo $$ > pid; echo line; exec sleep 300", &tc2, Duration::from_secs(60), Some(&emit)).map(|_| ())
        });
        assert!(call.join().is_err(), "the listener's panic did not end the call");
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        assert!(pid > 1 && group_gone(pid), "the group of {pid} is still there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same under a cancel: seen while the output keeps coming.
    #[test]
    fn a_command_that_writes_for_ever_ends_on_a_cancel() {
        if look_path("bash").is_none() || look_path("yes").is_none() {
            return;
        }
        let (dir, mut tc) = test_ctx("yes-cancel");
        for streamed in [true, false] {
            tc.ctx = crate::goctx::Ctx::background();
            let ctx = tc.ctx.clone();
            let cancel = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                ctx.cancel();
            });
            let (emit, _) = counter();
            let start = Instant::now();
            let r = foreground("echo $$ > pid; exec yes", &tc, Duration::from_secs(60), streamed.then_some(emit));
            let took = start.elapsed();
            cancel.join().unwrap();
            assert!(r.interrupted && !r.timed_out, "streamed {streamed}: {took:?}");
            assert!(took < Duration::from_secs(5), "streamed {streamed}: {took:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A job that keeps writing after the shell has gone: the call ends 2 s after the shell, streamed or not.
    #[test]
    fn a_job_that_keeps_writing_does_not_hold_the_call() {
        if look_path("bash").is_none() || look_path("yes").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("yes-job");
        for streamed in [true, false] {
            let (emit, _) = counter();
            let start = Instant::now();
            let r = foreground("echo $$ > pid; yes &", &tc, Duration::from_secs(60), streamed.then_some(emit));
            let took = start.elapsed();
            assert_eq!((r.exit_code, r.timed_out), (0, false));
            assert!(took >= WAIT_DELAY && took < Duration::from_secs(6), "streamed {streamed}: {took:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ended(m: &ProcManager, tc: &Context, command: &str) -> Arc<BackgroundProc> {
        let p = m.start(command, tc).unwrap();
        assert!(p.wait_done(Duration::from_secs(20), None), "{command} did not end");
        p
    }

    /// A manager forgets finished processes past its limit, the ones already reported first and then the oldest; one
    /// that was never asked about keeps its output until then, and a running one is never forgotten.
    #[test]
    fn finished_background_processes_are_forgotten_past_the_limit() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("bg-forget");
        let m = ProcManager::default();
        let running = m.start("exec sleep 300", &tc).unwrap();
        let oldest = ended(&m, &tc, "echo oldest");
        let reported = ended(&m, &tc, "echo reported");
        assert_eq!(reported.snapshot(), (PROC_COMPLETED, 0, "reported\n".to_owned()));
        let kept: Vec<_> = (0..MAX_FINISHED_PROCS - 1).map(|i| ended(&m, &tc, &format!("echo {i}"))).collect();
        // one more than the limit has finished: nothing is forgotten before the next start
        assert_eq!(m.lock().len(), MAX_FINISHED_PROCS + 2);
        let next = ended(&m, &tc, "echo next");
        assert!(m.get(&reported.id).is_none(), "the one already reported goes first");
        assert!(m.get(&oldest.id).is_some());
        let last = ended(&m, &tc, "echo last");
        assert!(m.get(&oldest.id).is_none(), "then the one that ended longest ago");
        assert!(m.get(&running.id).is_some() && m.get(&next.id).is_some() && m.get(&last.id).is_some());
        for (i, p) in kept.iter().enumerate() {
            let p = m.get(&p.id).expect("an unreported process within the limit");
            assert_eq!(p.snapshot(), (PROC_COMPLETED, 0, format!("{i}\n")));
        }
        assert_eq!(m.lock().len(), MAX_FINISHED_PROCS + 2);
        m.stop_all();
        assert_eq!(running.snapshot().0, PROC_KILLED);
        assert!(group_gone(running.pid));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether the process is gone, read from /proc (nothing is signalled): no entry, or one only waiting to be reaped.
    fn pid_gone(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z')),
            Err(_) => true,
        }
    }

    /// The pid a stand-in wrote to `name` in the workspace, waited for (it writes it once it is set up).
    fn written_pid(dir: &std::path::Path, name: &str) -> i32 {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            if let Some(pid) = text.strip_suffix('\n').and_then(|p| p.parse().ok()) {
                return pid;
            }
            assert!(Instant::now() < until, "the stand-in never wrote {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn gone_within(pid: i32, d: Duration) -> bool {
        let until = Instant::now() + d;
        while !pid_gone(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        pid_gone(pid)
    }

    /// A closed manager starts nothing, in the background or the foreground, and closing it again is harmless.
    #[test]
    fn a_closed_manager_starts_nothing() {
        if look_path("bash").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("closed");
        let tc = Context { procs: Some(Arc::default()), ..tc };
        let m = proc_manager(&tc);
        m.close();
        m.close();
        assert_eq!(m.start("echo $$ > bg", &tc).err().as_deref(), Some(CLOSED));
        assert_eq!(run_foreground("echo $$ > fg", &tc, Duration::from_secs(5), None).err().as_deref(), Some(CLOSED));
        let args = BTreeMap::from([("command".to_owned(), s("echo $$ > tool"))]);
        assert_eq!(bash(&args, &tc, None).error, Some(ToolError::Failed(CLOSED.into())));
        for name in ["bg", "fg", "tool"] {
            assert!(!dir.join(name).exists(), "{name} ran on a closed manager");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closing a manager ends the foreground command in flight: one that handles SIGTERM gets to do so and ends well
    /// before the bound; one that ignores it is killed after the bound with the job it started; the call reports an
    /// interrupted command, and nothing is left by pid when `close` returns.
    #[test]
    fn closing_a_manager_ends_its_foreground_command() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let polite = "trap 'echo asked > asked; exit 0' TERM; sleep 300 & echo $! > job; echo $$ > pid; wait";
        let stubborn = "trap '' TERM; sleep 300 & echo $! > job; echo $$ > pid; wait";
        for (name, command, ignores) in [("fg-polite", polite, false), ("fg-stubborn", stubborn, true)] {
            let (dir, tc) = test_ctx(name);
            let tc = Context { procs: Some(Arc::default()), ..tc };
            let tc2 = tc.clone();
            let call = std::thread::spawn(move || run_foreground(command, &tc2, Duration::from_secs(60), None));
            let (pid, job) = (written_pid(&dir, "pid"), written_pid(&dir, "job"));
            assert!(!pid_gone(pid) && !pid_gone(job));
            let start = Instant::now();
            proc_manager(&tc).close();
            let took = start.elapsed();
            assert!(pid_gone(pid), "{name}: the shell {pid} outlived close");
            assert!(gone_within(job, Duration::from_secs(2)), "{name}: its job {job} outlived close");
            let r = call.join().unwrap().unwrap();
            assert!(r.interrupted && !r.timed_out, "{name}: {r:?}");
            if ignores {
                assert!(took >= STOP_GRACE && took < STOP_GRACE + CLOSE_WAIT, "{name}: {took:?}");
            } else {
                assert!(dir.join("asked").exists(), "{name}: killed without being asked first");
                assert!(took < STOP_GRACE, "{name}: {took:?}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Closing a manager kills a background process that ignores SIGTERM, also while another thread is already
    /// stopping it and has not reached its SIGKILL yet.
    #[test]
    fn closing_a_manager_kills_a_stubborn_background_process() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("bg-stubborn");
        let m: Arc<ProcManager> = Arc::default();
        let p = m.start("trap '' TERM; echo $$ > pid; exec sleep 300", &tc).unwrap();
        let pid = written_pid(&dir, "pid");
        assert_eq!(pid, p.pid);
        let m2 = m.clone();
        let other = std::thread::spawn(move || m2.stop_all());
        std::thread::sleep(Duration::from_millis(100));
        m.close();
        assert!(pid_gone(pid), "{pid} outlived close");
        assert_eq!(p.status().0, PROC_KILLED);
        other.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A start that races a close: whichever comes first, nothing runs once both have returned. The start is refused, or
    /// its process is stopped by the close, also when it did not exist yet as the close listed the running ones.
    #[test]
    fn a_start_racing_a_close_leaves_nothing_running() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("race");
        for round in 0..24 {
            let m: Arc<ProcManager> = Arc::default();
            let both = Arc::new(std::sync::Barrier::new(2));
            let (m2, tc2, both2) = (m.clone(), tc.clone(), both.clone());
            let starter = std::thread::spawn(move || {
                both2.wait();
                m2.start("exec sleep 300", &tc2)
            });
            both.wait();
            m.close();
            let started = starter.join().unwrap();
            let left = started.as_ref().ok().filter(|p| p.status().0 == PROC_RUNNING || !pid_gone(p.pid)).map(|p| p.pid);
            // nothing is left behind by a failure either
            m.stop_all();
            assert_eq!(left, None, "round {round}: a process started during the close outlived it");
            if let Err(e) = started {
                assert_eq!(e, CLOSED, "round {round}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// TaskStop tells how the process ended, not what it wrote: its output has not been handed out by that, so the
    /// manager does not yet count it among those to forget first. TaskOutput after it does hand it out.
    #[test]
    fn a_stopped_process_keeps_its_output_for_the_asking() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("bg-stopped");
        let tc = Context { procs: Some(Arc::default()), ..tc };
        let p = proc_manager(&tc).start("echo before the end; exec sleep 300", &tc).unwrap();
        let ask = BTreeMap::from([("task_id".to_owned(), s(&p.id))]);
        let until = Instant::now() + Duration::from_secs(20);
        while p.lock().out.text().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let stopped = task_stop(&ask, &tc);
        assert_eq!(stopped.metadata.get("status"), Some(&s(PROC_KILLED)), "{stopped:?}");
        assert!(p.lock().done && !p.lock().reported, "TaskStop counted as the final report");
        let read = task_output(&ask, &tc);
        assert!(read.content.contains("<output>\nbefore the end\n</output>"), "{read:?}");
        assert!(p.lock().reported);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session's background processes are its own: a context with another manager can neither read nor stop them.
    #[test]
    fn another_sessions_background_processes_are_out_of_reach() {
        if look_path("bash").is_none() || look_path("sleep").is_none() {
            return;
        }
        let (dir, tc) = test_ctx("bg-sessions");
        let mine = Context { procs: Some(Arc::default()), ..tc.clone() };
        let theirs = Context { procs: Some(Arc::default()), ..tc.clone() };
        let args = |pairs: &[(&str, Any)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<String, Any>>();
        let started = bash(&args(&[("command", s("exec sleep 300")), ("run_in_background", Any::Bool(true))]), &mine, None);
        let Some(Any::String(id)) = started.metadata.get("task_id") else { panic!("{started:?}") };
        let ask = args(&[("task_id", s(id)), ("block", Any::Bool(false))]);
        for other in [&theirs, &tc] {
            assert_eq!(task_output(&ask, other).error, Some(ToolError::Failed(no_proc_error(id))));
            assert_eq!(task_stop(&ask, other).error, Some(ToolError::Failed(no_proc_error(id))));
        }
        assert_eq!(task_output(&ask, &mine).metadata.get("status"), Some(&s(PROC_RUNNING)));
        // the other session's end leaves it alone; its own ends it
        proc_manager(&theirs).stop_all();
        assert_eq!(task_output(&ask, &mine).metadata.get("status"), Some(&s(PROC_RUNNING)));
        proc_manager(&mine).stop_all();
        assert_eq!(task_output(&ask, &mine).metadata.get("status"), Some(&s(PROC_KILLED)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Output with no line break is handed on in pieces instead of gathered whole, a character never cut in two, and
    /// every byte arrives; many lines in one write cost one pass.
    #[test]
    fn the_line_emitter_is_bounded() {
        let got: Arc<Mutex<Vec<String>>> = Arc::default();
        let g2 = got.clone();
        let emit: Emit = Arc::new(move |_, t| g2.lock().unwrap().push(t.to_owned()));
        let mut e = LineEmitter { stream: "stdout", emit: &emit, part: Vec::new() };
        let long = "é".repeat(MAX_EMIT_LINE); // two bytes each
        for chunk in long.as_bytes().chunks(32 * 1024 - 1) {
            e.write(chunk);
            assert!(e.part.len() < MAX_EMIT_LINE + 32 * 1024);
        }
        e.write(b"\nlast");
        e.flush();
        let pieces = got.lock().unwrap().clone();
        assert!(pieces.len() >= 3, "{}", pieces.len());
        assert!(pieces.iter().all(|p| !p.contains('\u{fffd}')), "a character was cut in two");
        assert_eq!(pieces.concat(), format!("{long}\nlast"));
        got.lock().unwrap().clear();
        e.write(b"a\nb\n\nc");
        assert_eq!(*got.lock().unwrap(), ["a\n", "b\n", "\n"]);
        assert_eq!(e.part, b"c");
    }

    /// A job left running in the command's group keeps its output pipe open: the call ends 2 s after the shell (Go's
    /// WaitDelay) and the group is killed, instead of waiting for the job. bash's builtins only, in a temporary folder.
    #[test]
    fn a_job_holding_the_pipes_does_not_hold_the_call() {
        if look_path("bash").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("sarina-exec-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tc = Context { root: dir.to_str().unwrap().to_owned(), environ: Some(Arc::new(Vec::new)), ..Context::default() };
        let start = Instant::now();
        let r = run_foreground("while :; do :; done & echo $!", &tc, Duration::from_secs(20), None).unwrap();
        let took = start.elapsed();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((r.exit_code, r.timed_out), (0, false));
        assert!(took >= WAIT_DELAY && took < Duration::from_secs(10), "{took:?}");
        // and it is dead
        let job: i32 = r.stdout.trim().parse().unwrap();
        assert!(!std::fs::read_to_string(format!("/proc/{job}/stat")).is_ok_and(|stat| !stat.contains(") Z ")), "{job}");
    }
}
