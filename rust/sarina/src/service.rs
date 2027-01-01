//! Go: `service`: the integration service (`sarina service`, port 8899): a small bearer-authenticated JSON API that
//! Heimdall and scripts use to run agent turns in pooled sessions. The wire contract is docs/spec/05-gui-service.md
//! section 2: `tool_allowlist: []` means no tools and the create answer reports the real count; the pool is a bounded
//! LRU and an evicted id is a 404 (the caller resumes from disk with `resume_session_id`); a caller can never be
//! granted more than the operator's ceiling, and the operator's API key is never sent to a `base_url` a caller chose.
//!
//! Each pooled session's agent lives on a thread of its own (the agent and its transport stay on one thread), which also
//! serialises the session's turns as Go's per-entry mutex does. The HTTP side is `gohttpd` (Go's net/http server).
//!
//! A session's background processes (bash with run_in_background) are its own: another session cannot read or stop
//! them, they are stopped when the session leaves the pool, and none outlives the service.

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent::run::RunResult;
use crate::cli::Getenv;
use crate::config::{default_runtime, ModelConfig, DEFAULT_TIMEOUT_SECONDS};
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::gohttpd::{self, BodyErr, Exchange, Response, Route};
use crate::gopath;
use crate::gostruct::{self, Field, Ty, Val};
use crate::gotext;
use crate::runkit;
use crate::session::valid_id;
use crate::tiers::config::EscalationOptions;
use crate::tools::exec::ProcManager;

/// Go's `maxBody`.
const MAX_BODY: usize = 8 << 20;
/// Go's `bodyReadTimeout`: a request's body must arrive within this (a read deadline set when a request with a body
/// starts, cleared once the body is read).
pub const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// An answer must be taken by its client within this (not Go's, which sets no write timeout: a client that asks and
/// never reads would hold its connection's thread, one of 256, for good; no token is needed for that).
pub const ANSWER_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Go's `Config`: the operator's configuration. Zero values mean "nothing granted".
#[derive(Clone)]
pub struct Config {
    /// bearer token; empty = no authentication
    pub token: String,
    pub model: String,
    pub base_url: String,
    pub api_key: String,
    pub session_dir: String,
    pub scratchpad_root: String,
    /// pool bound; <= 0 means 20
    pub max_sessions: i64,
    pub permit_shell: bool,
    pub permit_write: bool,
    pub permit_backend_override: bool,
    pub cwd_roots: Vec<String>,
    /// "" = the user's real home
    pub home: String,
    pub getenv: Getenv,
    pub discover: bool,
    pub escalation: Option<EscalationOptions>,
}

/// A turn handed to a session's thread.
struct Job {
    prompt: String,
    resume: Option<String>,
    ctx: Ctx,
    reply: Sender<Response>,
}

struct Entry {
    tx: Sender<Job>,
    used: u64,
}

/// The process managers of the sessions whose threads still run, in the pool or evicted from it (a turn in flight, or
/// the stopping of what the session started), and whether the service has ended. Not in Go.
#[derive(Default)]
struct Live(Mutex<(Vec<Arc<ProcManager>>, bool)>);

impl Live {
    fn lock(&self) -> std::sync::MutexGuard<'_, (Vec<Arc<ProcManager>>, bool)> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new session's manager; closed at once when the service has already ended.
    fn add(&self, procs: &Arc<ProcManager>) {
        let mut g = self.lock();
        if g.1 {
            procs.close();
        } else {
            g.0.push(procs.clone());
        }
    }

    fn remove(&self, procs: &Arc<ProcManager>) {
        self.lock().0.retain(|p| !Arc::ptr_eq(p, procs));
    }

    /// The service has ended: every manager closed, all of them waited for.
    fn close_all(&self) {
        let all = {
            let mut g = self.lock();
            g.1 = true;
            g.0.clone()
        };
        std::thread::scope(|sc| {
            for p in &all {
                sc.spawn(|| p.close());
            }
        });
    }
}

/// A session's thread owns this: when the thread ends, however it does, the session's manager is closed and only then
/// leaves the list of live ones.
struct Ending {
    live: Arc<Live>,
    procs: Arc<ProcManager>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.procs.close();
        self.live.remove(&self.procs);
    }
}

/// Go's `Server`: the session pool.
pub struct Server {
    cfg: Config,
    pool: Mutex<(BTreeMap<String, Entry>, u64)>,
    live: Arc<Live>,
}

impl Server {
    /// Go's `New`.
    pub fn new(mut cfg: Config) -> Server {
        if cfg.max_sessions <= 0 {
            cfg.max_sessions = 20;
        }
        Server { cfg, pool: Mutex::new((BTreeMap::new(), 0)), live: Arc::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (BTreeMap<String, Entry>, u64)> {
        self.pool.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Go's `Active`.
    pub fn active(&self) -> usize {
        self.lock().0.len()
    }

    /// The service is ending and nothing a session started outlives it: the process manager of every session whose
    /// thread still runs is closed (its background processes stopped, the foreground command of a turn in flight
    /// ended, every later start refused) and waited for, the sessions evicted a moment ago included.
    pub fn close_background(&self) {
        self.live.close_all();
    }

    /// Go's `add`: the least recently used entries evicted while the pool is full.
    fn add(&self, id: String, tx: Sender<Job>) {
        let mut g = self.lock();
        while g.0.len() as i64 >= self.cfg.max_sessions {
            let Some(oldest) = g.0.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) else { break };
            g.0.remove(&oldest);
        }
        g.1 += 1;
        let used = g.1;
        g.0.insert(id, Entry { tx, used });
    }

    /// Go's `get`: the entry's channel, marked used.
    fn get(&self, id: &str) -> Option<Sender<Job>> {
        let mut g = self.lock();
        g.1 += 1;
        let tick = g.1;
        let e = g.0.get_mut(id)?;
        e.used = tick;
        Some(e.tx.clone())
    }

    /// The HTTP surface (Go's `Handler`: the browser guard around the mux).
    pub fn handle(&self, ex: &mut Exchange) -> Response {
        if ex.req.content_length != 0 {
            ex.set_read_deadline(Some(Instant::now() + BODY_READ_TIMEOUT));
        }
        if let Some(r) = browser_guard(&ex.req) {
            return r;
        }
        match gohttpd::route(&ex.req) {
            Route::Star => {
                let mut r = Response::new(400);
                if ex.req.proto_at_least(1, 1) {
                    r.set("Connection", "close");
                }
                r
            }
            Route::Redirect(to) => gohttpd::redirect(&ex.req, &to),
            Route::NotFound => gohttpd::not_found_text(),
            Route::Healthz => json(200, &obj(vec![("status", s("ok")), ("active_sessions", n(self.active() as f64))])),
            route => {
                if let Some(r) = self.auth(&ex.req) {
                    return r;
                }
                match route {
                    Route::Create => self.create(ex),
                    Route::Chat(id) => self.chat(ex, &id),
                    Route::Evict(id) => self.evict(&id),
                    _ => detail(404, "not found"),
                }
            }
        }
    }

    /// Go's `auth`: the bearer token on everything but /healthz.
    fn auth(&self, req: &gohttpd::Request) -> Option<Response> {
        if self.cfg.token.is_empty() {
            return None;
        }
        let h = req.header("Authorization");
        let ok = h.starts_with(b"Bearer ");
        let got = h.strip_prefix(b"Bearer ").unwrap_or(h);
        use sha2::Digest;
        let want = sha2::Sha256::digest(self.cfg.token.as_bytes());
        let have = sha2::Sha256::digest(got);
        let same = want.iter().zip(have.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
        if !ok || !same {
            let mut r = detail(401, "missing or invalid bearer token");
            r.set("Www-Authenticate", "Bearer");
            return Some(r);
        }
        None
    }

    fn home_dir(&self) -> String {
        if !self.cfg.home.is_empty() {
            return crate::testguard::checked_home(self.cfg.home.clone());
        }
        crate::testguard::home()
    }

    /// Go's `expand`: a leading `~` is the home folder.
    fn expand(&self, p: &str) -> String {
        if p == "~" || p.starts_with("~/") || p.starts_with("~\\") {
            return lossy(&gopath::join(&[self.home_dir().as_bytes(), &p.as_bytes()[1..]]));
        }
        p.to_owned()
    }

    fn create(&self, ex: &mut Exchange) -> Response {
        let v = match read_body(ex, &CREATE) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let f = |name: &str| gostruct::field(&CREATE, &v, name);
        let Some(cwd) = opt_str(f("cwd")) else { return invalid("cwd", "field required", "value_error.missing") };
        let cwd = self.expand(gotext::trim_space(&cwd));
        if cwd.is_empty() {
            return detail(400, "cwd must be a non-empty directory path");
        }
        if !std::fs::metadata(&cwd).map(|m| m.is_dir()).unwrap_or(false) {
            return detail(400, "cwd does not exist or is not a directory");
        }
        let allow_shell = opt_bool(f("allow_shell")) == Some(true);
        let allow_write = opt_bool(f("allow_write")) == Some(true);
        if allow_shell && !self.cfg.permit_shell {
            return detail(403, "allow_shell is not permitted by this service's configuration");
        }
        if allow_write && !self.cfg.permit_write {
            return detail(403, "allow_write is not permitted by this service's configuration");
        }
        let (mut model, mut base_url, mut api_key) = (self.cfg.model.clone(), self.cfg.base_url.clone(), self.cfg.api_key.clone());
        if let Some(m) = opt_str(f("model")).filter(|m| !m.is_empty()) {
            model = m;
        }
        let mut own_backend = false;
        if let Some(b) = opt_str(f("base_url")).filter(|b| !b.is_empty() && *b != self.cfg.base_url) {
            if !self.cfg.permit_backend_override {
                return detail(403, "base_url is not permitted by this service's configuration");
            }
            base_url = b;
            own_backend = true;
        }
        let own_key = opt_str(f("api_key")).filter(|k| !k.is_empty());
        if let Some(k) = own_key.as_ref().filter(|k| **k != self.cfg.api_key) {
            if !self.cfg.permit_backend_override {
                return detail(403, "api_key is not permitted by this service's configuration");
            }
            api_key.clone_from(k);
        }
        // Not Go's: the service's own key is for the service's own backend. A caller that names another one gets the
        // key it sent with it, or none; the operator's key never goes to an address a caller chose.
        if own_backend && own_key.is_none() {
            api_key.clear();
        }
        if !self.cfg.cwd_roots.is_empty() && !self.cfg.cwd_roots.iter().any(|root| inside(root, &cwd)) {
            return detail(403, "cwd is outside the directories this service may work in");
        }
        let (mut session_dir, mut scratch) = (self.cfg.session_dir.clone(), self.cfg.scratchpad_root.clone());
        if let Some(d) = opt_str(f("session_directory")).filter(|d| !d.is_empty()) {
            let d = self.expand(&d);
            if !inside(&self.cfg.session_dir, &d) {
                return detail(403, "session_directory must be inside the service's session directory");
            }
            session_dir = d;
        }
        if let Some(d) = opt_str(f("scratchpad_root")).filter(|d| !d.is_empty()) {
            let d = self.expand(&d);
            if !inside(&self.cfg.scratchpad_root, &d) {
                return detail(403, "scratchpad_root must be inside the service's scratchpad root");
            }
            scratch = d;
        }
        let mut m =
            ModelConfig { model, base_url, api_key: api_key.clone(), timeout_seconds: DEFAULT_TIMEOUT_SECONDS, ..Default::default() };
        if let Some(t) = opt_f64(f("temperature")) {
            m.temperature = t;
        }
        if let Some(t) = opt_f64(f("timeout_seconds")) {
            m.timeout_seconds = t;
        }
        let mut rt = default_runtime(&cwd);
        rt.session_directory = session_dir.clone();
        rt.scratchpad_root = scratch;
        if let Some(t) = opt_i64(f("max_turns")) {
            rt.max_turns = t;
        }
        rt.permissions.allow_shell_commands = allow_shell;
        rt.permissions.allow_file_write = allow_write;
        let b = &mut rt.budget_config;
        b.max_total_tokens = opt_i64(f("max_total_tokens"));
        b.max_input_tokens = opt_i64(f("max_input_tokens"));
        b.max_output_tokens = opt_i64(f("max_output_tokens"));
        b.max_reasoning_tokens = opt_i64(f("max_reasoning_tokens"));
        b.max_tool_calls = opt_i64(f("max_tool_calls"));
        b.max_delegated_tasks = opt_i64(f("max_delegated_tasks"));
        b.max_model_calls = opt_i64(f("max_model_calls"));
        b.max_session_turns = opt_i64(f("max_session_turns"));
        b.max_total_cost_usd = opt_f64(f("max_total_cost_usd"));
        let allowlist = match f("tool_allowlist") {
            Some(Val::Slice(Some(items))) => {
                Some(items.iter().map(|x| if let Val::Str(s) = x { s.clone() } else { String::new() }).collect())
            }
            _ => None,
        };
        let spec = WorkerSpec {
            model: m,
            runtime: rt,
            allowlist,
            home: self.cfg.home.clone(),
            getenv: self.cfg.getenv.clone(),
            discover: self.cfg.discover,
            escalation: self.cfg.escalation.clone(),
            session_dir,
            runtime_dir: crate::testguard::checked_dir("XDG_RUNTIME_DIR", (self.cfg.getenv)("XDG_RUNTIME_DIR")),
            live: self.live.clone(),
            build_scrub: runkit::scrubber(&[&api_key, &self.cfg.token]),
            scrub: runkit::scrubber(&[&api_key, &self.cfg.api_key, &self.cfg.token]),
        };
        let (tools, tx) = match start_worker(spec) {
            Ok(x) => x,
            Err(e) => return detail(400, &e),
        };
        let id = crate::agent::run::new_session_id();
        self.add(id.clone(), tx);
        json(200, &obj(vec![("session_id", s(&id)), ("tools", n(tools as f64))]))
    }

    fn chat(&self, ex: &mut Exchange, id: &str) -> Response {
        let Some(tx) = self.get(id) else {
            return detail(
                404,
                "session not found (it may have been evicted); create a new one and pass the agent session_id as resume_session_id to continue",
            );
        };
        let v = match read_body(ex, &CHAT) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(prompt) = opt_str(gostruct::field(&CHAT, &v, "prompt")) else {
            return invalid("prompt", "field required", "value_error.missing");
        };
        if prompt.is_empty() {
            return invalid("prompt", "ensure this value has at least 1 characters", "value_error.any_str.min_length");
        }
        let prompt = gotext::trim_space(&prompt).to_owned();
        if prompt.is_empty() {
            return detail(400, "prompt must not be blank");
        }
        let resume = opt_str(gostruct::field(&CHAT, &v, "resume_session_id"));
        let ctx = Ctx::background();
        let (rtx, rrx) = channel();
        if tx.send(Job { prompt, resume, ctx: ctx.clone(), reply: rtx }).is_err() {
            return run_failed("the run produced no result");
        }
        // Go's background read: a client that hangs up while the turn runs (or waits for the session) cancels it
        let mut watching = true;
        loop {
            match rrx.recv_timeout(Duration::from_millis(50)) {
                Ok(r) => return r,
                Err(RecvTimeoutError::Timeout) => {
                    if watching {
                        match ex.peer_gone() {
                            Some(true) => {
                                ctx.cancel();
                                watching = false;
                            }
                            Some(false) => watching = false,
                            None => {}
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return run_failed("the run produced no result"),
            }
        }
    }

    fn evict(&self, id: &str) -> Response {
        if self.lock().0.remove(id).is_none() {
            return detail(404, "session not found");
        }
        json(200, &obj(vec![("evicted", Any::Bool(true))]))
    }
}

// ---- a session's thread -------------------------------------------------------------------------------------------------

struct WorkerSpec {
    model: ModelConfig,
    runtime: crate::config::RuntimeConfig,
    allowlist: Option<Vec<String>>,
    home: String,
    getenv: Getenv,
    discover: bool,
    escalation: Option<EscalationOptions>,
    session_dir: String,
    /// `$XDG_RUNTIME_DIR`, where the conversation markers are (`crate::convmark`)
    runtime_dir: String,
    live: Arc<Live>,
    build_scrub: runkit::Scrub,
    scrub: runkit::Scrub,
}

/// Builds the session's agent on a thread of its own, which then runs the session's turns one at a time and, when the
/// channel for turns is closed (the session left the pool), closes the session's process manager, which stays in the
/// list of live ones until that is done; the tool count and that channel, or the build's error (scrubbed).
fn start_worker(spec: WorkerSpec) -> Result<(usize, Sender<Job>), String> {
    let (ready_tx, ready_rx) = channel::<Result<usize, String>>();
    let (tx, rx) = channel::<Job>();
    let procs = Arc::new(ProcManager::default());
    spec.live.add(&procs);
    let ending = Ending { live: spec.live, procs: procs.clone() };
    let spawned = std::thread::Builder::new().name("session".into()).stack_size(8 << 20).spawn(move || {
        let _ending = ending;
        let built = runkit::build(runkit::Spec {
            model: spec.model,
            runtime: spec.runtime,
            allowlist: spec.allowlist,
            prompt: Default::default(),
            home: spec.home,
            getenv: Some(spec.getenv),
            client: None,
            approver: None,
            discover: spec.discover,
            use_tiers: false,
            escalation: spec.escalation,
            subagents: false,
            builtins: None,
            trust: None,
            procs: Some(procs),
        });
        let mut agent = match built {
            Ok(b) => b.agent,
            Err(e) => {
                let _ = ready_tx.send(Err((spec.build_scrub)(&e)));
                return;
            }
        };
        let _ = ready_tx.send(Ok(agent.tool_count()));
        let mut last = String::new();
        turns(&mut agent, rx, (&spec.session_dir, &spec.runtime_dir), &spec.scrub, &mut last);
    });
    if let Err(e) = spawned {
        return Err(format!("cannot start the session: {e}"));
    }
    match ready_rx.recv() {
        Ok(Ok(n)) => Ok((n, tx)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("cannot start the session".into()),
    }
}

/// Go's `chat` after the session's lock: the session to resume, a local slash command, the run.
fn turns(
    agent: &mut crate::agent::run::Agent,
    rx: Receiver<Job>,
    (session_dir, runtime_dir): (&str, &str),
    scrub: &runkit::Scrub,
    last: &mut String,
) {
    for job in rx {
        let mut resume_id = last.clone();
        if let Some(r) = job.resume.as_deref().filter(|r| !r.is_empty()) {
            resume_id = r.to_owned();
        }
        let mut stored = None;
        // not in Go: marked before the file is read, so the conversation is not deleted while it is answered
        let mut marker = None;
        if !resume_id.is_empty() {
            if !valid_id(&resume_id) {
                let _ = job.reply.send(detail(404, "session to resume not found"));
                continue;
            }
            marker = crate::convmark::Once::turn(runtime_dir, "service", &resume_id);
            match crate::session::readfile::load_by_id(session_dir, &resume_id) {
                Ok(s) => stored = Some(s),
                Err(_) => {
                    let _ = job.reply.send(detail(404, "session to resume not found in this session's directory"));
                    continue;
                }
            }
        }
        if let Some(text) = crate::cli::chat::local_slash(&job.prompt) {
            let usage = obj(vec![
                ("input_tokens", n(0.0)),
                ("output_tokens", n(0.0)),
                ("cache_creation_input_tokens", n(0.0)),
                ("cache_read_input_tokens", n(0.0)),
                ("reasoning_tokens", n(0.0)),
                ("total_tokens", n(0.0)),
            ]);
            let transcript = Any::Array(vec![
                obj(vec![("role", s("user")), ("content", s(&job.prompt))]),
                obj(vec![("role", s("assistant")), ("content", s(&text))]),
            ]);
            let res = obj(vec![
                ("final_output", s(&text)),
                ("turns", n(0.0)),
                ("tool_calls", n(0.0)),
                ("session_id", s(&resume_id)),
                ("usage", usage),
                ("total_cost_usd", n(0.0)),
                ("stop_reason", s("slash_command")),
                ("transcript", transcript),
            ]);
            let _ = job.reply.send(json(200, &res));
            continue;
        }
        let (res, err) = match stored {
            Some(st) => agent.resume(&job.ctx, &job.prompt, st),
            None => agent.run(&job.ctx, &job.prompt),
        };
        let resp = match (res, err) {
            (Some(res), None) => {
                *last = res.session_id.clone();
                result_response(&res, scrub)
            }
            (_, Some(e)) => {
                let typ = runkit::error_type(&e);
                json(500, &obj(vec![("error", s(&scrub(&e))), ("error_type", s(typ))]))
            }
            (None, None) => run_failed("the run produced no result"),
        };
        drop(marker);
        let _ = job.reply.send(resp);
    }
}

fn result_response(res: &RunResult, scrub: &runkit::Scrub) -> Response {
    let sc = |x: &str| scrub(x);
    match runkit::result_json(res, Some(&sc)) {
        Ok(body) => {
            let mut r = Response::new(200);
            r.set("Content-Type", "application/json");
            r.body = format!("{body}\n").into_bytes();
            r
        }
        Err(e) => run_failed(&e.to_string()),
    }
}

fn run_failed(msg: &str) -> Response {
    json(500, &obj(vec![("error", s(msg)), ("error_type", s("errorString"))]))
}

// ---- the guard and the bodies --------------------------------------------------------------------------------------------

/// Go's `browserGuard`: what only a web page could send is refused (a Host that is not a loopback name, a cross-site
/// request); programs on this computer send a loopback Host and no Origin.
fn browser_guard(req: &gohttpd::Request) -> Option<Response> {
    let raw = String::from_utf8_lossy(&req.host).into_owned();
    let mut host = raw.as_str();
    if let Some((h, _)) = split_host_port(host) {
        host = h;
    }
    let host = host.trim_matches(|c| c == '[' || c == ']');
    let ip = parse_ip(host);
    if !(gotext::equal_fold(host, "localhost") || ip.is_some_and(|ip| ip.is_loopback())) {
        return Some(detail(403, "unexpected Host header: this service only answers on a loopback address"));
    }
    let site = req.header("Sec-Fetch-Site");
    if !site.is_empty() && site != b"same-origin" && site != b"none" {
        return Some(detail(403, "cross-site request refused"));
    }
    let origin = req.header("Origin");
    if !origin.is_empty() {
        match crate::gourl::parse_bytes(origin) {
            Some(u) if u.host == req.host => {}
            _ => return Some(detail(403, "cross-origin request refused")),
        }
    }
    None
}

/// Go's `net.SplitHostPort`.
pub fn split_host_port(hp: &str) -> Option<(&str, &str)> {
    if let Some(rest) = hp.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let port = rest[end + 1..].strip_prefix(':')?;
        if port.contains(':') || port.contains('[') || port.contains(']') || host.contains('[') {
            return None;
        }
        return Some((host, port));
    }
    let i = hp.rfind(':')?;
    let (host, port) = (&hp[..i], &hp[i + 1..]);
    if host.contains(':') || host.contains('[') || host.contains(']') || port.contains('[') || port.contains(']') {
        return None;
    }
    Some((host, port))
}

/// Go's `net.ParseIP` (no zone; an IPv4-mapped address is its IPv4 address).
pub fn parse_ip(s: &str) -> Option<std::net::IpAddr> {
    if s.contains('%') {
        return None;
    }
    match s.parse::<std::net::IpAddr>().ok()? {
        std::net::IpAddr::V6(v6) => Some(v6.to_ipv4_mapped().map_or(std::net::IpAddr::V6(v6), std::net::IpAddr::V4)),
        v4 => Some(v4),
    }
}

/// Go's `IsLoopbackHost`.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']');
    gotext::equal_fold(h, "localhost") || parse_ip(h).is_some_and(|ip| ip.is_loopback())
}

static STR: Ty = Ty::Ptr(&Ty::Str);
static INT: Ty = Ty::Ptr(&Ty::Int);
static FLOAT: Ty = Ty::Ptr(&Ty::Float);
static BOOL: Ty = Ty::Ptr(&Ty::Bool);

/// Go's `createReq`.
static CREATE: Ty = Ty::Struct(
    "service.createReq",
    "createReq",
    &[
        Field("cwd", &STR),
        Field("model", &STR),
        Field("base_url", &STR),
        Field("api_key", &STR),
        Field("allow_shell", &BOOL),
        Field("allow_write", &BOOL),
        Field("temperature", &FLOAT),
        Field("timeout_seconds", &FLOAT),
        Field("max_turns", &INT),
        Field("max_total_tokens", &INT),
        Field("max_input_tokens", &INT),
        Field("max_output_tokens", &INT),
        Field("max_reasoning_tokens", &INT),
        Field("max_tool_calls", &INT),
        Field("max_delegated_tasks", &INT),
        Field("max_model_calls", &INT),
        Field("max_session_turns", &INT),
        Field("max_total_cost_usd", &FLOAT),
        Field("session_directory", &STR),
        Field("scratchpad_root", &STR),
        Field("tool_allowlist", &Ty::Slice(&Ty::Str)),
    ],
);

/// Go's `chatReq`.
static CHAT: Ty = Ty::Struct("service.chatReq", "chatReq", &[Field("prompt", &STR), Field("resume_session_id", &STR)]);

/// Go's `readBody`: the body (8 MiB at most, within its deadline) read as JSON into the request's struct.
fn read_body(ex: &mut Exchange, t: &Ty) -> Result<Val, Response> {
    let body = match ex.read_body(MAX_BODY) {
        Ok(b) => b,
        Err(BodyErr::TooLarge) => return Err(detail(413, "request body too large")),
        Err(BodyErr::Broken) => {
            let mut r = detail(400, "request body could not be read");
            r.set("Connection", "close");
            return Err(r);
        }
    };
    ex.set_read_deadline(None);
    let (v, err) = gostruct::unmarshal(t, &body);
    let Some(e) = err else { return Ok(v) };
    Err(match type_error(&e.0) {
        Some((field, typ)) => invalid(&field, &format!("wrong type: expected {typ}"), "type_error"),
        None => invalid("", "request body is not valid JSON", "json_invalid"),
    })
}

/// The field and type of Go's `*json.UnmarshalTypeError` from its text (a number past a field's range is one too); None
/// for any other error.
fn type_error(msg: &str) -> Option<(String, String)> {
    let rest = msg.strip_prefix("json: cannot unmarshal ")?;
    let (_, rest) = rest.split_once(" into ")?;
    let (target, typ) = rest.rsplit_once(" of type ")?;
    let field = if target.starts_with("Go value") {
        String::new()
    } else {
        let t = target.strip_prefix("Go struct field ").unwrap_or(target);
        let t = t.strip_prefix("createReq.").or_else(|| t.strip_prefix("chatReq.")).unwrap_or(t);
        t.to_owned()
    };
    Some((field, typ.to_owned()))
}

fn opt_str(v: Option<&Val>) -> Option<String> {
    match v {
        Some(Val::Ptr(Some(b))) => match &**b {
            Val::Str(s) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn opt_bool(v: Option<&Val>) -> Option<bool> {
    match v {
        Some(Val::Ptr(Some(b))) => match **b {
            Val::Bool(x) => Some(x),
            _ => None,
        },
        _ => None,
    }
}

fn opt_i64(v: Option<&Val>) -> Option<i64> {
    match v {
        Some(Val::Ptr(Some(b))) => match **b {
            Val::Int(x) => Some(x),
            _ => None,
        },
        _ => None,
    }
}

fn opt_f64(v: Option<&Val>) -> Option<f64> {
    match v {
        Some(Val::Ptr(Some(b))) => match **b {
            Val::Float(x) => Some(x),
            _ => None,
        },
        _ => None,
    }
}

// ---- paths -----------------------------------------------------------------------------------------------------------------

fn lossy(b: &[u8]) -> String {
    gotext::lossy(b)
}

/// Go's `resolve`: absolute, with links followed through the deepest part that exists.
pub(crate) fn resolve(p: &str) -> Vec<u8> {
    let abs = match gopath::abs(p.as_bytes()) {
        Ok(a) => a,
        Err(_) => return gopath::clean(p.as_bytes()),
    };
    let mut rest: Vec<u8> = Vec::new();
    let mut cur = abs.clone();
    loop {
        if let Ok(real) = gopath::eval_symlinks(&cur) {
            return gopath::join(&[&real, &rest]);
        }
        let parent = gopath::dir(&cur);
        if parent == cur {
            return abs;
        }
        rest = gopath::join(&[&gopath::base(&cur), &rest]);
        cur = parent;
    }
}

/// Go's `inside`: `p` is `root` or below it, links followed.
pub(crate) fn inside(root: &str, p: &str) -> bool {
    let Ok(rel) = gopath::rel(&resolve(root), &resolve(p)) else { return false };
    rel == b"." || (rel != b".." && !rel.starts_with(b"../") && !gopath::is_abs(&rel))
}

// ---- answers ----------------------------------------------------------------------------------------------------------------

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

fn n(v: f64) -> Any {
    Any::Number(v)
}

fn obj(kv: Vec<(&str, Any)>) -> Any {
    Any::Object(kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// Go's `writeJSON`: `json.NewEncoder(w).Encode(v)` (HTML escaped, a newline after).
fn json(code: u16, v: &Any) -> Response {
    let mut out = String::new();
    let _ = crate::gojson::write_any(&mut out, v, true);
    out.push('\n');
    let mut r = Response::new(code);
    r.set("Content-Type", "application/json");
    r.body = out.into_bytes();
    r
}

fn detail(code: u16, msg: &str) -> Response {
    json(code, &obj(vec![("detail", s(msg))]))
}

/// Go's `invalid`: the 422 body.
fn invalid(field: &str, msg: &str, typ: &str) -> Response {
    let d = obj(vec![("loc", Any::Array(vec![s("body"), s(field)])), ("msg", s(msg)), ("type", s(typ))]);
    json(422, &obj(vec![("detail", Any::Array(vec![d]))]))
}

/// Go's `Serve`: the server on `listener` until `stop` fires, then Go's `Shutdown` with 5 s of grace: no new
/// connections, idle ones closed, the busy ones waited for.
pub fn serve(server: Arc<Server>, listener: std::net::TcpListener, stop: Receiver<()>) {
    let settings = Arc::new(gohttpd::Settings {
        read_header_timeout: Duration::from_secs(15),
        idle_timeout: Duration::from_secs(120),
        write_timeout: ANSWER_WRITE_TIMEOUT,
    });
    let tracker = Arc::new(gohttpd::Tracker::default());
    let fd = std::os::fd::AsRawFd::as_raw_fd(&listener);
    let srv = server.clone();
    let handler: Arc<gohttpd::Handler> = Arc::new(move |ex: &mut Exchange| srv.handle(ex));
    let (t, s2) = (tracker.clone(), settings.clone());
    let accept = std::thread::Builder::new().name("accept".into()).spawn(move || gohttpd::accept_loop(listener, s2, handler, t));
    let _ = stop.recv();
    tracker.shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
    // SAFETY: shutting the listening socket's reading side wakes a blocked accept; the descriptor stays open (the
    // accept thread owns it).
    unsafe {
        libc::shutdown(fd, libc::SHUT_RDWR);
    }
    let until = Instant::now() + Duration::from_secs(5);
    let mut wait = Duration::from_millis(1);
    while Instant::now() < until {
        if tracker.close_idle() {
            break;
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_millis(500));
    }
    drop(accept);
    server.close_background();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_errors() {
        assert_eq!(
            type_error("json: cannot unmarshal number into Go struct field createReq.cwd of type string"),
            Some(("cwd".into(), "string".into()))
        );
        assert_eq!(
            type_error("json: cannot unmarshal number into createReq.tool_allowlist.0 of type string"),
            Some(("tool_allowlist.0".into(), "string".into()))
        );
        assert_eq!(
            type_error("json: cannot unmarshal array into Go value of type service.createReq"),
            Some(("".into(), "service.createReq".into()))
        );
        assert_eq!(
            type_error("json: cannot unmarshal number -1e999 into Go struct field createReq.max_total_cost_usd of type float64"),
            Some(("max_total_cost_usd".into(), "float64".into()))
        );
        assert!(valid_id("abc_-1") && !valid_id("../x") && !valid_id(&"x".repeat(65)));
        assert!(is_loopback_host("[::1]") && is_loopback_host("LOCALHOST") && !is_loopback_host("0.0.0.0"));
    }

    /// Only a loopback address or the name localhost is a loopback host, however another one is spelled: no name is
    /// looked up, so a name that an outside resolver or a hosts file maps to another address is never listened on.
    #[test]
    fn a_host_beyond_loopback_is_none_however_it_is_spelled() {
        for h in ["127.0.0.1", "127.8.9.10", "::1", "[::1]", "::ffff:127.0.0.1", "localhost", "LocalHost"] {
            assert!(is_loopback_host(h), "{h}");
        }
        let beyond = [
            "",
            " ",
            "0",
            "0.0.0.0",
            "::",
            "[::]",
            "::ffff:0.0.0.0",
            "192.0.2.7",
            "198.51.100.7",
            "2001:db8::7",
            "::ffff:192.0.2.7",
            "example.invalid",
            "localhost.",
            "localhost.example.invalid",
            "127.0.0.1.example.invalid",
            "localhost:80",
            " 127.0.0.1",
            "127.0.0.1 ",
            "127.0.0.1:80",
            "127.1",
            "0x7f.0.0.1",
            "0177.0.0.1",
            "2130706433",
            "127.0.0.1%lo",
            "::1%lo",
            "fe80::1%lo",
            "127.0.0.1,192.0.2.7",
            "*",
        ];
        for h in beyond {
            assert!(!is_loopback_host(h), "{h:?}");
        }
    }

    /// A service with a pool of one session in a made-up home (no model is ever called).
    fn pool_of_one(d: &str) -> Server {
        Server::new(Config {
            token: String::new(),
            model: "test".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: String::new(),
            session_dir: format!("{d}/sessions"),
            scratchpad_root: String::new(),
            max_sessions: 1,
            permit_shell: false,
            permit_write: false,
            permit_backend_override: false,
            cwd_roots: Vec::new(),
            home: d.to_owned(),
            getenv: Arc::new(|_: &str| String::new()),
            discover: false,
            escalation: None,
        })
    }

    /// A session of that service in the made-up home and workspace, and a tool context for starting a process on its
    /// manager as its bash tool would.
    fn session(server: &Server, d: &str) -> (Sender<Job>, Arc<ProcManager>, crate::tools::registry::Context) {
        let spec = WorkerSpec {
            model: ModelConfig { model: "test".into(), base_url: "http://127.0.0.1:1/v1".into(), ..ModelConfig::default() },
            runtime: default_runtime(d),
            allowlist: Some(Vec::new()),
            home: d.to_owned(),
            getenv: Arc::new(|_: &str| String::new()),
            discover: false,
            escalation: None,
            session_dir: format!("{d}/sessions"),
            runtime_dir: String::new(),
            live: server.live.clone(),
            build_scrub: runkit::scrubber(&[]),
            scrub: runkit::scrubber(&[]),
        };
        let (_, tx) = start_worker(spec).unwrap();
        let procs = server.live.lock().0.last().cloned().expect("the new session's manager is live");
        let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default()).into_bytes();
        let tc = crate::tools::registry::Context {
            root: d.to_owned(),
            environ: Some(Arc::new(move || vec![path.clone()])),
            procs: Some(procs.clone()),
            ..Default::default()
        };
        (tx, procs, tc)
    }

    fn status_becomes(p: &crate::tools::exec::BackgroundProc, want: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        while p.snapshot().0 != want && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        p.snapshot().0 == want
    }

    /// What a session started in the background is stopped when the session leaves the pool, and what the sessions
    /// still pooled started is stopped when the service ends.
    #[test]
    fn a_sessions_background_processes_end_with_it() {
        let dir = std::env::temp_dir().join(format!("sarina-service-procs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().into_owned();
        let server = pool_of_one(&d);
        let (tx, procs, tc) = session(&server, &d);
        let evicted = procs.start("exec sleep 300", &tc).unwrap();
        server.add("first".into(), tx);
        let (tx, procs, tc) = session(&server, &d);
        let pooled = procs.start("exec sleep 300", &tc).unwrap();
        // the pool holds one session: adding the second evicts the first, whose thread then stops what it started
        server.add("second".into(), tx);
        assert!(status_becomes(&evicted, "killed"), "an evicted session's process is {}", evicted.snapshot().0);
        assert_eq!(pooled.snapshot().0, "running");
        server.close_background();
        assert_eq!(pooled.snapshot().0, "killed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether the process is gone, read from /proc (nothing is signalled): no entry, or one only waiting to be reaped.
    fn pid_gone(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z')),
            Err(_) => true,
        }
    }

    /// The pid a stand-in wrote to `file`, waited for (it writes it once it is set up).
    fn written_pid(file: &std::path::Path) -> i32 {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            if let Some(pid) = text.strip_suffix('\n').and_then(|p| p.parse().ok()) {
                return pid;
            }
            assert!(Instant::now() < until, "the stand-in never wrote {file:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The service ends while an evicted session's thread is still stopping a process that ignores SIGTERM (it has sent
    /// SIGTERM and would send SIGKILL two seconds later): the end waits for that session's manager too, and by pid the
    /// process is not left when it returns.
    #[test]
    fn the_end_of_the_service_waits_for_an_evicted_session() {
        let dir = std::env::temp_dir().join(format!("sarina-service-evicted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().into_owned();
        let server = pool_of_one(&d);
        let (tx, procs, tc) = session(&server, &d);
        let stubborn = procs.start("trap '' TERM; echo $$ > evicted.pid; exec sleep 300", &tc).unwrap();
        let pid = written_pid(&dir.join("evicted.pid"));
        assert_eq!(pid, stubborn.pid);
        server.add("first".into(), tx);
        let (tx, _, _) = session(&server, &d);
        server.add("second".into(), tx);
        // long enough for the first session's thread to have begun stopping, far short of its SIGKILL
        std::thread::sleep(Duration::from_millis(300));
        assert!(!pid_gone(pid));
        server.close_background();
        assert!(pid_gone(pid), "the evicted session's process {pid} outlived the service");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The service ends while a session runs a command in the foreground that ignores SIGTERM: by pid it is not left
    /// when the end returns, and the turn sees an interrupted command. After it no session starts anything, an old one
    /// or a new one.
    #[test]
    fn nothing_a_session_started_outlives_the_service() {
        let dir = std::env::temp_dir().join(format!("sarina-service-end-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().into_owned();
        let server = pool_of_one(&d);
        let (tx, pooled, tc) = session(&server, &d);
        server.add("first".into(), tx);
        let tc2 = tc.clone();
        let turn = std::thread::spawn(move || {
            let command = "trap '' TERM; echo $$ > foreground.pid; exec sleep 300";
            crate::tools::exec::run_foreground(command, &tc2, Duration::from_secs(60), None)
        });
        let pid = written_pid(&dir.join("foreground.pid"));
        assert!(!pid_gone(pid));
        server.close_background();
        assert!(pid_gone(pid), "the foreground command {pid} outlived the service");
        assert!(turn.join().unwrap().unwrap().interrupted);
        assert!(pooled.start("echo $$ > late.pid", &tc).is_err(), "a turn in flight started a process after the end");
        // a session made after the end: its manager is closed as it joins and is not kept (the helper would hand back
        // the old session's manager here, the last one in the list)
        let (_tx, _, _) = session(&server, &d);
        let late = Arc::new(ProcManager::default());
        server.live.add(&late);
        assert!(late.start("echo $$ > new.pid", &tc).is_err(), "a session made after the end started a process");
        assert!(!server.live.lock().0.iter().any(|p| Arc::ptr_eq(p, &late)));
        assert!(!dir.join("late.pid").exists() && !dir.join("new.pid").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- the service on a loopback port the kernel picks, against stand-ins for the model's server ----------------------

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    const TOKEN: &str = "made-up-service-token-0123";
    const OPERATOR_KEY: &str = "sk-made-up-operator-key-456789";

    /// What a stand-in backend was asked: each request's line and its `Authorization` header.
    type Seen = Arc<Mutex<Vec<(String, String)>>>;

    /// A stand-in for a model's server: every request's line and `Authorization` header kept; a chat completion is
    /// answered with one sentence, anything else (the context-window probes) with 404.
    fn backend() -> (String, Seen) {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for c in ln.incoming() {
                let Ok(mut c) = c else { return };
                let _ = c.set_read_timeout(Some(Duration::from_secs(10)));
                let Ok(clone) = c.try_clone() else { continue };
                let mut r = BufReader::new(clone);
                let (mut line, mut auth, mut len) = (String::new(), String::new(), 0usize);
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("authorization") {
                            auth = v.trim().to_owned();
                        } else if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; len.min(4 << 20)];
                let _ = r.read_exact(&mut body);
                let chat = line.starts_with("POST ") && line.contains("/chat/completions");
                seen2.lock().unwrap().push((line.trim().to_owned(), auth));
                let answer = if chat {
                    let b = r#"{"id":"c","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"Done."},"finish_reason":"stop"}],"usage":{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}",
                        b.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_owned()
                };
                let _ = c.write_all(answer.as_bytes());
            }
        });
        (url, seen)
    }

    /// The service in a made-up home and workspace under `d`, on a loopback port the kernel picks, with a token and the
    /// operator's key for `base_url`; its address and what stops it.
    fn service_on_loopback(d: &str, base_url: &str) -> (std::net::SocketAddr, Sender<()>) {
        std::fs::create_dir_all(format!("{d}/ws")).unwrap();
        let server = Arc::new(Server::new(Config {
            token: TOKEN.into(),
            model: "made-up-model".into(),
            base_url: base_url.to_owned(),
            api_key: OPERATOR_KEY.into(),
            session_dir: format!("{d}/sessions"),
            scratchpad_root: format!("{d}/scratch"),
            max_sessions: 4,
            permit_shell: false,
            permit_write: false,
            permit_backend_override: true,
            cwd_roots: vec![format!("{d}/ws")],
            home: d.to_owned(),
            getenv: Arc::new(|_: &str| String::new()),
            discover: true,
            escalation: None,
        }));
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let (stop, stopped) = channel();
        std::thread::spawn(move || serve(server, ln, stopped));
        (addr, stop)
    }

    /// One request with the token, on a connection of its own: the status and the body as it came.
    fn post(addr: std::net::SocketAddr, method: &str, path: &str, body: &[u8]) -> (u16, String) {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        // a refusal may come before the whole body is taken
        let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(body));
        let mut got = Vec::new();
        let _ = c.read_to_end(&mut got);
        let text = String::from_utf8_lossy(&got).into_owned();
        let status = text.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        (status, text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default())
    }

    /// A session created with `more` in its request, and one turn in it.
    fn create_and_chat(addr: std::net::SocketAddr, d: &str, more: &str) {
        let (status, body) = post(addr, "POST", "/v1/sessions", format!(r#"{{"cwd":"{d}/ws","tool_allowlist":[]{more}}}"#).as_bytes());
        assert_eq!(status, 200, "{body}");
        let id = body.split(r#""session_id":""#).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_owned();
        let (status, body) = post(addr, "POST", &format!("/v1/sessions/{id}/chat"), br#"{"prompt":"hello"}"#);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("Done."), "{body}");
    }

    fn temp(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("sarina-service-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap().to_string_lossy().into_owned()
    }

    /// The operator's API key goes to the operator's backend only: a caller that names another `base_url` gets the key
    /// it sent with it, or none, in the chat's requests and in the context-window probes alike.
    #[test]
    fn the_operators_key_stays_with_the_operators_backend() {
        let d = temp("key");
        let (own_url, own) = backend();
        let (other_url, other) = backend();
        let (addr, stop) = service_on_loopback(&d, &own_url);
        let keys = |seen: &Seen| -> Vec<String> {
            let mut k: Vec<String> = std::mem::take(&mut *seen.lock().unwrap()).into_iter().map(|(_, auth)| auth).collect();
            k.sort();
            k.dedup();
            k
        };

        // another backend, no key with it: nothing of the operator's key arrives there
        create_and_chat(addr, &d, &format!(r#","base_url":"{other_url}""#));
        let asked: Vec<(String, String)> = other.lock().unwrap().clone();
        assert!(asked.iter().any(|(line, _)| line.contains("/chat/completions")), "{asked:?}");
        assert!(asked.len() > 1, "the context-window probes go there too: {asked:?}");
        assert_eq!(keys(&other), ["Bearer"]);
        assert!(keys(&own).is_empty());
        // the same with an empty or a null key
        for key in [r#""""#, "null"] {
            create_and_chat(addr, &d, &format!(r#","base_url":"{other_url}","api_key":{key}"#));
            assert_eq!(keys(&other), ["Bearer"], "api_key {key}");
        }
        // another backend with a key of the caller's: that key
        create_and_chat(addr, &d, &format!(r#","base_url":"{other_url}","api_key":"sk-made-up-caller-key-777777""#));
        assert_eq!(keys(&other), ["Bearer sk-made-up-caller-key-777777"]);
        // a caller that holds the operator's key may send it where it likes: it is the caller's to send
        create_and_chat(addr, &d, &format!(r#","base_url":"{other_url}","api_key":"{OPERATOR_KEY}""#));
        assert_eq!(keys(&other), [format!("Bearer {OPERATOR_KEY}")]);
        assert!(keys(&own).is_empty());
        // no other backend named (or the operator's own, spelled the same): the operator's key, to the operator's backend
        create_and_chat(addr, &d, "");
        assert_eq!(keys(&own), [format!("Bearer {OPERATOR_KEY}")]);
        create_and_chat(addr, &d, &format!(r#","base_url":"{own_url}""#));
        assert_eq!(keys(&own), [format!("Bearer {OPERATOR_KEY}")]);
        assert!(keys(&other).is_empty());
        let _ = stop.send(());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A stand-in for a server nothing may dial: every connection made to it is counted and closed.
    fn untouched() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = connections.clone();
        std::thread::spawn(move || {
            for _ in ln.incoming().flatten() {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        (url, connections)
    }

    /// A session file is a transcript: the server it names is never dialled. A conversation resumed from a file that
    /// names another model server (the address changed since, or the file was planted) goes on with the service's own
    /// backend and the operator's key, and the file then names that backend.
    #[test]
    fn a_resumed_session_file_never_chooses_the_backend() {
        let d = temp("resume-server");
        let (own_url, own) = backend();
        let (file_url, dialled) = untouched();
        let (addr, stop) = service_on_loopback(&d, &own_url);
        std::fs::create_dir_all(format!("{d}/sessions")).unwrap();
        let file = format!("{d}/sessions/old1.json");
        let doc = format!(
            r#"{{"session_id":"old1","model_config":{{"model":"made-up-model","base_url":"{file_url}","temperature":0}},
            "runtime_config":{{"cwd":"{d}/ws","max_turns":12,"permissions":{{"allow_file_write":true,"allow_shell_commands":true}}}},
            "system_prompt_parts":["You are a test."],"user_context":{{}},"system_context":{{}},
            "messages":[{{"role":"user","content":"first question"}},{{"role":"assistant","content":"first answer"}}],"turns":1,"tool_calls":0}}"#
        );
        std::fs::write(&file, doc).unwrap();
        let (status, body) = post(addr, "POST", "/v1/sessions", format!(r#"{{"cwd":"{d}/ws","tool_allowlist":[]}}"#).as_bytes());
        assert_eq!(status, 200, "{body}");
        let id = body.split(r#""session_id":""#).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_owned();
        let (status, body) =
            post(addr, "POST", &format!("/v1/sessions/{id}/chat"), br#"{"prompt":"and then?","resume_session_id":"old1"}"#);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("Done.") && body.contains(r#""session_id":"old1""#), "{body}");
        assert_eq!(dialled.load(std::sync::atomic::Ordering::SeqCst), 0, "the server the session file names was dialled");
        let asked: Vec<(String, String)> = own.lock().unwrap().clone();
        assert!(asked.iter().any(|(line, _)| line.contains("/chat/completions")), "{asked:?}");
        assert!(asked.iter().all(|(_, auth)| auth == &format!("Bearer {OPERATOR_KEY}")), "{asked:?}");
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains(&own_url) && !saved.contains(&file_url), "{saved}");
        assert!(saved.contains("first answer") && saved.contains("and then?"), "{saved}");
        let _ = stop.send(());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A session file names only itself: one that holds another session's id (`demo.json` saying it is `other`) would
    /// be continued with the other session's notes and saved over the other session's file. It is not found, the
    /// backend is not asked, and the other session and its notes are as they were.
    #[test]
    fn a_session_file_that_holds_another_id_is_not_resumed() {
        let d = temp("resume-inner-id");
        let (own_url, own) = backend();
        let (addr, stop) = service_on_loopback(&d, &own_url);
        std::fs::create_dir_all(format!("{d}/sessions")).unwrap();
        let doc = |id: &str, said: &str| {
            format!(
                r#"{{"session_id":"{id}","model_config":{{"model":"made-up-model","temperature":0}},
                "runtime_config":{{"cwd":"{d}/ws","max_turns":12}},"system_prompt_parts":["You are a test."],"user_context":{{}},
                "system_context":{{}},"messages":[{{"role":"user","content":"{said}"}},{{"role":"assistant","content":"first answer"}}],
                "turns":1,"tool_calls":0}}"#
            )
        };
        let other = doc("other", "the other session's question");
        std::fs::write(format!("{d}/sessions/other.json"), &other).unwrap();
        std::fs::write(format!("{d}/sessions/other.notes.md"), "## Notes\nthe other session's notes\n").unwrap();
        std::fs::write(format!("{d}/sessions/demo.json"), doc("other", "planted")).unwrap();
        std::fs::write(format!("{d}/sessions/up.json"), doc("../up", "planted")).unwrap();
        let (status, body) = post(addr, "POST", "/v1/sessions", format!(r#"{{"cwd":"{d}/ws","tool_allowlist":[]}}"#).as_bytes());
        assert_eq!(status, 200, "{body}");
        let id = body.split(r#""session_id":""#).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_owned();
        let asked_before = own.lock().unwrap().len();
        for planted in ["demo", "up"] {
            let (status, body) = post(
                addr,
                "POST",
                &format!("/v1/sessions/{id}/chat"),
                format!(r#"{{"prompt":"and then?","resume_session_id":"{planted}"}}"#).as_bytes(),
            );
            assert_eq!(status, 404, "{planted}: {body}");
            assert!(body.contains("session to resume not found in this session's directory"), "{body}");
        }
        assert_eq!(own.lock().unwrap().len(), asked_before, "the backend was asked for a session that was refused");
        assert_eq!(std::fs::read_to_string(format!("{d}/sessions/other.json")).unwrap(), other);
        assert_eq!(std::fs::read_to_string(format!("{d}/sessions/other.notes.md")).unwrap(), "## Notes\nthe other session's notes\n");
        assert!(std::fs::read_to_string(format!("{d}/sessions/demo.json")).unwrap().contains("planted"));
        // the session itself is resumed by its own name
        let (status, body) =
            post(addr, "POST", &format!("/v1/sessions/{id}/chat"), br#"{"prompt":"and then?","resume_session_id":"other"}"#);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(r#""session_id":"other""#), "{body}");
        let _ = stop.send(());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// JSON nested 5,000 deep, and deeper than the reader allows, in a request's body: an error for the caller, and the
    /// service goes on answering.
    #[test]
    fn deeply_nested_json_is_an_error_not_the_end_of_the_service() {
        let d = temp("deep");
        let (addr, stop) = service_on_loopback(&d, "http://127.0.0.1:1/v1");
        let nest = |open: &str, close: &str, n: usize| format!("{}1{}", open.repeat(n), close.repeat(n));
        for n in [5_000, 9_990, 20_000] {
            for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
                let deep = nest(open, close, n);
                let bodies = [
                    deep.clone(),
                    format!(r#"{{"cwd":{deep}}}"#),
                    format!(r#"{{"cwd":"{d}/ws","tool_allowlist":{deep}}}"#),
                    format!(r#"{{"cwd":"{d}/ws","no_such_field":{deep},"tool_allowlist":7}}"#),
                ];
                for (i, body) in bodies.iter().enumerate() {
                    let (status, answer) = post(addr, "POST", "/v1/sessions", body.as_bytes());
                    assert_eq!(status, 422, "{n} levels of {open:?}, body {i}: {answer}");
                }
            }
        }
        let (status, answer) = post(addr, "GET", "/healthz", b"");
        assert_eq!(status, 200, "{answer}");
        assert!(answer.contains(r#""status":"ok""#), "{answer}");
        let _ = stop.send(());
        let _ = std::fs::remove_dir_all(&d);
    }
}
