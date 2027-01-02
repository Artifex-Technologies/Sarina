//! Go: `cli/chat.go`, `slash.go`, `plancmd.go`, the conversation parts of `skillcmd.go`, `tiercmd.go` (`tierRouter`,
//! `stdinConfirm`, `linesConfirm`, `/tier`) and `memorycmd.go` (`memory-review`, the review when a conversation ends):
//! `sarina chat`, `sarina resume`, `sarina skill list|run` and `sarina memory-review`, on `agent::run`.
//!
//! The agent gets every tool the Go build offers by default (the built-ins, memory, Limbo, and `sarina_doctor`:
//! `doctor_tool`), the reverse-engineering set with SARINA_REVERSE=on, quantum_sim with SARINA_QUANTUM=on, the system set
//! (`sysinfo`) with SARINA_SYSTEM=on, the crypto and stego tools with SARINA_CRYPTO=on and the Trachtenberg tool with
//! SARINA_MATH=on, the vault tools with SARINA_VAULT set, the forge's with SARINA_FORGE=on (the last set ported, 2026-11-17:
//! the gate that handed a chat with an unported set on to the Go build is gone). SARINA_CRYPTO=auto and SARINA_MATH=auto
//! are decided from the question first (`sarina-rs`'s main, as Go's `cli.Main`; [`question_words`]), and for `resume`
//! from the sets a run noted the session using ([`resumed_sets`]; a conversation notes them as the model calls their
//! tools, `Chat::converse`).
//!
//! Not Go's, so that a conversation pays only for what its tool list can use: MCP servers the list cannot name are not
//! started ([`crate::mcp::manager::reachable`]), skills are not read when it names no skill tool, and the `skill` tool
//! lists a skill only when the tools it needs are registered (`Chat::agent`).
//!
//! With `SARINA_TOOLSETS=auto` ([`crate::tools::sets`]) the sets are loaded per message instead: the entry point decides
//! nothing, an MCP server starts only when its set is loaded ([`LazyMcp`]), and what was said (SARINA_SAID, when the
//! voice program sets it) is what the sets' rules judge.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::chatopts::ChatOpts;
use super::{Env, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};
use crate::agent::run::{
    Agent, Options as AgentOptions, PlanDecision, RunResult, PLAN_APPROVE, PLAN_REJECT, PLAN_REVISE, STOP_BACKEND_ERROR,
    STOP_BUDGET_EXCEEDED, STOP_INTERRUPTED, STOP_MAX_TURNS, STOP_PLAN_PENDING, STOP_PROMPT_TOO_LONG,
};
use crate::agent::Event;
use crate::config::ModelConfig;
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::goflag::HELP;
use crate::gotext;
use crate::llm::Completer;
use crate::session::Session;
use crate::skills::discover::Catalog;
use crate::skills::recall::Library;
use crate::tiers::router::Router;
use crate::tools::registry::{Builder, Context, Output, Tool};

/// The tools that read skills.
const SKILL_TOOLS: [&str; 3] =
    [crate::skills::tool::TOOL_NAME, crate::skills::tool::SECTION_TOOL_NAME, crate::skills::tool::SEARCH_TOOL_NAME];

pub const EXIT_PLAN_PENDING: i32 = 3;
pub const EXIT_INTERRUPTED: i32 = 130;

/// Go's `DraftWithdrawn`: printed in a streamed reply where a check sent the draft back.
pub const DRAFT_WITHDRAWN: &str = "\u{1e}draft withdrawn\u{1e}";

// ---- output ------------------------------------------------------------------------------------------------------------

/// Where a conversation writes: the Env's sink (or its buffers), shared with the event hook and the confirmations.
#[derive(Clone)]
struct Io(Arc<Mutex<Env>>);

impl Io {
    fn out(&self, s: &str) {
        let mut e = self.0.lock().unwrap_or_else(|p| p.into_inner());
        e.stdout.extend_from_slice(s.as_bytes());
        e.flush();
    }
    fn err(&self, s: &str) {
        let mut e = self.0.lock().unwrap_or_else(|p| p.into_inner());
        e.stderr.extend_from_slice(s.as_bytes());
        e.flush();
    }
    fn outln(&self, s: &str) {
        self.out(&format!("{s}\n"));
    }
    fn errln(&self, s: &str) {
        self.err(&format!("{s}\n"));
    }
    /// Whether standard output (1) or error (2) is a terminal.
    fn on_terminal(&self, fd: usize) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).screens[fd - 1].is_some()
    }
}

// ---- Ctrl-C ---------------------------------------------------------------------------------------------------------

/// What the interactive loop waits for: a line, the end of input, or Ctrl-C.
enum Input {
    Line(String),
    Eof,
    Interrupt,
}

/// Ctrl-C (Go's `env.Interrupts`): while a turn runs it cancels the turn; otherwise, and while a question to the operator
/// waits during a turn, it reaches whoever waits for input.
struct Interrupts {
    turn: Mutex<Option<Ctx>>,
    asking: AtomicBool,
    tx: Mutex<Option<Sender<Input>>>,
}

/// The signals that stop a chat, but one this program was started without (`nohup`).
fn stop_signals() -> libc::sigset_t {
    // SAFETY: a signal set and an action built and used locally; with no new action sigaction only reads the old one.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(signal, std::ptr::null(), &mut old) == 0 && old.sa_sigaction != libc::SIG_IGN {
                libc::sigaddset(&mut set, signal);
            }
        }
        set
    }
}

impl Interrupts {
    fn new() -> Arc<Interrupts> {
        Arc::new(Interrupts { turn: Mutex::new(None), asking: AtomicBool::new(false), tx: Mutex::new(None) })
    }

    /// The signals blocked in every thread, and one thread that takes them (as Go's signal.Notify, the default action is
    /// gone).
    fn install(self: &Arc<Self>) {
        let set = stop_signals();
        // SAFETY: the set is a local; pthread_sigmask on the calling thread only.
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) };
        let me = self.clone();
        std::thread::spawn(move || loop {
            let mut sig: libc::c_int = 0;
            // SAFETY: as above; sigwait fills `sig`.
            let r = unsafe { libc::sigwait(&set, &mut sig) };
            if r == 0 && sig != libc::SIGINT {
                // told to end, or its terminal is closed: what runs ends with it, and is looked at
                crate::tools::exec::close_all();
                crate::tools::tierwatch::last_look();
                std::process::exit(128 + sig);
            }
            if r == 0 {
                me.fire();
            }
        });
    }

    fn fire(&self) {
        let running = self.turn.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(ctx) = &running {
            ctx.cancel();
        }
        if running.is_none() || self.asking.load(Ordering::SeqCst) {
            if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                let _ = tx.send(Input::Interrupt);
            }
        }
    }

    /// Runs `f` as a turn: Ctrl-C cancels its context.
    fn turn<T>(&self, f: impl FnOnce(&Ctx) -> T) -> T {
        let ctx = Ctx::background();
        *self.turn.lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx.clone());
        let r = f(&ctx);
        *self.turn.lock().unwrap_or_else(|p| p.into_inner()) = None;
        r
    }
}

// ---- reading the operator's answers -----------------------------------------------------------------------------------

/// Go's `bufio.Reader` over standard input: reads of up to 4096 bytes, so a reader may take more than one line from a
/// pipe (and another reader then sees what is left), as each of Go's `stdinConfirm`s does.
pub(crate) struct StdinLines {
    buf: Vec<u8>,
    eof: bool,
}

impl StdinLines {
    pub(crate) fn new() -> StdinLines {
        StdinLines { buf: Vec::new(), eof: false }
    }

    /// Go's `ReadString('\n')`: a line with its newline, or what is left at the end.
    pub(crate) fn read_line(&mut self) -> (Vec<u8>, bool) {
        loop {
            if let Some(i) = self.buf.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                return (line, true);
            }
            if self.eof {
                return (std::mem::take(&mut self.buf), false);
            }
            let mut chunk = [0u8; 4096];
            // fd 0 read directly: Rust's own stdin buffer would take more than Go's 4096
            let mut f = std::mem::ManuallyDrop::new(unsafe_stdin());
            match f.read(&mut chunk) {
                Ok(0) | Err(_) => self.eof = true,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }
}

fn unsafe_stdin() -> std::fs::File {
    use std::os::fd::FromRawFd;
    // SAFETY: fd 0 is this process's standard input; the File is never dropped (ManuallyDrop), so it is not closed.
    unsafe { std::fs::File::from_raw_fd(0) }
}

/// Go's `stdinConfirm`: the question on stderr, one line read from standard input; yes is "y" or "yes".
fn stdin_confirm(io: &Io) -> Arc<dyn Fn(&str) -> bool + Send + Sync> {
    let reader = Arc::new(Mutex::new(StdinLines::new()));
    let io = io.clone();
    let io = Arc::new(Mutex::new(io));
    Arc::new(move |prompt: &str| {
        io.lock().unwrap_or_else(|p| p.into_inner()).err(prompt);
        let (line, _) = reader.lock().unwrap_or_else(|p| p.into_inner()).read_line();
        let a = gotext::to_lower(gotext::trim_space(&gotext::lossy(&line)));
        a == "y" || a == "yes"
    })
}

/// The interactive input: one thread reads lines (Go's goroutine) into the channel the loop, the plan question and the
/// confirmations read.
struct Lines {
    rx: Mutex<Receiver<Input>>,
    /// The input has ended. The reading thread says so once and is gone, and the channel stays open after it (Ctrl-C
    /// writes to it too), so whoever asks again is told from here: the plan question that met the end of input left
    /// the prompt after it waiting for ever.
    ended: AtomicBool,
}

impl Lines {
    fn start(ints: &Arc<Interrupts>) -> Arc<Lines> {
        let (tx, rx) = std::sync::mpsc::channel();
        *ints.tx.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx.clone());
        std::thread::spawn(move || {
            let mut r = StdinLines::new();
            loop {
                let (line, nl) = r.read_line();
                if !line.is_empty() {
                    let mut s = gotext::lossy(&line);
                    while s.ends_with('\n') || s.ends_with('\r') {
                        s.pop();
                    }
                    if tx.send(Input::Line(s)).is_err() {
                        return;
                    }
                }
                if !nl {
                    let _ = tx.send(Input::Eof);
                    return;
                }
            }
        });
        Arc::new(Lines { rx: Mutex::new(rx), ended: AtomicBool::new(false) })
    }

    fn next(&self) -> Input {
        if self.ended.load(Ordering::SeqCst) {
            return Input::Eof;
        }
        let got = self.rx.lock().unwrap_or_else(|p| p.into_inner()).recv().unwrap_or(Input::Eof);
        if matches!(got, Input::Eof) {
            self.ended.store(true, Ordering::SeqCst);
        }
        got
    }
}

/// Go's `linesConfirm`: the question on stdout, the answer from the interactive input; Ctrl-C is a no.
fn lines_confirm(io: &Io, lines: &Arc<Lines>, ints: &Arc<Interrupts>) -> Arc<dyn Fn(&str) -> bool + Send + Sync> {
    let io = Arc::new(Mutex::new(io.clone()));
    let lines = lines.clone();
    let ints = ints.clone();
    Arc::new(move |prompt: &str| {
        let io = io.lock().unwrap_or_else(|p| p.into_inner()).clone();
        io.out(prompt);
        ints.asking.store(true, Ordering::SeqCst);
        let got = lines.next();
        ints.asking.store(false, Ordering::SeqCst);
        match got {
            Input::Line(l) => {
                let a = gotext::to_lower(gotext::trim_space(&l));
                a == "y" || a == "yes"
            }
            Input::Interrupt => {
                io.outln("");
                false
            }
            Input::Eof => false,
        }
    })
}

/// What the operator is shown of a plan before the decision. Not Go's (it wrote the plan as it came): the plan is a
/// model's text, so it goes through [`gotext::visible`]; an escape sequence in it cannot take a step off the screen
/// that is then approved unseen, and the operator is told when something was written out.
pub fn plan_shown(plan: &str) -> String {
    let shown = gotext::visible(plan);
    let note = if shown == plan {
        ""
    } else {
        "(The plan contains characters that don't show in a terminal. They're written out above, like \\x1b or \\u{202e}. A backslash in the plan itself is shown twice.)\n"
    };
    format!("\n--- the plan, waiting for your decision ---\n{shown}\n-------------------------------------------\n{note}")
}

/// Go's `askPlanDecision`: the plan shown ([`plan_shown`]), a decision read; no answer leaves the plan pending.
fn ask_plan_decision(io: &Io, lines: &Lines, ints: &Interrupts, plan: &str) -> PlanDecision {
    io.out(&plan_shown(plan));
    let read = |prompt: &str| -> Option<String> {
        io.out(prompt);
        ints.asking.store(true, Ordering::SeqCst);
        let got = lines.next();
        ints.asking.store(false, Ordering::SeqCst);
        match got {
            Input::Line(l) => Some(gotext::trim_space(&l).to_owned()),
            Input::Interrupt => {
                io.outln("");
                None
            }
            Input::Eof => None,
        }
    };
    loop {
        let Some(ans) = read("Approve, revise, or reject? [a/r/j] ") else { return PlanDecision::default() };
        match gotext::to_lower(&ans).as_str() {
            "a" | "approve" | "y" | "yes" => return PlanDecision { action: PLAN_APPROVE.into(), feedback: String::new() },
            "j" | "reject" | "n" | "no" => return PlanDecision { action: PLAN_REJECT.into(), feedback: String::new() },
            "r" | "revise" => {
                let Some(fb) = read("What should change? ") else { return PlanDecision::default() };
                return PlanDecision { action: PLAN_REVISE.into(), feedback: fb };
            }
            _ => {}
        }
    }
}

// ---- the agent ---------------------------------------------------------------------------------------------------------

/// A command's state (the rest of Go's `opts`).
pub struct Chat {
    pub o: ChatOpts,
    io: Io,
    getenv: Arc<dyn Fn(&str) -> String + Send + Sync>,
    home: String,
    cat: Option<Arc<Catalog>>,
    lib: Option<Arc<Library>>,
    router: Option<Arc<Router>>,
    client: Option<Arc<dyn Completer>>,
    mcp: Option<crate::mcp::manager::Manager>,
    /// the MCP servers of a session on `SARINA_TOOLSETS=auto`, each started when its set is loaded
    mcp_lazy: Option<Arc<LazyMcp>>,
    no_slash: bool,
    auto_review: bool,
    /// Ctrl-C, taken before any thread starts (MCP servers' readers, the model clients) so none of them gets it
    ints: Arc<Interrupts>,
}

fn trust_fn() -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let c = Arc::new(crate::trust::Checker::new(crate::trust::default_dir(&|k: &str| std::env::var(k).unwrap_or_default()).as_bytes()));
    Arc::new(move |p: &str| c.refuse(p.as_bytes()))
}

impl Chat {
    fn new(name: &'static str, env: &mut Env) -> Chat {
        let getenv: Arc<dyn Fn(&str) -> String + Send + Sync> = match &env.getenv {
            Some(g) => {
                let g = g.clone();
                Arc::new(move |k: &str| g(k))
            }
            None => Arc::new(|k: &str| Env::default().getenv(k)),
        };
        let o = ChatOpts::new(name, &*getenv);
        let home = env.home.clone();
        let io = Io(Arc::new(Mutex::new(std::mem::take(env))));
        let ints = Interrupts::new();
        ints.install();
        Chat {
            o,
            io,
            getenv,
            home,
            cat: None,
            lib: None,
            router: None,
            client: None,
            mcp: None,
            mcp_lazy: None,
            no_slash: false,
            auto_review: false,
            ints,
        }
    }

    /// Hands the output back to the caller's Env.
    fn finish(self, env: &mut Env, code: i32) -> i32 {
        if let Some(m) = &self.mcp {
            m.close();
        }
        if let Some(m) = &self.mcp_lazy {
            m.close();
        }
        let mut e = self.io.0.lock().unwrap_or_else(|p| p.into_inner());
        e.flush();
        *env = std::mem::take(&mut *e);
        code
    }

    fn home_dir(&self) -> String {
        crate::testguard::checked_home(if self.home.is_empty() { (self.getenv)("HOME") } else { self.home.clone() })
    }

    /// Go's `catalog`: skills discovered once; what the operator must know goes to stderr.
    fn catalog(&mut self) -> Arc<Catalog> {
        if let Some(c) = &self.cat {
            return c.clone();
        }
        let cwd = self.o.fs.str("cwd");
        let ws = crate::gopath::abs(cwd.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or(cwd);
        let g = self.getenv.clone();
        let cat = crate::skills::discover::discover(&crate::skills::discover::Options {
            home: self.home_dir(),
            getenv: Some(Arc::new(move |k: &str| g(k))),
            workspace: ws,
            trust_workspace: self.o.fs.is_true("trust-workspace-skills"),
            scanner: None,
            system_dir: String::new(),
            trust: Some(trust_fn()),
        });
        for n in &cat.notices {
            self.io.errln(&format!("[notice] {n}"));
        }
        for c in &cat.collisions {
            self.io.errln(&format!("[skills] there are two skills named {}. Using {}, not {}", gotext::quote(&c.name), c.kept, c.shadowed));
        }
        if !cat.problems.is_empty() {
            self.io.errln(&format!("[skills] skill files that weren't loaded: {}. To see why, run: sarina skill list", cat.problems.len()));
        }
        let cat = Arc::new(cat);
        self.cat = Some(cat.clone());
        cat
    }

    /// Go's `library`: the long skills' search, with the local embedding model.
    fn library(&mut self) -> Arc<Library> {
        if let Some(l) = &self.lib {
            return l.clone();
        }
        let cat = self.catalog();
        let emb = crate::embed::default_embedder(&*self.getenv);
        let lib =
            Arc::new(Library::new(cat, Some(Arc::new(emb)), &crate::skills::recall::default_index_dir(&*self.getenv, &self.home_dir())));
        self.lib = Some(lib.clone());
        lib
    }

    /// Go's `tierRouter`: the operator's tiers, or None (only the local backend).
    fn tier_router(&mut self, m: &ModelConfig, client: Box<dyn Completer>, rt: &crate::config::RuntimeConfig) -> Option<Arc<Router>> {
        use crate::tiers::config::{from_escalation, load};
        let g = self.getenv.clone();
        let (mut cfg, err) = load(&self.home, Some(&*g));
        if let Some(e) = err {
            self.io.errln(&format!("[tier] your tiers file can't be used, so Sarina only uses the local model: {e}"));
            return None;
        }
        if let Some(mut eo) = self.o.escalation() {
            eo.accept_edits = rt.permissions.allow_file_write || rt.permissions.allow_shell_commands;
            eo.extra_dirs = Some(rt.additional_working_directories.clone());
            cfg = from_escalation(&cfg, &crate::config::EscalationConfig::default(), &eo, Some(&*g));
        }
        for w in cfg.warnings.clone().unwrap_or_default() {
            self.io.errln(&format!("[tier] warning: {w}"));
        }
        if !cfg.multi() {
            return None;
        }
        let g2 = g.clone();
        Router::new(crate::tiers::router::Options {
            config: cfg,
            base: m.clone(),
            base_client: Some(client),
            getenv: Box::new(move |k: &str| g2(k)),
            workdir: rt.cwd.clone(),
            wake: Some(crate::tiers::wake::new_wake(rt.permissions.clone(), rt.cwd.clone())),
            ..crate::tiers::router::Options::default()
        })
        .ok()
        .map(Arc::new)
    }

    /// Go's `startMCP`, but only the servers this session's tool list can name are started (`allow`: the allowlist; the
    /// policy's deny rules count too): the others are left out of the manager, so nothing starts them later either. With
    /// `lazy` (`SARINA_TOOLSETS=auto`) none is started here: each starts when its set is loaded ([`LazyMcp`]). The add-ons'
    /// servers come after the operator's files ([`crate::mcp::config::add_addons`]).
    fn start_mcp(
        &mut self,
        pol: &crate::policy::Policy,
        allow: Option<&[String]>,
        rt: &crate::config::RuntimeConfig,
        session_env: &BTreeMap<String, String>,
        lazy: bool,
        addons: &crate::addons::Catalog,
    ) -> Vec<Tool> {
        if !pol.trusted {
            // a spoken turn's standard error is kept silent, and this is the owner's own standing choice (`sarina mcp
            // list` says it)
            if gotext::trim_space(&(self.getenv)(crate::spoken::SAID)).is_empty() {
                self.io.errln("[notice] MCP servers are turned off: your policy file sets trusted=false");
            }
            return Vec::new();
        }
        let g = self.getenv.clone();
        let mut cfg = crate::mcp::config::load(&crate::mcp::config::LoadOptions {
            home: self.home_dir(),
            getenv: Some(Arc::new(move |k: &str| g(k))),
            workspace: rt.cwd.clone(),
            trust_workspace: self.o.fs.is_true("trust-workspace-mcp"),
            trust: Some(trust_fn()),
        });
        crate::mcp::config::add_addons(&mut cfg, addons);
        for n in &cfg.notices {
            self.io.errln(&format!("[notice] {n}"));
        }
        for p in &cfg.problems {
            self.io.errln(&format!("[mcp] {p}"));
        }
        let mut reachable =
            crate::mcp::manager::reachable(&cfg.servers, allow, &|name: &str| !pol.denied(name).is_empty(), &|start: &str| {
                pol.denies_all_starting(start)
            })
            .into_iter();
        cfg.servers.retain(|_| reachable.next().unwrap_or(false));
        if cfg.servers.is_empty() {
            return Vec::new();
        }
        let tc = Context { session_env: session_env.clone(), ..Context::default() };
        let env: Vec<String> = crate::tools::exec::child_env(&tc).into_iter().map(|b| gotext::lossy(&b)).collect();
        let o = crate::mcp::manager::Options {
            env,
            max_result_chars: rt.max_output_chars.max(0) as usize,
            init_timeout: std::time::Duration::ZERO,
            request_timeout: std::time::Duration::ZERO,
            spawn: None,
        };
        if lazy {
            self.mcp_lazy = Some(Arc::new(LazyMcp::new(crate::mcp::manager::Manager::lazy(Some(&cfg), o))));
            return Vec::new();
        }
        let mut mgr = crate::mcp::manager::Manager::new(Some(&cfg), o);
        mgr.connect(&Ctx::background());
        for p in &mgr.problems {
            self.io.errln(&format!("[mcp] {p}"));
        }
        let tools = mgr.tools();
        self.mcp = Some(mgr);
        tools
    }

    /// Go's `opts.agent`.
    fn agent(&mut self, stored: Option<&Session>) -> Result<Agent, String> {
        let tier = crate::config::access_tier_from_env(&|k: &str| std::env::var(k).unwrap_or_default());
        let (m, mut rt, allow) = match stored {
            Some(s) => {
                let (m, rt, allow, notes) = self.o.resumed(&*self.getenv, s, tier)?;
                for n in &notes {
                    self.io.errln(&format!("[notice] {n}"));
                }
                (m, rt, allow)
            }
            None => self.o.build(&*self.getenv, None, tier)?,
        };
        let base: Box<dyn Completer> = Box::new(crate::llm::client::Client::new(m.clone()));
        let mut client: Arc<dyn Completer> = Arc::new(crate::llm::client::Client::new(m.clone()));
        let mut tracker: Option<Arc<dyn crate::agent::run::TierTracker>> = None;
        self.router = self.tier_router(&m, base, &rt);
        if let Some(r) = &self.router {
            client = r.clone();
            tracker = Some(r.clone());
        }
        self.client = Some(client.clone());
        let g = self.getenv.clone();
        let trust = trust_fn();
        let pol = crate::policy::load(&crate::policy::Options {
            home: self.home_dir(),
            getenv: &*g,
            workspace: rt.cwd.clone(),
            trust: Some(&*trust),
        });
        if !pol.fatal.is_empty() {
            return Err(pol.fatal.join("; "));
        }
        for n in &pol.notices {
            self.io.errln(&format!("[notice] {n}"));
        }
        pol.apply_budget(&mut rt.budget_config);
        let mut session_env = BTreeMap::new();
        for name in &pol.safe_env {
            let v = g(name);
            if !v.is_empty() {
                session_env.insert(name.clone(), v);
            }
        }
        let pol = Arc::new(pol);
        let p2 = pol.clone();
        let auto = crate::tools::sets::mode(&*g)? == crate::tools::sets::Mode::Auto;
        // the add-ons (`SARINA_ADDONS_DIR`): a refused file is left out here and named by `sarina doctor`
        let addons = crate::addons::for_run(&*g, &self.home_dir(), &rt.cwd, &trust);
        // a spoken message (what was said, from the voice program): the add-ons' voice tools join the tool list
        // (`spoken::Spoken::widen`), so a chosen add-on's server can start and its tools be offered
        let said = g(crate::spoken::SAID);
        let mut spoken = crate::spoken::Spoken::new(&said, &addons.addons, auto, crate::gotime::Time::now_local().unix());
        if let Some(sp) = &mut spoken {
            sp.again = !g(crate::spoken::AGAIN).is_empty();
        }
        let allow = match &spoken {
            Some(sp) => sp.widen(allow),
            None => allow,
        };
        let mut builder = Builder {
            allowlist: allow.clone(),
            builtins: builtins_enabling(&addons.enables()),
            per_prompt: per_prompt(),
            deny: Some(Arc::new(move |t: &str| p2.denied(t))),
            ..Builder::default()
        };
        // what this session can offer at all: on the tool list (when one was given) and not denied by the policy. Both
        // hold for the whole session; the permissions and plan mode, which change what is offered now, are not asked.
        let offered = |name: &str| allow.as_ref().is_none_or(|l| l.iter().any(|n| n == name)) && pol.denied(name).is_empty();
        // no skill file is read for a session that cannot offer a skill tool (a spoken question's list names none); the
        // operator's /skill and `skill run` still read them when they are used
        let skills = SKILL_TOOLS.iter().any(|n| offered(n)).then(|| (self.catalog(), self.library()));
        let mcp_tools = self.start_mcp(&pol, allow.as_deref(), &rt, &session_env, auto, &addons);
        let lazy = self.mcp_lazy.clone();
        if let Some((cat, lib)) = skills {
            // a skill is listed only when the tools it names as needed are registered here (the `agent` tool is added
            // by the agent, in every conversation)
            let registered: std::collections::HashSet<String> = builder
                .builtins
                .iter()
                .chain(&mcp_tools)
                .chain(&builder.per_prompt)
                .map(|t| t.spec.name.as_str())
                .chain(SKILL_TOOLS)
                .chain([crate::agent::run::TOOL_AGENT])
                // on `auto` a server's tools are not listed before its set is loaded: a tool a skill needs counts when
                // it is named as a tool of a server this session may start
                .chain(
                    cat.skills
                        .iter()
                        .flat_map(|sk| sk.needs.iter().map(String::as_str))
                        .filter(|n| lazy.as_ref().is_some_and(|l| l.names(n))),
                )
                .filter(|n| offered(n))
                .map(str::to_owned)
                .collect();
            if let Some(t) = crate::skills::tool::skill_tool_for(cat.clone(), Some(lib.clone()), Some(&registered)) {
                builder.extra.push(t);
            }
            builder.extra.extend(crate::skills::tool::library_tools_for(cat, lib, Some(&registered)));
        }
        builder.extra.extend(mcp_tools);
        // a spoken message that asks for an app: the one tool that opens it (asked again, it was opened the first time)
        if !said.is_empty() && g(crate::spoken::AGAIN).is_empty() && offered(crate::openapp::TOOL) {
            builder.extra.extend(crate::openapp::tool(&said, g.clone()));
        }
        builder.sets = crate::tools::sets::for_session(&*g, lazy.map(|l| l as Arc<dyn crate::tools::sets::Lazy>), addons.addons)?;
        let profiles =
            crate::agents::load(&crate::agents::Options { home: self.home_dir(), getenv: &*g, trusted: pol.trusted, trust: Some(&*trust) });
        for p in &profiles.problems {
            self.io.errln(&format!("[agents] {p}"));
        }
        let g3 = g.clone();
        let mut a = Agent::new(AgentOptions {
            model: m,
            runtime: rt,
            client,
            tools: builder,
            prompt: crate::agent::prompt::PromptOptions {
                system: self.o.fs.str("system-prompt"),
                append: self.o.fs.str("append-system-prompt"),
                override_: self.o.fs.str("override-system-prompt"),
                // what the voice program decided a spoken message is about: the order of the system prompt's parts alone
                spoken: crate::spoken::route_of(&said, &g(crate::spoken::ROUTE)),
            },
            context_window: self.o.fs.num("context-window"),
            now: Arc::new(crate::gotime::Time::now_local),
            home: self.home.clone(),
            on_event: None,
            getenv: Arc::new(move |k: &str| g3(k)),
            discoverer: Some(Arc::new(crate::llm::discover::Discoverer::default())),
            scanner: None,
            tiers: tracker,
            session_env,
            parent_link: None,
            approver: None,
            confirm: None,
            subagents: Some(Arc::new(profiles)),
            procs: None,
        })?;
        // what was said, when the voice program names it, is what the first message's tool-set rules judge
        a.set_said(Some(said));
        // and what a chosen add-on brings to it: its rule, its prefetch
        a.set_spoken(spoken);
        Ok(a)
    }
}

/// The MCP servers of a session on `SARINA_TOOLSETS=auto`: one tool set each (`mcp__<server>`), its line in
/// `load_tools` from the definition's `description` (cleaned and cut), the server started only when the set is loaded.
pub struct LazyMcp {
    mgr: Mutex<crate::mcp::manager::Manager>,
    /// set, line, start of the tools' names, server
    sets: Vec<(String, String, String, String)>,
}

impl LazyMcp {
    fn new(mgr: crate::mcp::manager::Manager) -> LazyMcp {
        let mut sets: Vec<(String, String, String, String)> = Vec::new();
        for (name, description) in mgr.servers() {
            let set = crate::mcp::manager::set_name(&name);
            // two servers whose names read the same in a tool name: the first keeps the set
            if sets.iter().any(|(s, _, _, _)| *s == set) {
                continue;
            }
            let line = crate::tools::sets::clean_line(&description, &format!("the tools of the MCP server {}", gotext::quote(&name)));
            sets.push((set, line, crate::mcp::manager::exposed_start(&name), name));
        }
        LazyMcp { mgr: Mutex::new(mgr), sets }
    }

    /// Whether a tool name is one of a server's here.
    fn names(&self, tool: &str) -> bool {
        self.sets.iter().any(|(_, _, start, _)| tool.starts_with(start.as_str()))
    }

    fn close(&self) {
        self.mgr.lock().unwrap_or_else(|p| p.into_inner()).close();
    }
}

impl crate::tools::sets::Lazy for LazyMcp {
    fn sets(&self) -> Vec<(String, String, String)> {
        self.sets.iter().map(|(s, l, p, _)| (s.clone(), l.clone(), p.clone())).collect()
    }

    fn start(&self, set: &str) -> Result<Vec<Tool>, String> {
        let Some((_, _, _, server)) = self.sets.iter().find(|(s, _, _, _)| s == set) else {
            return Err(format!("no MCP server holds the set {}", gotext::quote(set)));
        };
        self.mgr.lock().unwrap_or_else(|p| p.into_inner()).connect_named(&Ctx::background(), server)
    }
}

/// Go's stable built-ins: the default tools and every provider's, in the Go build's order (go/cmd/sarina's
/// TestParityToolDefs records it): the file, shell, to-do and plan tools, memory, the reverse-engineering set with
/// SARINA_REVERSE=on and labyrinth-rea, council_ask with a council configured, Limbo, sarina_doctor, the forge's with
/// SARINA_FORGE=on, quantum_sim with SARINA_QUANTUM=on, the vault tools with
/// SARINA_VAULT set, and the system set with SARINA_SYSTEM=on.
pub fn builtins() -> Vec<Tool> {
    builtins_enabling(&std::collections::BTreeSet::new())
}

/// [`builtins`] with the compiled-in sets the session's add-ons switch on (`enables`, [`crate::addons`]).
pub fn builtins_enabling(enables: &std::collections::BTreeSet<String>) -> Vec<Tool> {
    let mut files = crate::tools::files::file_tools();
    let take = |v: &mut Vec<Tool>, n: &str| {
        let i = v.iter().position(|t| t.spec.name == n).expect("file tool");
        v.remove(i)
    };
    let mut out =
        vec![take(&mut files, "read_file"), take(&mut files, "list_dir"), take(&mut files, "write_file"), take(&mut files, "edit_file")];
    out.push(crate::tools::verify::check_code_tool());
    out.push(take(&mut files, "glob_search"));
    out.push(take(&mut files, "grep_search"));
    out.push(crate::tools::git::git_tool());
    out.extend(crate::tools::exec::shell_tools());
    out.extend(crate::tools::todo::todo_tools());
    out.extend(crate::tools::plan::plan_tools());
    out.extend(crate::memory::tools());
    out.extend(crate::reverse::tools(enables.contains("reverse")));
    out.extend(crate::council::tools());
    out.extend(crate::limbo::tools());
    out.push(doctor_tool());
    out.extend(crate::forge::tool::tools());
    out.extend(crate::quantum::tools());
    out.extend(crate::vault::tools::tools());
    out.extend(crate::sysinfo::tools());
    out
}

/// Go's per-question tools, after every other tool (the Builder's extra ones too), in Go's order: the crypto and stego
/// tools with SARINA_CRYPTO=on, the Trachtenberg tool with SARINA_MATH=on.
pub fn per_prompt() -> Vec<Tool> {
    let mut out = crate::cryptotools::tool::tools();
    out.extend(crate::stego::tool::tools());
    out.extend(crate::trachtenberg::tools());
    out
}

/// `sarina_doctor` (Go's `doctor.Tools`): the read-only check-up ([`crate::doctor`]) of the session's workspace and
/// session folder, its JSON list the answer, `doctor_failed` whether a check failed.
pub fn doctor_tool() -> Tool {
    crate::tools::defs::tool(
        "sarina_doctor",
        Arc::new(|_args: &BTreeMap<String, Any>, tc: &Context| {
            let o = crate::doctor::Options { cwd: tc.root.clone(), session_dir: tc.session_directory.clone(), ..Default::default() };
            let cs = crate::doctor::run(&tc.ctx, o);
            let mut md = BTreeMap::new();
            md.insert("doctor_failed".to_owned(), Any::Bool(crate::doctor::has_failure(&cs)));
            Output { content: crate::doctor::json(&cs), metadata: md, error: None }
        }),
    )
}

// ---- a turn and its report -------------------------------------------------------------------------------------------

/// Go's `chatIO.onEvent`: streamed text, withdrawn drafts, tool starts and tier lines as they happen.
fn event_hook(io: &Io, streamed: &Arc<AtomicBool>, started: &Arc<Mutex<Vec<String>>>) -> crate::agent::run::EventHook {
    // on a terminal the marker needs no character of its own, and a tool's name, which can be any text the model writes, no
    // second line
    let withdrawn = format!("\n[{}]\n", if io.on_terminal(1) { "draft withdrawn" } else { DRAFT_WITHDRAWN });
    let one_line = io.on_terminal(2);
    let io = Arc::new(Mutex::new(io.clone()));
    let streamed = streamed.clone();
    let started = started.clone();
    // whether the model call under way has streamed more than white space: a reply the loop finds empty can still have
    // streamed reasoning (a think block, often left open), which the answer asked for next must not be read as part of
    let drafted = AtomicBool::new(false);
    Arc::new(move |e: &Event| {
        let io = io.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let s = |k: &str| e.get(k).map(crate::session::sprint).unwrap_or_else(|| "<nil>".into());
        // the model's text without the marker's character (U+001E): a draft-withdrawn marker in the stream is only ever
        // one written here, so a reader (the spoken-question program) can start the corrected draft wherever it stands
        let model = |k: &str| s(k).replace('\u{1e}', "");
        if let Some(Any::String(t)) = e.get("type") {
            match t.as_str() {
                "turn_start" => drafted.store(false, Ordering::SeqCst),
                "content_delta" => {
                    streamed.store(true, Ordering::SeqCst);
                    let delta = model("delta");
                    if !gotext::trim_space(&delta).is_empty() {
                        drafted.store(true, Ordering::SeqCst);
                    }
                    io.out(&delta);
                }
                // the model is asked again after a reply with no answer in it: what that reply streamed is withdrawn, so
                // the next answer starts a draft of its own (white space alone needs no marker: nothing of it is read)
                "empty_reply_retry" => {
                    if drafted.load(Ordering::SeqCst) {
                        io.out(&withdrawn);
                    }
                }
                "claim_check" => {
                    if streamed.load(Ordering::SeqCst) {
                        io.out(&withdrawn);
                    }
                }
                // `answer_replaced`: the draft that streamed is not the answer, a script was cut out of it or a
                // caution added
                "nudge_withdrawn" | "answer_replaced" => {
                    if streamed.load(Ordering::SeqCst) {
                        io.out(&format!("{withdrawn}{}", model("answer")));
                    }
                }
                // not in Go: `answer_added`, what a spoken answer gets after it (`crate::spoken::note_addition`)
                "answer_added" => {
                    if streamed.load(Ordering::SeqCst) {
                        io.out(&model("text"));
                    }
                }
                "tool_start" => {
                    if let Some(Any::String(name)) = e.get("tool_name") {
                        started.lock().unwrap_or_else(|p| p.into_inner()).push(name.clone());
                    }
                    let name = s("tool_name");
                    io.errln(&format!("[tool] {}", if one_line { name.replace('\n', "\\n") } else { name }));
                }
                "tier_escalation" | "tier_refused" | "tier_redaction" | "tier_wake" | "tier_notice" => io.errln(&s("line")),
                _ => {}
            }
        }
    })
}

/// Go's `report`: the answer, then why the run stopped, as the exit status.
fn report(io: &Io, streamed: &AtomicBool, res: Option<&RunResult>, err: Option<&str>) -> i32 {
    if let Some(e) = err {
        io.errln(&format!("sarina: {e}"));
    }
    let Some(res) = res else { return EXIT_FAILURE };
    if streamed.load(Ordering::SeqCst) {
        io.outln("");
    } else if !res.final_output.is_empty() {
        io.outln(&res.final_output);
    }
    streamed.store(false, Ordering::SeqCst);
    match res.stop_reason.as_str() {
        STOP_INTERRUPTED => {
            io.errln("[interrupted]");
            return EXIT_INTERRUPTED;
        }
        STOP_PLAN_PENDING => {
            io.errln(&format!(
                "[plan waiting for your decision] To decide, run: sarina resume --approve-plan|--reject-plan|--revise-plan \"feedback\" {}",
                res.session_id
            ));
            return EXIT_PLAN_PENDING;
        }
        STOP_BACKEND_ERROR | STOP_PROMPT_TOO_LONG | STOP_BUDGET_EXCEEDED | STOP_MAX_TURNS => {
            io.errln(&format!("[stopped: {}]", res.stop_reason));
            return EXIT_FAILURE;
        }
        _ => {}
    }
    if err.is_some() {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

// ---- slash commands ----------------------------------------------------------------------------------------------------

/// Go's `SlashResult`.
#[derive(Default)]
struct SlashResult {
    text: String,
    prompt: String,
    narrow: Option<Vec<String>>,
}

pub(crate) const SLASH: [(&str, &str); 4] = [
    ("help", "show this list"),
    ("plan", "plan mode: /plan (turn on), /plan show, /plan approve, /plan revise <feedback>, /plan reject"),
    ("skill", "run a skill: /skill <name> [args], or /skill alone to list them"),
    ("tier", "model tiers: /tier status, /tier up (start the next turn one tier higher), /tier down"),
];

fn plain_name(n: &str) -> bool {
    !n.is_empty() && n.chars().all(|r| r.is_ascii_alphanumeric() || matches!(r, ':' | '-' | '_'))
}

fn plan_status(pending: &str) -> String {
    if pending.is_empty() {
        "Plan mode is on. There's no plan yet.".into()
    } else {
        format!("Plan mode is on. This plan is waiting for your decision:\n{pending}")
    }
}

/// The /help text.
fn help_text() -> String {
    let mut b = String::from("# Slash commands\n");
    for (n, d) in SLASH {
        b.push_str(&format!("- /{n}: {d}\n"));
    }
    b.push_str("Sarina answers these without asking the model.");
    b
}

/// Go's `LocalSlash`: the slash commands a front end without a conversation answers itself (only /help).
pub fn local_slash(input: &str) -> Option<String> {
    let input = gotext::trim_space(input);
    let body = input.strip_prefix('/')?;
    let name = body.split(' ').next().unwrap_or("");
    if gotext::to_lower(name) != "help" {
        return None;
    }
    Some(help_text())
}

impl Chat {
    /// Go's `dispatchSlash`: None for an ordinary prompt.
    fn dispatch_slash(&mut self, a: &mut Agent, current: &mut Option<Session>, input: &str) -> Option<SlashResult> {
        let input = gotext::trim_space(input);
        let body = input.strip_prefix('/')?;
        let (name, args) = match body.split_once(' ') {
            Some((n, a)) => (n, gotext::trim_space(a)),
            None => (body, ""),
        };
        if name.is_empty() {
            return Some(SlashResult {
                text: "A slash command looks like /command [args]. Type /help to see them all.".into(),
                ..Default::default()
            });
        }
        let r = match gotext::to_lower(name).as_str() {
            "help" => SlashResult { text: help_text(), ..Default::default() },
            "plan" => self.plan_slash(a, current, args),
            "skill" => self.skill_slash(args),
            "tier" => self.tier_slash(args),
            _ if plain_name(name) => {
                SlashResult { text: format!("There's no command or skill /{name}. Type /help to see the commands."), ..Default::default() }
            }
            _ => return None,
        };
        Some(r)
    }

    fn plan_slash(&mut self, a: &mut Agent, current: &mut Option<Session>, args: &str) -> SlashResult {
        let (sub, rest) = match args.split_once(' ') {
            Some((s, r)) => (s, gotext::trim_space(r)),
            None => (args, ""),
        };
        let text = |t: String| SlashResult { text: t, ..Default::default() };
        let st = a.plan_state().clone();
        match gotext::to_lower(sub).as_str() {
            "" | "on" | "enter" => {
                if st.active() {
                    return text(plan_status(&st.pending));
                }
                a.enter_plan(current.as_mut());
                text("Plan mode is on. Sarina can only read and search until you approve a plan.".into())
            }
            "show" | "status" => {
                if !st.active() {
                    return text("Plan mode is off.".into());
                }
                text(plan_status(&st.pending))
            }
            s @ ("approve" | "revise" | "reject") => {
                let d = PlanDecision { action: s.to_owned(), feedback: rest.to_owned() };
                if let Err(e) = a.decide_plan(current.as_mut(), &d) {
                    return text(format!("Couldn't {} the plan: {e}", d.action));
                }
                text(match s {
                    PLAN_APPROVE => "Plan approved, and plan mode is off. Send a message to let Sarina start.".into(),
                    PLAN_REVISE => "Feedback saved. Plan mode stays on. Send a message to let Sarina change the plan.".into(),
                    _ => "Plan rejected, and plan mode is off.".into(),
                })
            }
            _ => text(format!(
                "/plan has no option {}. Use /plan, /plan show, /plan approve, /plan revise <feedback>, or /plan reject.",
                gotext::quote(sub)
            )),
        }
    }

    fn skill_slash(&mut self, args: &str) -> SlashResult {
        let cat = self.catalog();
        let (name, rest) = match args.split_once(' ') {
            Some((n, r)) => (n, r),
            None => (args, ""),
        };
        if name.is_empty() {
            let mut b = String::new();
            for s in cat.skills.iter().filter(|s| s.user_invocable) {
                b.push_str(&format!("- {}: {}\n", s.name, s.description));
            }
            if b.is_empty() {
                return SlashResult { text: "There are no skills yet. Put skill files in ~/.sarina/skills/.".into(), ..Default::default() };
            }
            return SlashResult {
                text: format!("Skills (run one with /skill <name> [args]):\n{}", b.trim_end_matches('\n')),
                ..Default::default()
            };
        }
        let s = match find_user_skill(&cat, name) {
            Ok(s) => s.clone(),
            Err(e) => {
                let mut c = e.chars();
                let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
                return SlashResult { text: format!("{first}{}", c.as_str()), ..Default::default() };
            }
        };
        let lib = self.library();
        SlashResult {
            prompt: s.expand_with(gotext::trim_space(rest), Some(&lib)),
            narrow: s.has_allowed.then(|| s.allowed_tools.clone()),
            ..Default::default()
        }
    }

    fn tier_slash(&mut self, args: &str) -> SlashResult {
        let text = |t: String| SlashResult { text: t, ..Default::default() };
        let Some(r) = self.router.clone() else {
            return text("No tiers are set up, so Sarina only uses the local model. To add tiers, edit ~/.sarina/tiers.json.".into());
        };
        let t = gotext::trim_space(args);
        let sub = t.split_once(' ').map_or(t, |(s, _)| s);
        match gotext::to_lower(sub).as_str() {
            "" | "status" => {
                text(super::tiercmd::render_tier_status(&r.status(&Ctx::background()), "", &super::tiercmd::resource_line(&r)))
            }
            "up" => match r.request_up() {
                Ok(name) => {
                    text(format!("The next turn starts on tier {name}. After that, Sarina goes back to the lowest tier that works."))
                }
                Err(e) => text(format!("Couldn't go up a tier: {e}.")),
            },
            "down" => text(format!("Back on tier {}. A /tier up that was still waiting is canceled.", r.request_down())),
            _ => text(format!("/tier has no option {}. Use /tier status, /tier up, or /tier down.", gotext::quote(sub))),
        }
    }
}

/// Go's `findUserSkill`.
fn find_user_skill<'a>(cat: &'a Catalog, name: &str) -> Result<&'a crate::skills::parse::Skill, String> {
    let Some(s) = cat.get(name) else {
        return Err(format!("there's no skill named {}. To see your skills, run: sarina skill list", gotext::quote(name)));
    };
    if !s.user_invocable {
        return Err(format!("the skill {} can't be run by hand. Only Sarina uses it", gotext::quote(name)));
    }
    Ok(s)
}

// ---- the conversation ------------------------------------------------------------------------------------------------

impl Chat {
    /// Not in Go: `chat --session-id-file FILE` writes the id of the session a turn saved to FILE (the id and a line
    /// end, readable by this account only), so a caller that continues the conversation (the voice helper's
    /// `voice-chat`) takes the id from Sarina instead of guessing it from the session folder, where another
    /// conversation's file can be newer. A file that cannot be written is said on standard error.
    fn tell_session_id(&self, id: &str) {
        if !self.o.fs.is_set("session-id-file") {
            return;
        }
        let path = self.o.fs.str("session-id-file");
        if path.is_empty() {
            return;
        }
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let wrote = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(crate::gopath::os_path(path.as_bytes()))
            .and_then(|mut f| f.write_all(format!("{id}\n").as_bytes()));
        if let Err(e) = wrote {
            self.io.errln(&format!("sarina: couldn't write the session id to {}: {e}", gotext::quote(&path)));
        }
    }

    /// Go's `conversation`: one turn when a prompt is given (unless --interactive), otherwise a read-eval loop on stdin.
    fn conversation(&mut self, a: &mut Agent, stored: Option<Session>, first: &str) -> i32 {
        let code = self.converse(a, stored, first);
        crate::tools::exec::stop_all_background();
        if let Some(m) = self.mcp.take() {
            m.close();
        }
        if let Some(m) = self.mcp_lazy.take() {
            m.close();
        }
        code
    }

    fn converse(&mut self, a: &mut Agent, stored: Option<Session>, first: &str) -> i32 {
        let ints = self.ints.clone();
        let streamed = Arc::new(AtomicBool::new(false));
        a.set_confirm(Some(stdin_confirm(&self.io)));
        if let Some(r) = &self.router {
            let c = stdin_confirm(&self.io);
            r.set_confirm(Some(Box::new(move |p: &str| c(p))));
        }
        // the tools the model started since the session was last saved: the sets among them are noted for a follow-up
        let started = Arc::new(Mutex::new(Vec::new()));
        a.set_event_hook(Some(event_hook(&self.io, &streamed, &started)));
        // Not in Go: a session from a file names the workspace of the run that saved it, and the review when this
        // conversation ends stages its proposals in the session's workspace. Until a turn of this run has saved the
        // session, that is this run's workspace, never a folder of the file's choosing.
        let mut current = stored.map(|mut s| {
            a.workspace().clone_into(&mut s.runtime.cwd);
            s
        });
        let io = self.io.clone();

        let turn = |me: &mut Chat, a: &mut Agent, current: &mut Option<Session>, mut prompt: String| -> i32 {
            if !me.no_slash {
                if let Some(r) = me.dispatch_slash(a, current, &prompt) {
                    if !r.text.is_empty() {
                        io.outln(&r.text);
                    }
                    if r.prompt.is_empty() {
                        return EXIT_OK;
                    }
                    prompt = r.prompt;
                    a.narrow_tools(r.narrow);
                }
            }
            let (res, err) = ints.turn(|ctx| match current.clone() {
                None => a.run(ctx, &prompt),
                Some(s) => a.resume(ctx, &prompt, s),
            });
            if let Some(r) = &res {
                if !r.session_path.is_empty() {
                    if let Ok(s) = crate::session::readfile::load(&r.session_path) {
                        *current = Some(s);
                    }
                    let tools = std::mem::take(&mut *started.lock().unwrap_or_else(|p| p.into_inner()));
                    // on `auto` the agent keeps the sets' record itself; these names are only `all`'s
                    if crate::tools::sets::mode(&*me.getenv) == Ok(crate::tools::sets::Mode::All) {
                        let folder = gotext::lossy(&crate::gopath::dir(r.session_path.as_bytes()));
                        let sets = crate::trachtenberg::sets_of(tools.iter().map(String::as_str));
                        crate::session::usedsets::add(&*me.getenv, &folder, &r.session_id, &sets);
                    }
                    me.tell_session_id(&r.session_id);
                }
            }
            report(&io, &streamed, res.as_ref(), err.as_deref())
        };

        if !first.is_empty() && !self.o.fs.is_true("interactive") {
            return turn(self, a, &mut current, first.to_owned());
        }

        // Not in Go (SAR-171): an interactive conversation is marked for Heimdall while it runs (convmark), so its
        // advisories wait instead of loading the model while someone types to Sarina; gone when this returns (also after
        // Ctrl-C at the prompt), left only when the program is killed, and then stale ten minutes after its last refresh
        let rt = crate::testguard::checked_dir("XDG_RUNTIME_DIR", (self.getenv)("XDG_RUNTIME_DIR"));
        let marker = crate::convmark::Once::start(&rt, "chat", crate::convmark::REFRESH);
        // and it names the saved conversation this is, so the app host does not delete it meanwhile; `none`: what it holds
        // while there is no conversation yet
        let note = |current: &Option<Session>, none: &str| {
            if let Some(m) = &marker {
                m.note(current.as_ref().map_or(none, |s| s.id.as_str()));
            }
        };
        note(&current, crate::convmark::NONE);
        let lines = Lines::start(&ints);
        {
            let (io2, l2, i2) = (Arc::new(Mutex::new(self.io.clone())), lines.clone(), ints.clone());
            a.set_plan_decider(Some(Arc::new(move |plan: &str| {
                let io = io2.lock().unwrap_or_else(|p| p.into_inner()).clone();
                ask_plan_decision(&io, &l2, &i2, plan)
            })));
        }
        a.set_confirm(Some(lines_confirm(&self.io, &lines, &ints)));
        if let Some(r) = &self.router {
            let c = lines_confirm(&self.io, &lines, &ints);
            r.set_confirm(Some(Box::new(move |p: &str| c(p))));
        }
        let mut last = EXIT_OK;
        let mut pending = first.to_owned();
        loop {
            if pending.is_empty() {
                io.out("> ");
                match lines.next() {
                    Input::Interrupt => {
                        io.outln("");
                        return self.end_review(&ints, current.as_ref(), EXIT_INTERRUPTED);
                    }
                    Input::Eof => return self.end_review(&ints, current.as_ref(), last),
                    Input::Line(l) => pending = gotext::trim_space(&l).to_owned(),
                }
            }
            match pending.as_str() {
                "" => continue,
                "/exit" | "/quit" => return self.end_review(&ints, current.as_ref(), last),
                _ => {}
            }
            let p = std::mem::take(&mut pending);
            note(&current, "");
            let code = turn(self, a, &mut current, p);
            note(&current, crate::convmark::NONE);
            last = if code == EXIT_INTERRUPTED { EXIT_OK } else { code };
        }
    }

    /// Go's `finish`: the memory review when an interactive conversation ends (unless --no-auto-memory-review).
    fn end_review(&mut self, ints: &Interrupts, current: Option<&Session>, code: i32) -> i32 {
        if self.auto_review {
            if let (Some(s), Some(client)) = (current, self.client.clone()) {
                if !s.id.is_empty() {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
                    let out = ints.turn(|turn_ctx| {
                        let ctx = Ctx::with_deadline(deadline);
                        let watch = turn_ctx.clone();
                        let c2 = ctx.clone();
                        let stop = Arc::new(AtomicBool::new(false));
                        let s2 = stop.clone();
                        let t = std::thread::spawn(move || {
                            while !s2.load(Ordering::SeqCst) {
                                if watch.err().is_some() {
                                    c2.cancel();
                                    return;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                        });
                        let r = crate::memory::review::review_outcome(&ctx, &s.runtime.cwd, &s.id, &s.messages, &*client);
                        stop.store(true, Ordering::SeqCst);
                        let _ = t.join();
                        r
                    });
                    match out {
                        Ok(line) => self.io.outln(&line),
                        Err(e) => self.io.outln(&format!("memory_review_skipped=error ({e})")),
                    }
                }
            }
        }
        code
    }
}

// ---- the commands ------------------------------------------------------------------------------------------------------

/// `sarina chat [flags] [prompt...]`.
pub fn chat_command(env: &mut Env, args: &[String]) -> i32 {
    let mut c = Chat::new("chat", env);
    chat_flags(&mut c.o.fs);
    let mut errb = Vec::new();
    let parsed = crate::flagx::parse(&mut c.o.fs, args, &mut errb);
    c.io.err(&gotext::lossy(&errb));
    let positional = match parsed {
        Ok(p) => p,
        Err(e) => return c.finish(env, if e == HELP { EXIT_OK } else { EXIT_USAGE }),
    };
    c.auto_review = !c.o.fs.is_true("no-auto-memory-review");
    let mut a = match c.agent(None) {
        Ok(a) => a,
        Err(e) => {
            c.io.errln(&format!("sarina: {e}"));
            return c.finish(env, EXIT_USAGE);
        }
    };
    let prompt = gotext::trim_space(&positional.join(" ")).to_owned();
    let code = c.conversation(&mut a, None, &prompt);
    c.finish(env, code)
}

/// Go's `ownedByOther`: the file's owner when it is not this account.
fn owned_by_other(path: &str) -> Option<u32> {
    // SAFETY: geteuid has no preconditions.
    owner_other_than(path, unsafe { libc::geteuid() })
}

/// The owner of the file (of what a link points at) when it is not the account `me`.
fn owner_other_than(path: &str, me: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let st = std::fs::metadata(crate::gopath::os_path(path.as_bytes())).ok()?;
    (st.uid() != me).then_some(st.uid())
}

/// The flags `chat` has beside the shared ones.
fn chat_flags(fs: &mut crate::goflag::FlagSet) {
    fs.string("session-id-file", "", "write the session's id to this file once the session is saved");
}

/// The flags `resume` has beside the shared ones.
fn resume_flags(fs: &mut crate::goflag::FlagSet) {
    fs.bool("approve-plan", false, "approve the plan that's waiting, then continue");
    fs.bool("reject-plan", false, "reject the plan that's waiting and turn off plan mode, then continue");
    fs.string("revise-plan", "", "ask for changes to the plan that's waiting (the text is your feedback). Plan mode stays on");
}

/// The words of the question as `chat`, `resume`, `skill run` and `memory-review` take them from their arguments: what
/// each command's own flags leave as positional (so never a flag's value), without the session id `resume` and
/// `memory-review` start with; a skill's name is one of them. None for any other command, and for a line the command
/// refuses (its flags do not parse, or it is asked for its help). Nothing is run and no thread is started: the entry
/// point asks this before the command, to decide SARINA_CRYPTO=auto and SARINA_MATH=auto
/// ([`crate::trachtenberg::auto_decisions`]).
pub fn question_words(getenv: &dyn Fn(&str) -> String, command: &str, args: &[String]) -> Option<Vec<String>> {
    // what the flag set writes about a line it refuses; the command itself prints it when it runs
    let mut unused = Vec::new();
    let without_id = |words: Vec<String>| -> Vec<String> { words.into_iter().skip(1).collect() };
    match command {
        "chat" => {
            let mut o = ChatOpts::new("chat", getenv);
            chat_flags(&mut o.fs);
            crate::flagx::parse(&mut o.fs, args, &mut unused).ok()
        }
        "resume" => resume_line(getenv, args).map(|(_, words)| without_id(words)),
        "skill" if args.first().is_some_and(|a| a == "run") => {
            crate::flagx::parse(&mut ChatOpts::new("skill run", getenv).fs, &args[1..], &mut unused).ok()
        }
        "memory-review" => ChatOpts::new("memory-review", getenv).fs.parse(args, &mut unused).ok().map(without_id),
        _ => None,
    }
}

/// A `resume` line read with the command's own flags, as [`resume_command`] reads it: the flags as set, and what they
/// leave as positional (the session id first). None for a line the command refuses. Nothing is run or written.
fn resume_line(getenv: &dyn Fn(&str) -> String, args: &[String]) -> Option<(ChatOpts, Vec<String>)> {
    let mut o = ChatOpts::new("resume", getenv);
    resume_flags(&mut o.fs);
    let words = crate::flagx::parse(&mut o.fs, args, &mut Vec::new()).ok()?;
    Some((o, words))
}

/// The folder `resume` reads its session from: --session-dir, else the default one of the --cwd workspace.
fn resume_folder(fs: &crate::goflag::FlagSet) -> String {
    let dir = fs.str("session-dir");
    if dir.is_empty() {
        return crate::config::default_runtime(&fs.str("cwd")).session_directory;
    }
    dir
}

/// The tool sets the session a `resume` line continues already used, for the one question the entry point has before
/// the command runs: is a set on `auto` on for this follow-up ([`crate::trachtenberg::auto_decisions`])? The session is
/// found as [`resume_command`] finds it (the same flags read the same way, the same folder), and the sets are the ones a
/// run of this account noted while the model called their tools in that session ([`crate::session::usedsets`]); the
/// session file itself is not read, since a call it shows is its writer's text. Empty is "none", never an error
/// (`resume` reports its own when it runs): another command, a line `resume` refuses, no id, an id that cannot name a
/// file, nothing noted, and a file of another account under the name. Nothing is run, written or shown, and no thread
/// is started.
pub fn resumed_sets(getenv: &dyn Fn(&str) -> String, command: &str, args: &[String]) -> Vec<String> {
    // SAFETY: geteuid has no preconditions.
    resumed_sets_of(getenv, command, args, unsafe { libc::geteuid() })
}

/// [`resumed_sets`] for the account `me`: the tests name another one, since a file cannot be given away without root.
pub(crate) fn resumed_sets_of(getenv: &dyn Fn(&str) -> String, command: &str, args: &[String], me: u32) -> Vec<String> {
    if command != "resume" {
        return Vec::new();
    }
    let Some((o, words)) = resume_line(getenv, args) else { return Vec::new() };
    let Some(id) = words.first() else { return Vec::new() };
    if crate::session::check_stored_id(id).is_err() {
        return Vec::new();
    }
    let dir = resume_folder(&o.fs);
    if owner_other_than(&crate::session::path(&dir, id), me).is_some() {
        return Vec::new();
    }
    crate::session::usedsets::read(getenv, &dir, id)
}

/// `sarina resume [flags] <session_id> [prompt...]`.
pub fn resume_command(env: &mut Env, args: &[String]) -> i32 {
    let mut c = Chat::new("resume", env);
    resume_flags(&mut c.o.fs);
    let mut errb = Vec::new();
    let parsed = crate::flagx::parse(&mut c.o.fs, args, &mut errb);
    c.io.err(&gotext::lossy(&errb));
    let rest = match parsed {
        Ok(p) => p,
        Err(e) => return c.finish(env, if e == HELP { EXIT_OK } else { EXIT_USAGE }),
    };
    let Some(id) = rest.first().cloned() else {
        c.io.errln("usage: sarina resume [flags] <session_id> [prompt...]");
        return c.finish(env, EXIT_USAGE);
    };
    // Not in Go: the id is joined into the session folder's path, so it is checked before any file is looked at (`../x`
    // named a file outside the folder), and the file must hold the same id (`load_by_id`): the id inside names the
    // scratchpad folder, the notes and the file the session is saved to.
    if let Err(e) = crate::session::check_stored_id(&id) {
        c.io.errln(&format!("sarina: couldn't resume: {e}"));
        return c.finish(env, EXIT_FAILURE);
    }
    // Not in Go: marked before the file is read and until this returns, so no other program deletes the conversation
    // while it is answered. Heimdall does not count this marker; an interactive one has its own beside it.
    let rt = crate::testguard::checked_dir("XDG_RUNTIME_DIR", (c.getenv)("XDG_RUNTIME_DIR"));
    let _marker = crate::convmark::Once::turn(&rt, "resume", &id);
    let dir = resume_folder(&c.o.fs);
    if let Some(owner) = owned_by_other(&crate::session::path(&dir, &id)) {
        if !c.o.fs.is_true("accept-foreign-session") {
            c.io.errln(&format!(
                "sarina: session {id} belongs to another account (uid {owner}), which could have written anything into it. To resume it as history only, add --accept-foreign-session"
            ));
            return c.finish(env, EXIT_FAILURE);
        }
    }
    let mut stored = match crate::session::readfile::load_by_id(&dir, &id) {
        Ok(s) => s,
        Err(e) => {
            c.io.errln(&format!("sarina: couldn't open session {id}: {e}"));
            return c.finish(env, EXIT_FAILURE);
        }
    };
    c.auto_review = !c.o.fs.is_true("no-auto-memory-review");
    let mut a = match c.agent(Some(&stored)) {
        Ok(a) => a,
        Err(e) => {
            c.io.errln(&format!("sarina: {e}"));
            return c.finish(env, EXIT_USAGE);
        }
    };
    let mut prompt = gotext::trim_space(&rest[1..].join(" ")).to_owned();
    // Go's planFlagDecision: at most one of the three
    let mut n = 0;
    let mut d = PlanDecision::default();
    if c.o.fs.is_true("approve-plan") {
        n += 1;
        d = PlanDecision { action: PLAN_APPROVE.into(), feedback: String::new() };
    }
    if c.o.fs.is_true("reject-plan") {
        n += 1;
        d = PlanDecision { action: PLAN_REJECT.into(), feedback: String::new() };
    }
    if c.o.fs.is_set("revise-plan") {
        n += 1;
        d = PlanDecision { action: PLAN_REVISE.into(), feedback: c.o.fs.str("revise-plan") };
    }
    if n > 1 {
        c.io.errln("sarina: use only one of --approve-plan, --reject-plan, and --revise-plan");
        if let Some(m) = c.mcp.take() {
            m.close();
        }
        return c.finish(env, EXIT_USAGE);
    }
    if n == 1 {
        a.adopt_plan(&stored);
        if let Err(e) = a.decide_plan(Some(&mut stored), &d) {
            c.io.errln(&format!("sarina: couldn't save your decision about the plan: {e}"));
            return c.finish(env, EXIT_FAILURE);
        }
        c.io.errln(&format!("[plan decision: {}]", d.action));
        if prompt.is_empty() {
            prompt = "Carry on, following the operator's plan decision above.".into();
        }
    }
    let code = c.conversation(&mut a, Some(stored), &prompt);
    c.finish(env, code)
}

/// `sarina skill list|run`.
pub fn skill_command(env: &mut Env, args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("-h" | "--help") => {
            env.eprintln("usage: sarina skill list [--trust-workspace-skills]\n       sarina skill run [flags] <name> [arguments...]");
            EXIT_USAGE
        }
        Some("list") => skill_list(env, &args[1..]),
        Some("run") => skill_run(env, &args[1..]),
        Some(other) => {
            env.eprintln(&format!("sarina skill: there's no subcommand {}. Use list or run", gotext::quote(other)));
            EXIT_USAGE
        }
    }
}

fn skill_list(env: &mut Env, args: &[String]) -> i32 {
    let mut fs = crate::goflag::FlagSet::new("skill list");
    fs.string("cwd", ".", "workspace folder");
    fs.bool("trust-workspace-skills", false, "also load skills from <cwd>/.sarina/skills");
    if let Err(e) = fs.parse(args, &mut env.stderr) {
        return if e == HELP { EXIT_OK } else { EXIT_USAGE };
    }
    let cwd = fs.str("cwd");
    let ws = crate::gopath::abs(cwd.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or(cwd);
    let getenv: Arc<dyn Fn(&str) -> String + Send + Sync> = match &env.getenv {
        Some(g) => {
            let g = g.clone();
            Arc::new(move |k: &str| g(k))
        }
        None => Arc::new(|k: &str| Env::default().getenv(k)),
    };
    let cat = crate::skills::discover::discover(&crate::skills::discover::Options {
        home: env.home_dir(),
        getenv: Some(getenv),
        workspace: ws,
        trust_workspace: fs.is_true("trust-workspace-skills"),
        scanner: None,
        system_dir: String::new(),
        trust: Some(trust_fn()),
    });
    for n in &cat.notices {
        env.println(&format!("NOTICE: {n}"));
    }
    if cat.skills.is_empty() {
        env.println("There are no skills yet. Put skill files in ~/.sarina/skills/ or in the folder that SARINA_SKILLS_DIR names.");
    }
    let yn = |b: bool| if b { "yes" } else { "no" };
    for s in &cat.skills {
        env.println(&format!(
            "{}\n    {}\n    source: {} ({})   Sarina can use it: {}   you can run it: {}",
            s.name,
            s.description,
            s.source,
            s.path,
            yn(s.model_invocable),
            yn(s.user_invocable)
        ));
        if s.has_allowed {
            env.println(&format!("    allowed tools: {}", s.allowed_tools.join(", ")));
        }
    }
    for c in &cat.collisions {
        env.println(&format!("TWO WITH THE SAME NAME: {}. Using {}, not {}", gotext::quote(&c.name), c.kept, c.shadowed));
    }
    for p in &cat.problems {
        env.println(&format!("NOT LOADED: {}: {}", p.path, p.message));
    }
    EXIT_OK
}

fn skill_run(env: &mut Env, args: &[String]) -> i32 {
    let mut c = Chat::new("skill run", env);
    let mut errb = Vec::new();
    let parsed = crate::flagx::parse(&mut c.o.fs, args, &mut errb);
    c.io.err(&gotext::lossy(&errb));
    let rest = match parsed {
        Ok(p) => p,
        Err(e) => return c.finish(env, if e == HELP { EXIT_OK } else { EXIT_USAGE }),
    };
    if rest.is_empty() {
        c.io.errln("usage: sarina skill run [flags] <name> [arguments...]");
        return c.finish(env, EXIT_USAGE);
    }
    let cat = c.catalog();
    let s = match find_user_skill(&cat, &rest[0]) {
        Ok(s) => s.clone(),
        Err(e) => {
            c.io.errln(&format!("sarina: {e}"));
            return c.finish(env, EXIT_FAILURE);
        }
    };
    let mut a = match c.agent(None) {
        Ok(a) => a,
        Err(e) => {
            c.io.errln(&format!("sarina: {e}"));
            return c.finish(env, EXIT_USAGE);
        }
    };
    if s.has_allowed {
        a.narrow_tools(Some(s.allowed_tools.clone()));
    }
    c.no_slash = true;
    let lib = c.library();
    let prompt = s.expand_with(&rest[1..].join(" "), Some(&lib));
    let code = c.conversation(&mut a, None, &prompt);
    c.finish(env, code)
}

/// `sarina memory-review [flags] <session_id>`: one review pass over a saved session with the model.
pub fn memory_review_command(env: &mut Env, args: &[String]) -> i32 {
    let getenv = env.getenv_owned();
    let mut o = ChatOpts::new("memory-review", &*getenv);
    let left = match o.fs.parse(args, &mut env.stderr) {
        Ok(r) => r,
        Err(e) => return if e == HELP { EXIT_OK } else { EXIT_USAGE },
    };
    if left.len() != 1 {
        env.eprintln("usage: sarina memory-review [flags] <session_id>");
        return EXIT_USAGE;
    }
    let id = &left[0];
    let mut dir = o.fs.str("session-dir");
    if dir.is_empty() {
        dir = crate::config::default_runtime(&o.fs.str("cwd")).session_directory;
    }
    let sess = match crate::session::readfile::load_by_id(&dir, id) {
        // a file an earlier version wrote may hold a secret
        Ok(mut s) => {
            crate::agent::secrets::Known::default().keep(&mut s);
            s
        }
        Err(e) => {
            env.eprintln(&format!("sarina: couldn't open session {id}: {e}"));
            return EXIT_FAILURE;
        }
    };
    let tier = crate::config::access_tier_from_env(&|k: &str| std::env::var(k).unwrap_or_default());
    let m = match o.build(&*getenv, None, tier) {
        Ok((m, _, _)) => m,
        Err(e) => {
            env.eprintln(&format!("sarina: {e}"));
            return EXIT_USAGE;
        }
    };
    let client = crate::llm::client::Client::new(m);
    let cwd = crate::config::default_runtime(&o.fs.str("cwd")).cwd;
    match crate::memory::review::review_outcome(&Ctx::background(), &cwd, &sess.id, &sess.messages, &client) {
        Ok(line) => {
            env.println(&line);
            EXIT_OK
        }
        Err(e) => {
            env.eprintln(&format!("sarina: couldn't review the session for memories: {e}"));
            EXIT_FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end of the input is told to everyone who asks, not only to the first: the channel has a second writer
    /// (Ctrl-C), so it does not close when the reading thread ends, and the second question waited for ever.
    #[test]
    fn the_end_of_the_input_is_told_every_time() {
        let (tx, rx) = std::sync::mpsc::channel();
        let lines = Arc::new(Lines { rx: Mutex::new(rx), ended: AtomicBool::new(false) });
        tx.send(Input::Line("plan it".into())).unwrap();
        tx.send(Input::Eof).unwrap();
        let (done_tx, done) = std::sync::mpsc::channel();
        let l = lines.clone();
        std::thread::spawn(move || {
            let got = [l.next(), l.next(), l.next(), l.next()];
            let _ = done_tx.send(got.map(|i| matches!(i, Input::Eof)));
        });
        let got = done.recv_timeout(std::time::Duration::from_secs(10)).expect("a question after the end of the input still waits");
        assert_eq!(got, [false, true, true, true]);
        drop(tx);
    }
}
