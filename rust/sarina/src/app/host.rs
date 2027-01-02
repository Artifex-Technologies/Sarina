//! Not in Go (SAR-138): the app host's core, the part of `sarina app-host` that is not the socket. One conversation at a
//! time and one run in it, the run's events in a bounded ring that clients follow by sequence number, the approval
//! cards a run waits on, and the readers a window asks for. Adapted from the console's `gui/run.rs` (the run slot, the
//! approval wait with its timeout, the event mapping, the scrubber on everything that leaves), with three differences
//! on purpose: the cards follow [`super::cards`] (no grant for a whole session, a task grant only for file writes inside
//! the workspace), what a run may do comes from the access tier alone (no setting here can raise it), and the events the
//! console dropped (a replaced answer, a withdrawn nudge, the answer checks, the tier events) are kept.
//!
//! The host never listens on a network: [`super::wire`] speaks the protocol on a Unix socket of this account.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use super::cards;
use super::readers;
use super::state::State;
use crate::agent::run::{PlanDecision, RunResult, PLAN_REVISE};
use crate::cli::Getenv;
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::gotext;
use crate::runkit::{self, Scrub};
use crate::tools::registry::ApprovalRequest;

/// How long an unanswered card waits before it is a deny.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
/// How many saved sessions are looked at for the newest one to continue.
const NEWEST_LOOK: usize = 20;
/// How many answered cards are remembered, so a late answer is `conflict` rather than `not_found`.
const ANSWERED_KEPT: usize = 256;

/// The bounds a host keeps to (tests make some smaller).
#[derive(Clone, Debug)]
pub struct Limits {
    /// events kept for a client that reconnects
    pub ring: usize,
    /// clients connected at once
    pub max_clients: usize,
    /// the longest line a client may send, without its newline
    pub max_line: usize,
    /// the longest line the host sends; a longer answer is refused as `too_large`
    pub max_out_line: usize,
    /// the time a client has for its hello line
    pub handshake: Duration,
    /// the time a line may take from its first byte to its newline
    pub line_time: Duration,
    /// the time one line may take to be written to a client that does not read
    pub write_timeout: Duration,
    /// answers queued for one client before its reading pauses
    pub outbox: usize,
    /// the host ends after this long with no client, no run, no card and no background process (None: never)
    pub idle_exit: Option<Duration>,
    /// how often the conversation marker's time is made now while it is kept ([`crate::convmark::REFRESH`])
    pub marker_refresh: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            ring: 4000,
            max_clients: 8,
            max_line: 1 << 20,
            max_out_line: 16 << 20,
            handshake: Duration::from_secs(10),
            line_time: Duration::from_secs(30),
            write_timeout: Duration::from_secs(10),
            outbox: 32,
            idle_exit: Some(Duration::from_secs(300)),
            marker_refresh: crate::convmark::REFRESH,
        }
    }
}

/// What a host is started with.
#[derive(Clone)]
pub struct Config {
    /// the model, the workspace (`cwd`) and the session folder; its permission and approval settings are not used
    pub initial: State,
    /// "" = the user's real home
    pub home: String,
    pub getenv: Getenv,
    pub discover: bool,
    /// zero: [`APPROVAL_TIMEOUT`]
    pub approval_timeout: Duration,
    /// the access tier every run gets; None: read for each run from the environment under Heimdall's cap
    /// (`config::access_tier_from_env`). Tests only.
    pub tier: Option<i64>,
    pub limits: Limits,
    /// `$XDG_RUNTIME_DIR`, where the conversation marker is kept (`labyrinth-sarina/conv-app.session`); "" keeps none
    pub runtime_dir: String,
}

/// An error a request is answered with: a short code a client can act on, and a sentence for a person.
#[derive(Clone, Debug, PartialEq)]
pub struct ReqErr {
    pub code: &'static str,
    pub msg: String,
}

pub fn req_err(code: &'static str, msg: impl Into<String>) -> ReqErr {
    ReqErr { code, msg: msg.into() }
}

/// One event of the ring: its number, its name, and its line (without the newline).
#[derive(Clone)]
pub struct Ev {
    pub seq: i64,
    pub line: Arc<str>,
}

/// One connected client's queue, kept under the host's lock.
pub(crate) struct Slot {
    pub outbox: VecDeque<String>,
    /// the last event the client was sent, once it asked for events
    pub cursor: Option<i64>,
    pub closed: bool,
    /// the writer holds lines it took and has not finished writing
    pub writing: bool,
    /// to end the connection from another thread
    pub stream: Option<std::os::unix::net::UnixStream>,
}

/// What the host's lock guards.
pub(crate) struct Inner {
    /// the conversation `start` continues when it names none ("" none yet: the newest saved one, else a new one)
    pub current: String,
    pub run: Option<Arc<Run>>,
    pub seq: i64,
    pub ring: VecDeque<Ev>,
    pub approvals: BTreeMap<String, Arc<Approval>>,
    /// the cards answered, timed out or cancelled (the newest [`ANSWERED_KEPT`]): a card is answered once
    answered: VecDeque<String>,
    next_app: i64,
    pub clients: BTreeMap<u64, Slot>,
    pub next_client: u64,
    /// when the host last became idle (no client, no run)
    pub idle_since: Instant,
    pub stopping: bool,
    /// the current conversation was deleted: a `start` that names none begins a new one, not the newest saved one
    begin_new: bool,
}

/// The app host's core.
pub struct Host {
    pub cfg: Config,
    st: State,
    /// the processes runs start in the background; stopped when another conversation is taken up, closed when the
    /// host ends (nothing a run started outlives the host)
    pub(crate) procs: Arc<crate::tools::exec::ProcManager>,
    inner: Mutex<Inner>,
    /// woken on every event, every queued answer and every closed client
    pub(crate) wake: Condvar,
    scrub: Scrub,
    /// the session folder's watch, made again after a run when the folder was not there yet
    pub watch: std::sync::OnceLock<Arc<super::watch::Watch>>,
    /// the notes as a client is told of them; None until one asks (SAR-264)
    notes: Mutex<Option<super::notes::Index>>,
    /// the conversation marker, as last kept
    marker: Mutex<Marker>,
}

/// The conversation marker as the host last left it.
struct Marker {
    /// it may be there: made by this host, or left by one that was killed (so the first look removes a leftover)
    maybe_there: bool,
    /// when its time was last made now
    kept: Option<Instant>,
    /// the conversation it names
    held: String,
}

pub const STATE_RUNNING: &str = "running";
pub const STATE_WAITING: &str = "waiting_approval";
pub const STATE_FINISHED: &str = "finished";

/// One run: a prompt in the conversation, until its `done`.
pub struct Run {
    pub id: String,
    pub ctx: Ctx,
    pub started: SystemTime,
    pub scrub: Scrub,
    m: Mutex<RunState>,
    done: Condvar,
}

#[derive(Default)]
struct RunState {
    finished: bool,
    waiting: i64,
    sess_id: String,
    /// file writes inside the workspace allowed for the rest of this run
    task_writes: bool,
}

impl Run {
    fn st(&self) -> MutexGuard<'_, RunState> {
        self.m.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn running(&self) -> bool {
        !self.st().finished
    }

    pub fn state(&self) -> &'static str {
        let st = self.st();
        if st.finished {
            STATE_FINISHED
        } else if st.waiting > 0 {
            STATE_WAITING
        } else {
            STATE_RUNNING
        }
    }

    pub fn session(&self) -> String {
        self.st().sess_id.clone()
    }

    fn finish(&self) {
        self.st().finished = true;
        self.done.notify_all();
    }

    /// Waits at most `d` for the run's end; whether it ended.
    pub fn wait(&self, d: Duration) -> bool {
        let until = Instant::now() + d;
        let mut st = self.st();
        while !st.finished {
            let now = Instant::now();
            if now >= until {
                return false;
            }
            st = self.done.wait_timeout(st, until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
        true
    }
}

/// One approval card a run waits on.
pub struct Approval {
    pub id: String,
    pub kind: String,
    pub run_id: String,
    pub session_id: String,
    pub tool: String,
    /// the call a tool card is for, as its `tool_call` event names it
    pub tool_call_id: String,
    pub effect: String,
    pub arguments: Any,
    pub plan: String,
    pub summary: String,
    pub risk: String,
    pub choices: &'static [&'static str],
    pub created: String,
    decide: SyncSender<(String, String)>,
}

/// A `start` request, read from the client's line.
#[derive(Default, Debug)]
pub struct StartReq {
    pub prompt: String,
    /// continue this saved session
    pub session: Option<String>,
    /// begin a new conversation
    pub new: bool,
    pub pasted: BTreeMap<String, String>,
}

/// What `start` answers.
pub struct Started {
    pub run: Arc<Run>,
    /// the session continued ("" for a new conversation: its id comes with `done`)
    pub session_id: String,
}

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

fn obj(kv: Vec<(&str, Any)>) -> Any {
    Any::Object(kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

pub fn json_any(v: &Any) -> String {
    crate::gojson::any_json(v, false).unwrap_or_else(|_| "null".into())
}

pub fn json_str(v: &str) -> String {
    json_any(&s(v))
}

/// An object from JSON already written, its keys in sorted order.
pub fn raw_obj(m: &BTreeMap<&str, String>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in m.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_str(k));
        out.push(':');
        out.push_str(v);
    }
    out.push('}');
    out
}

/// The marker of the voice path's spoken rules in a session's system prompt (packaging/voice's `SPOKEN_BRIEF`).
const SPOKEN_MARK: &str = "Your answer is spoken aloud";

/// Where a session's last turn came from: `voice` when the voice path's spoken rules are in its system prompt (each
/// run writes the system prompt anew, so a spoken turn after a typed one makes it `voice`, and the other way round).
pub fn origin(sess: &crate::session::Session) -> &'static str {
    if sess.system_prompt_parts.iter().any(|p| p.contains(SPOKEN_MARK))
        || sess.messages.first().is_some_and(|m| m.role == "system" && m.content.contains(SPOKEN_MARK))
    {
        "voice"
    } else {
        "app"
    }
}

/// Whether another program is in the conversation `id`, by the markers in `runtime` but the one named `own`
/// ([`crate::convmark::elsewhere`]): then it may not be deleted. The app host and the console ask.
pub(crate) fn free_elsewhere(runtime: &str, id: &str, own: Option<&str>) -> Result<(), ReqErr> {
    use crate::convmark::Elsewhere;
    match crate::convmark::elsewhere(runtime, id, own) {
        Elsewhere::Free => Ok(()),
        Elsewhere::InUse => Err(req_err(
            "busy",
            "that conversation is open somewhere else (by voice, in a terminal, in another window, or in another app). End it there first",
        )),
        Elsewhere::Unknown => {
            Err(req_err("busy", "Sarina is in use somewhere else, maybe in that conversation. Try again when that's finished"))
        }
    }
}

/// `<id>.json` and `<id>.notes.md` removed from the session folder `dir` (a folder of this account), through its
/// descriptor: each name must be this account's own regular file, or missing for the notes; a link (never followed),
/// a folder or another account's file under either name refuses the whole deletion before anything is removed.
/// Whether there were notes.
pub(crate) fn remove_session_files(dir: &str, id: &str) -> Result<bool, ReqErr> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let gone = || req_err("not_found", "couldn't find that conversation");
    let dir = crate::testguard::checked_dir("the session folder", dir);
    let Ok(c) = std::ffi::CString::new(dir) else { return Err(gone()) };
    // SAFETY: a NUL-terminated path; the descriptor is owned by the OwnedFd below.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(gone());
    }
    // SAFETY: fd was just opened and is owned here.
    let folder = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: geteuid has no preconditions.
    let me = unsafe { libc::geteuid() };
    // SAFETY: a zeroed stat is a valid value for fstat to fill in; the descriptor is open.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(folder.as_raw_fd(), &mut st) } != 0 || st.st_uid != me {
        return Err(req_err("conflict", "the folder with the conversations belongs to another account. Nothing was deleted"));
    }
    // what is under `name`: None missing, Some(true) this account's own regular file, Some(false) anything else
    let what = |name: &std::ffi::CStr| -> Option<bool> {
        // SAFETY: a zeroed stat is a valid value for fstatat to fill in; an open folder's descriptor and a
        // NUL-terminated name; AT_SYMLINK_NOFOLLOW describes a link itself.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(folder.as_raw_fd(), name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            return (std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOENT)).then_some(false);
        }
        Some(st.st_mode & libc::S_IFMT == libc::S_IFREG && st.st_uid == me)
    };
    let (Ok(file), Ok(notes)) = (std::ffi::CString::new(format!("{id}.json")), std::ffi::CString::new(format!("{id}.notes.md"))) else {
        return Err(gone());
    };
    let refused =
        |what: &str| req_err("conflict", format!("{what} isn't a regular file of this account (it may be a link). Nothing was deleted"));
    match what(&file) {
        None => return Err(gone()),
        Some(false) => return Err(refused("the conversation's file")),
        Some(true) => {}
    }
    let has_notes = match what(&notes) {
        None => false,
        Some(true) => true,
        Some(false) => return Err(refused("the conversation's notes file")),
    };
    // the notes first: a conversation left without its notes is whole (a run writes them again), notes left without
    // their conversation are not. unlinkat removes the name itself, never what a link there would point to.
    for (name, wanted) in [(&notes, has_notes), (&file, true)] {
        // SAFETY: an open folder's descriptor and a NUL-terminated name.
        if wanted && unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ENOENT) {
                return Err(req_err("failed", format!("couldn't delete the conversation: {e}")));
            }
        }
    }
    Ok(has_notes)
}

impl Host {
    pub fn new(mut cfg: Config) -> Host {
        if cfg.approval_timeout.is_zero() {
            cfg.approval_timeout = APPROVAL_TIMEOUT;
        }
        let st = cfg.initial.clone();
        let scrub = runkit::scrubber(&[&st.api_key]);
        Host {
            cfg,
            st,
            procs: Arc::default(),
            inner: Mutex::new(Inner {
                current: String::new(),
                run: None,
                seq: 0,
                ring: VecDeque::new(),
                approvals: BTreeMap::new(),
                answered: VecDeque::new(),
                next_app: 0,
                clients: BTreeMap::new(),
                next_client: 0,
                idle_since: Instant::now(),
                stopping: false,
                begin_new: false,
            }),
            wake: Condvar::new(),
            scrub,
            watch: std::sync::OnceLock::new(),
            notes: Mutex::default(),
            marker: Mutex::new(Marker { maybe_there: true, kept: None, held: String::new() }),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Waits at most `d` for the next wake-up, the lock given back.
    pub(crate) fn wait<'a>(&self, g: MutexGuard<'a, Inner>, d: Duration) -> MutexGuard<'a, Inner> {
        self.wake.wait_timeout(g, d).unwrap_or_else(|p| p.into_inner()).0
    }

    pub fn settings(&self) -> &State {
        &self.st
    }

    pub fn scrubber(&self) -> Scrub {
        self.scrub.clone()
    }

    /// The access tier in force for the next run.
    pub fn tier(&self) -> i64 {
        match self.cfg.tier {
            Some(t) => t.clamp(0, 3),
            None => crate::config::access_tier_from_env(&*self.cfg.getenv),
        }
    }

    /// The settings a run gets: what the tier allows (`config::tier_access`), every call asked about. Nothing a client
    /// sends reaches this.
    fn run_settings(&self) -> (State, i64) {
        let tier = self.tier();
        let mut st = self.st.clone();
        let access = crate::config::tier_access(tier);
        st.allow_write = access.write;
        st.allow_shell = access.shell;
        st.approval_mode = super::state::APPROVAL_ASK.into();
        (st, tier)
    }

    /// An event appended to the ring (its oldest dropped past the limit) and every client woken.
    pub fn emit(&self, run_id: &str, event: &str, fields: Vec<(&str, String)>) {
        let mut g = self.lock();
        g.seq += 1;
        let seq = g.seq;
        let mut m: BTreeMap<&str, String> = BTreeMap::new();
        m.insert("seq", seq.to_string());
        m.insert("event", json_str(event));
        m.insert("run_id", json_str(run_id));
        m.insert("at", json_str(&crate::gui::now_rfc3339()));
        for (k, v) in fields {
            m.insert(k, v);
        }
        let line: Arc<str> = raw_obj(&m).into();
        g.ring.push_back(Ev { seq, line });
        while g.ring.len() > self.cfg.limits.ring.max(1) {
            g.ring.pop_front();
        }
        drop(g);
        self.wake.notify_all();
    }

    /// The first and last sequence numbers the ring holds (first = last + 1 when it is empty).
    pub(crate) fn ring_bounds(g: &Inner) -> (i64, i64) {
        (g.ring.front().map_or(g.seq + 1, |e| e.seq), g.seq)
    }

    // ---- the agent's events ------------------------------------------------------------------------------------------

    fn on_agent_event(&self, r: &Run, effects: &crate::agent::run::RegistryWatch, e: &BTreeMap<String, Any>) {
        let typ = match e.get("type") {
            Some(Any::String(t)) => t.as_str(),
            _ => "",
        };
        let str = |k: &str| match e.get(k) {
            Some(Any::String(v)) => v.clone(),
            _ => String::new(),
        };
        let raw = |k: &str| json_any(e.get(k).unwrap_or(&Any::Null));
        let sc = |t: &str| json_str(&(r.scrub)(t));
        let turn = || ("turn", raw("turn_index"));
        match typ {
            "turn_start" => self.emit(&r.id, "turn_start", vec![turn()]),
            "content_delta" => self.emit(&r.id, "text_delta", vec![("delta", sc(&str("delta")))]),
            "assistant_message" => {
                self.emit(&r.id, "assistant_message", vec![turn(), ("content", sc(&str("content"))), ("tool_calls", raw("tool_calls"))])
            }
            "tool_start" => {
                let name = str("tool_name");
                let needs = effects.lock().unwrap_or_else(|p| p.into_inner()).get(&name).copied();
                let args = runkit::scrub_any(e.get("arguments").unwrap_or(&Any::Null), &*r.scrub);
                self.emit(
                    &r.id,
                    "tool_call",
                    vec![
                        ("tool_call_id", json_str(&str("tool_call_id"))),
                        ("name", json_str(&name)),
                        ("effect", json_str(cards::effect(&name, needs))),
                        ("arguments", json_any(&args)),
                    ],
                );
            }
            "tool_delta" => self.emit(
                &r.id,
                "tool_delta",
                vec![("tool_call_id", json_str(&str("tool_call_id"))), ("stream", json_str(&str("stream"))), ("delta", sc(&str("delta")))],
            ),
            "tool_result" => {
                let mut md = BTreeMap::new();
                if let Some(Any::Object(m)) = e.get("metadata") {
                    if let Some(k) = m.get("error_kind") {
                        md.insert("error_kind".to_owned(), k.clone());
                    }
                }
                self.emit(
                    &r.id,
                    "tool_result",
                    vec![
                        ("tool_call_id", json_str(&str("tool_call_id"))),
                        ("name", json_str(&str("tool_name"))),
                        ("ok", raw("ok")),
                        ("content", sc(&str("content"))),
                        ("metadata", json_any(&Any::Object(md))),
                    ],
                );
            }
            // the answer shown so far is replaced (a check rewrote it) or withdrawn: the window swaps its draft
            "answer_replaced" | "nudge_withdrawn" => self.emit(&r.id, typ, vec![turn(), ("answer", sc(&str("answer")))]),
            "claim_check" | "secret_hidden" => self.emit(&r.id, typ, vec![turn()]),
            "exfil_removed" => self.emit(&r.id, typ, vec![turn(), ("blocks", raw("blocks"))]),
            "security_caution" => self.emit(&r.id, typ, vec![turn(), ("what", sc(&str("what")))]),
            "tier_escalation" | "tier_refused" | "tier_redaction" | "tier_wake" | "tier_notice" => {
                self.emit(&r.id, typ, vec![("text", sc(&str("line")))])
            }
            _ => {
                for p in [
                    "auto_compact",
                    "prompt_length",
                    "reactive_compact",
                    "tool_output_cleared",
                    "session_notes",
                    "subagent_",
                    "continuation_request",
                    "task_budget_exceeded",
                ] {
                    if typ.starts_with(p) {
                        self.emit(&r.id, "info", vec![("name", json_str(typ))]);
                        return;
                    }
                }
            }
        }
    }

    // ---- approvals -------------------------------------------------------------------------------------------------------

    /// A card as a client sees it (scrubbed).
    pub fn approval_view(&self, ap: &Approval) -> Any {
        let scrub = &*self.scrub;
        let mut m = BTreeMap::new();
        for (k, v) in [
            ("approval_id", &ap.id),
            ("kind", &ap.kind),
            ("run_id", &ap.run_id),
            ("session_id", &ap.session_id),
            ("risk", &ap.risk),
            ("created_at", &ap.created),
        ] {
            m.insert(k.to_owned(), s(v));
        }
        m.insert("summary".into(), s(&scrub(&ap.summary)));
        m.insert("choices".into(), Any::Array(ap.choices.iter().map(|c| s(c)).collect()));
        m.insert("timeout_seconds".into(), Any::Int(self.cfg.approval_timeout.as_secs() as i64));
        if ap.kind == "tool" {
            m.insert("tool_name".into(), s(&ap.tool));
            m.insert("tool_call_id".into(), s(&ap.tool_call_id));
            m.insert("effect".into(), s(&ap.effect));
            m.insert("arguments".into(), runkit::scrub_any(&ap.arguments, scrub));
        } else {
            m.insert("plan".into(), s(&scrub(&ap.plan)));
        }
        Any::Object(m)
    }

    /// A card raised and waited for until it is answered, the run is cancelled or the timeout passes (a deny). The
    /// decision and whether a person gave it.
    #[allow(clippy::too_many_arguments)]
    fn ask(
        &self,
        r: &Run,
        kind: &str,
        tool: &str,
        tool_call_id: &str,
        effect: &str,
        arguments: Any,
        plan: &str,
        summary: String,
        risk: String,
        choices: &'static [&'static str],
    ) -> ((String, String), bool) {
        let (tx, rx) = sync_channel::<(String, String)>(1);
        let ap = {
            let mut g = self.lock();
            g.next_app += 1;
            let id = format!("a{}-{}", g.next_app, &crate::agent::run::new_session_id()[..8]);
            let ap = Arc::new(Approval {
                id: id.clone(),
                kind: kind.into(),
                run_id: r.id.clone(),
                session_id: r.session(),
                tool: tool.into(),
                tool_call_id: tool_call_id.into(),
                effect: effect.into(),
                arguments,
                plan: plan.into(),
                summary,
                risk,
                choices,
                created: crate::gui::now_rfc3339(),
                decide: tx,
            });
            g.approvals.insert(id, ap.clone());
            ap
        };
        r.st().waiting += 1;
        self.emit(&r.id, "approval_request", vec![("approval", json_any(&self.approval_view(&ap)))]);
        let until = Instant::now() + self.cfg.approval_timeout;
        let (d, answered) = loop {
            if r.ctx.err().is_some() {
                break (("deny".to_owned(), "the run was cancelled".to_owned()), false);
            }
            let now = Instant::now();
            if now >= until {
                break (("deny".to_owned(), "no answer before the approval timeout".to_owned()), false);
            }
            match rx.recv_timeout((until - now).min(Duration::from_millis(20))) {
                Ok(d) => break (d, true),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break (("deny".to_owned(), "the run was cancelled".to_owned()), false),
            }
        };
        // put away under the lock, where `approve` decides: a card no client answered is closed here (a later answer is
        // `conflict`); one a client answered while the timeout or the cancel was being taken keeps that answer, unless
        // the run was cancelled
        let (d, answered) = {
            let mut g = self.lock();
            g.approvals.remove(&ap.id);
            if !g.answered.contains(&ap.id) {
                Host::mark_answered(&mut g, &ap.id);
                (d, answered)
            } else if !answered && r.ctx.err().is_none() {
                rx.try_recv().map_or((d, answered), |x| (x, true))
            } else {
                (d, answered)
            }
        };
        r.st().waiting -= 1;
        self.emit(
            &r.id,
            "approval_resolved",
            vec![("approval_id", json_str(&ap.id)), ("decision", json_str(&d.0)), ("answered", answered.to_string())],
        );
        (d, answered)
    }

    /// A card recorded as answered (the oldest record dropped past [`ANSWERED_KEPT`]).
    fn mark_answered(g: &mut Inner, id: &str) {
        g.answered.push_back(id.to_owned());
        while g.answered.len() > ANSWERED_KEPT {
            g.answered.pop_front();
        }
    }

    /// A card answered: the decision must be one the card offers; a plan sent back needs a reason. Decided under the
    /// host's lock: the first answer marks the card answered and hands the decision over, so a second one is
    /// `conflict` whether or not the run has taken the first yet (and after the card is put away, while it is
    /// remembered).
    pub fn approve(&self, id: &str, decision: &str, reason: &str) -> Result<Any, ReqErr> {
        let mut g = self.lock();
        if g.answered.iter().any(|a| a == id) {
            return Err(req_err("conflict", "that question was already answered, timed out, or was canceled"));
        }
        let Some(ap) = g.approvals.get(id).cloned() else {
            return Err(req_err("not_found", "that question isn't waiting for an answer"));
        };
        if !ap.choices.contains(&decision) {
            return Err(req_err("bad_request", format!("decision must be one of: {}", ap.choices.join(", "))));
        }
        if ap.kind == "plan" && decision == PLAN_REVISE && gotext::trim_space(reason).is_empty() {
            return Err(req_err("bad_request", "say what should change in the plan"));
        }
        // the channel holds one decision and only the first answer reaches it; the run's end of it lives while the
        // card is listed
        if ap.decide.try_send((decision.to_owned(), reason.to_owned())).is_err() {
            return Err(req_err("conflict", "that question was already answered"));
        }
        Host::mark_answered(&mut g, id);
        Ok(obj(vec![("approval_id", s(&ap.id)), ("decision", s(decision))]))
    }

    // ---- runs ------------------------------------------------------------------------------------------------------------

    /// Stops what the conversation left running in the background (another one is taken up). Not waited for.
    fn leave_conversation(&self) {
        let procs = self.procs.clone();
        std::thread::spawn(move || procs.stop_all());
    }

    /// A prompt started in the conversation: the one named, a new one, or the current one (the newest saved one when
    /// the host has none yet). One run at a time.
    pub fn start(self: &Arc<Self>, req: StartReq) -> Result<Started, ReqErr> {
        let prompt = gotext::trim_space(&cards::expand_pastes(&req.prompt, &req.pasted)).to_owned();
        if prompt.is_empty() {
            return Err(req_err("bad_request", "the message is empty"));
        }
        if req.new && req.session.is_some() {
            return Err(req_err("bad_request", "give either session or new, not both"));
        }
        if let Some(id) = &req.session {
            if !crate::session::valid_id(id) {
                return Err(req_err("not_found", "couldn't find that conversation"));
            }
        }
        let (st, tier) = self.run_settings();
        let r = {
            let mut g = self.lock();
            if g.stopping {
                return Err(req_err("busy", "Sarina is closing. Try again in a moment"));
            }
            if g.run.as_ref().is_some_and(|r| r.running()) {
                return Err(req_err("busy", "Sarina is still working on your last message. Stop that first"));
            }
            let r = Arc::new(Run {
                id: crate::agent::run::new_session_id()[..12].to_owned(),
                ctx: Ctx::background(),
                started: SystemTime::now(),
                scrub: self.scrub.clone(),
                m: Mutex::new(RunState::default()),
                done: Condvar::new(),
            });
            g.run = Some(r.clone());
            r
        };
        // marked from the run's first moment, not at the serve loop's next look
        self.keep_marker();
        let fail = |e: ReqErr| {
            r.finish();
            r.ctx.cancel();
            let mut g = self.lock();
            if g.run.as_ref().is_some_and(|x| Arc::ptr_eq(x, &r)) {
                g.run = None;
                g.idle_since = Instant::now();
            }
            Err(e)
        };
        let (current, begin_new) = {
            let g = self.lock();
            (g.current.clone(), g.begin_new)
        };
        // which conversation: named, new, or the current one
        let target: Option<String> = if req.new {
            None
        } else if let Some(id) = &req.session {
            Some(id.clone())
        } else if !current.is_empty() {
            Some(current.clone())
        } else if begin_new {
            None
        } else {
            readers::newest(&st.session_dir, NEWEST_LOOK)
        };
        let mut stored = None;
        if let Some(id) = &target {
            match crate::session::readfile::load_by_id(&st.session_dir, id) {
                Ok(sess) => stored = Some(sess),
                // the current conversation's file is gone: a new one; a named one that is not there: refused
                Err(_) if req.session.is_none() => {}
                Err(_) => return fail(req_err("not_found", "couldn't find that conversation")),
            }
        }
        let sid = stored.as_ref().map(|s| s.id.clone()).unwrap_or_default();
        let local = crate::cli::chat::local_slash(&prompt);
        // the conversation is taken up: by a run, and by a slash command the host answers itself when it names one (so
        // `state` names what its `run_start` did); a slash command in a new conversation leaves the current one
        if local.is_none() || !sid.is_empty() {
            if !current.is_empty() && current != sid {
                self.leave_conversation();
            }
            let mut g = self.lock();
            g.current = sid.clone();
            g.begin_new = false;
        }
        if let Some(text) = local {
            self.finish_local(&r, &prompt, &text, &sid);
            return Ok(Started { run: r, session_id: sid });
        }
        r.st().sess_id = sid.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let host = self.clone();
        let run = r.clone();
        let spawned = std::thread::Builder::new()
            .name("app-run".into())
            .stack_size(8 << 20)
            .spawn(move || host.run_thread(run, st, tier, stored, prompt, ready_tx));
        if let Err(e) = spawned {
            return fail(req_err("failed", format!("Sarina couldn't start: {e}")));
        }
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Started { run: r, session_id: sid }),
            Ok(Err(e)) => fail(req_err("failed", e)),
            Err(_) => fail(req_err("failed", "Sarina couldn't start")),
        }
    }

    /// The run's thread: the agent built (its error back to `start`), the run announced, the turn run, its end recorded
    /// and announced.
    fn run_thread(
        self: Arc<Self>,
        r: Arc<Run>,
        st: State,
        tier: i64,
        stored: Option<crate::session::Session>,
        prompt: String,
        ready: std::sync::mpsc::Sender<Result<(), String>>,
    ) {
        let (m, rt) = st.model_runtime();
        // the home folder itself, never "": a scope without one would offer the grant in the home folder and leave
        // ~/.sarina and ~/.config/labyrinth out of Sarina's own folders
        let home = if self.cfg.home.is_empty() { crate::testguard::home() } else { self.cfg.home.clone() };
        let own = cards::own_folders(&home, &*self.cfg.getenv, &[&st.session_dir, &rt.session_directory, &rt.scratchpad_root]);
        let scope = cards::Scope::new(&rt.cwd, &home, &own);
        let host = self.clone();
        let run = r.clone();
        let approver: crate::tools::registry::Approver = Arc::new(move |req: &ApprovalRequest| {
            if run.st().task_writes && cards::workspace_write(req, &scope) {
                return (true, String::new());
            }
            let choices = cards::choices(req, &scope);
            let args = Any::Object(req.arguments.clone());
            let effect = cards::effect(&req.tool, Some(req.needs));
            let summary = cards::summarize(&req.tool, &req.arguments);
            let ((d, reason), _) =
                host.ask(&run, "tool", &req.tool, &req.tool_call_id, effect, args, "", summary, cards::risk(req, &scope), choices);
            match d.as_str() {
                "allow_task" if choices.contains(&"allow_task") => {
                    run.st().task_writes = true;
                    (true, String::new())
                }
                "allow_once" => (true, String::new()),
                _ => (false, reason),
            }
        });
        let built = runkit::build(runkit::Spec {
            model: m,
            runtime: rt,
            allowlist: None,
            prompt: st.prompt_options(),
            home: self.cfg.home.clone(),
            getenv: Some(self.cfg.getenv.clone()),
            client: None,
            approver: Some(approver),
            discover: self.cfg.discover,
            use_tiers: true,
            escalation: None,
            subagents: true,
            builtins: None,
            trust: None,
            procs: Some(self.procs.clone()),
        });
        let mut built = match built {
            Ok(b) => b,
            Err(e) => {
                let _ = ready.send(Err((r.scrub)(&e)));
                return;
            }
        };
        let agent = &mut built.agent;
        let effects = agent.watch_registry();
        let (host, run) = (self.clone(), r.clone());
        agent.set_event_hook(Some(Arc::new(move |e: &BTreeMap<String, Any>| host.on_agent_event(&run, &effects, e))));
        let (host, run) = (self.clone(), r.clone());
        agent.set_plan_decider(Some(Arc::new(move |plan: &str| {
            let summary = "Sarina made a plan and is waiting for your decision.".to_owned();
            let none = "none: nothing changes until you approve the plan".to_owned();
            let ((d, reason), answered) = host.ask(&run, "plan", "", "", "read", Any::Null, plan, summary, none, cards::PLAN_CHOICES);
            if !answered {
                return PlanDecision::default();
            }
            PlanDecision { action: d, feedback: reason }
        })));
        let sid = r.session();
        self.emit(
            &r.id,
            "run_start",
            vec![
                ("prompt", json_str(&(r.scrub)(&prompt))),
                ("resumed", stored.is_some().to_string()),
                ("session_id", json_str(&sid)),
                ("access_tier", tier.to_string()),
            ],
        );
        for n in &built.notices {
            self.emit(&r.id, "notice", vec![("text", json_str(&(r.scrub)(n)))]);
        }
        let _ = ready.send(Ok(()));
        let agent = &mut built.agent;
        let (res, err) = match stored {
            Some(s) => agent.resume(&r.ctx, &prompt, s),
            None => agent.run(&r.ctx, &prompt),
        };
        let mut summary = Any::Null;
        let mut failure = None;
        match (res, err) {
            (Some(res), None) => summary = self.record_result(&r, &res),
            (_, Some(e)) => failure = Some(e),
            (None, None) => failure = Some("Sarina stopped without an answer".into()),
        }
        drop(built);
        if let Some(e) = &failure {
            self.emit(&r.id, "error", vec![("error", json_str(&(r.scrub)(e))), ("error_type", json_str(runkit::error_type(e)))]);
        }
        let cancelled = r.ctx.err().is_some();
        if let Some(w) = self.watch.get() {
            w.ensure();
        }
        r.finish();
        r.ctx.cancel();
        self.lock().idle_since = Instant::now();
        self.emit(
            &r.id,
            "done",
            vec![
                ("result", json_any(&summary)),
                ("session_id", json_str(&r.session())),
                ("ok", failure.is_none().to_string()),
                ("cancelled", cancelled.to_string()),
            ],
        );
    }

    /// The run's result: the session it is in becomes the current conversation; its usage announced. What `done`
    /// carries (without the transcript: `session` reads it).
    fn record_result(&self, r: &Run, res: &RunResult) -> Any {
        r.st().sess_id = res.session_id.clone();
        {
            let mut g = self.lock();
            if g.run.as_ref().is_some_and(|x| std::ptr::eq(&**x, r)) {
                g.current = res.session_id.clone();
            }
        }
        self.emit(
            &r.id,
            "usage",
            vec![
                ("usage", res.usage.to_json()),
                ("total_cost_usd", json_any(&Any::Number(res.total_cost_usd))),
                ("turns", res.turns.to_string()),
                ("tool_calls", res.tool_calls.to_string()),
            ],
        );
        let stop = if res.stop_reason.is_empty() { Any::Null } else { s(&res.stop_reason) };
        obj(vec![
            ("final_output", s(&(r.scrub)(&res.final_output))),
            ("session_id", s(&res.session_id)),
            ("stop_reason", stop),
            ("turns", Any::Int(res.turns)),
            ("tool_calls", Any::Int(res.tool_calls)),
            ("total_cost_usd", Any::Number(res.total_cost_usd)),
        ])
    }

    /// A slash command the host answers itself (/help): no model, no session written.
    fn finish_local(&self, r: &Run, prompt: &str, text: &str, sid: &str) {
        r.st().sess_id = sid.to_owned();
        self.emit(
            &r.id,
            "run_start",
            vec![
                ("prompt", json_str(prompt)),
                ("resumed", (!sid.is_empty()).to_string()),
                ("session_id", json_str(sid)),
                ("access_tier", self.tier().to_string()),
            ],
        );
        self.emit(&r.id, "assistant_message", vec![("turn", "0".into()), ("content", json_str(text)), ("tool_calls", "0".into())]);
        r.finish();
        r.ctx.cancel();
        self.lock().idle_since = Instant::now();
        let result = obj(vec![
            ("final_output", s(text)),
            ("session_id", s(sid)),
            ("stop_reason", s("slash_command")),
            ("turns", Any::Int(0)),
            ("tool_calls", Any::Int(0)),
            ("total_cost_usd", Any::Int(0)),
        ]);
        self.emit(
            &r.id,
            "done",
            vec![("result", json_any(&result)), ("session_id", json_str(sid)), ("ok", "true".into()), ("cancelled", "false".into())],
        );
    }

    /// The run stopped (its card, if any, is a deny).
    pub fn cancel(&self) -> Any {
        let r = self.lock().run.clone();
        match r {
            Some(r) if r.running() => {
                r.ctx.cancel();
                obj(vec![("cancelled", Any::Bool(true)), ("run_id", s(&r.id))])
            }
            _ => obj(vec![("cancelled", Any::Bool(false))]),
        }
    }

    // ---- what a window reads -------------------------------------------------------------------------------------------

    /// What is running, the conversation, the pending cards, the model and the tier in force.
    pub fn state(&self) -> Any {
        let tier = self.tier();
        let (r, current, pending, first, last) = {
            let g = self.lock();
            let (first, last) = Host::ring_bounds(&g);
            (g.run.clone(), g.current.clone(), g.approvals.values().cloned().collect::<Vec<_>>(), first, last)
        };
        let mut pending = pending;
        pending.sort_by(|a, b| (&a.created, &a.id).cmp(&(&b.created, &b.id)));
        let run = match r {
            Some(r) => obj(vec![
                ("run_id", s(&r.id)),
                ("state", s(r.state())),
                ("started_at", s(&crate::gui::rfc3339(r.started))),
                ("session_id", s(&r.session())),
            ]),
            None => Any::Null,
        };
        let st = &self.st;
        obj(vec![
            ("run", run),
            ("session_id", s(&current)),
            ("pending_approvals", Any::Array(pending.iter().map(|a| self.approval_view(a)).collect())),
            ("model", s(&st.model)),
            ("base_url", s(&(self.scrub)(&st.base_url))),
            ("access_tier", Any::Int(tier)),
            ("permissions", {
                let access = crate::config::tier_access(tier);
                obj(vec![("write", Any::Bool(access.write)), ("shell", Any::Bool(access.shell))])
            }),
            ("workspace", s(&st.cwd)),
            ("session_directory", s(&st.session_dir)),
            ("approval_timeout_seconds", Any::Int(self.cfg.approval_timeout.as_secs() as i64)),
            ("first_seq", Any::Int(first)),
            ("last_seq", Any::Int(last)),
        ])
    }

    /// The saved conversations, newest first (at most 500), with where each last turn came from.
    pub fn sessions(&self, query: &str) -> Any {
        let current = self.lock().current.clone();
        let rows = readers::sessions(&self.st.session_dir, query, 500)
            .into_iter()
            .map(|r| {
                obj(vec![
                    ("session_id", s(&r.session.id)),
                    ("turns", Any::Int(r.session.turns)),
                    ("tool_calls", Any::Int(r.session.tool_calls)),
                    ("preview", s(&(self.scrub)(&readers::preview(&r.session.messages)))),
                    ("modified_at", Any::Int(r.mtime)),
                    ("model", s(&r.session.model.model)),
                    ("origin", s(origin(&r.session))),
                    ("current", Any::Bool(!current.is_empty() && r.session.id == current)),
                ])
            })
            .collect();
        obj(vec![("sessions", Any::Array(rows))])
    }

    /// One saved conversation, as JSON already written.
    pub fn session(&self, id: &str) -> Result<String, ReqErr> {
        if !crate::session::valid_id(id) {
            return Err(req_err("not_found", "couldn't find that conversation"));
        }
        let Ok(sess) = crate::session::readfile::load_by_id(&self.st.session_dir, id) else {
            return Err(req_err("not_found", "couldn't find that conversation"));
        };
        let mut m = readers::session_view(&sess, &*self.scrub);
        m.insert("origin", json_str(origin(&sess)));
        Ok(raw_obj(&m))
    }

    /// A saved conversation deleted (SAR-169): `<id>.json` in the session folder and its notes `<id>.notes.md`, as the
    /// console deleted them. The id is checked as one a session is resumed under, before any file is looked at. Refused
    /// while a run is in progress whose conversation is that one or not known yet (a new conversation gets its id only
    /// when it is saved, and a starting run has not chosen yet), while a card of that conversation waits, and while another
    /// program's marker says it is in that conversation or does not say in which ([`crate::convmark::elsewhere`]). Decided and
    /// done under the host's lock, so no `start` takes the conversation up in between. Deleting the current conversation
    /// leaves it: what it left running in the background is stopped, and the next `start` that names no conversation
    /// begins a new one.
    pub fn session_delete(&self, id: &str) -> Result<Any, ReqErr> {
        if crate::session::check_stored_id(id).is_err() {
            return Err(req_err("not_found", "couldn't find that conversation"));
        }
        let mut g = self.lock();
        let in_use = |r: &Arc<Run>| {
            let sid = r.session();
            r.running() && (sid.is_empty() || sid == id)
        };
        if g.run.as_ref().is_some_and(in_use) {
            return Err(req_err("busy", "Sarina is still working in that conversation, or in one that's just starting. Stop that first"));
        }
        if g.approvals.values().any(|a| a.session_id == id) {
            return Err(req_err("busy", "a question in that conversation is waiting for your answer"));
        }
        free_elsewhere(&self.cfg.runtime_dir, id, Some(crate::convmark::HOST))?;
        let notes = remove_session_files(&self.st.session_dir, id)?;
        let was_current = g.current == id;
        if was_current {
            g.current.clear();
            g.begin_new = true;
        }
        drop(g);
        if was_current {
            self.leave_conversation();
        }
        Ok(obj(vec![("deleted", s(id)), ("notes_deleted", Any::Bool(notes)), ("was_current", Any::Bool(was_current))]))
    }

    pub fn memory(&self) -> Any {
        readers::memory(&self.st.cwd, &self.cfg.home, &*self.scrub)
    }

    pub fn memory_review(&self, id: &str, decision: &str) -> Result<Any, ReqErr> {
        readers::review_memory(&self.st.cwd, &self.cfg.home, id, decision, &*self.scrub).map_err(|e| match e {
            readers::ReviewErr::BadDecision => req_err("bad_request", "decision must be approve or reject"),
            readers::ReviewErr::Refused(m) => req_err("conflict", m),
        })
    }

    /// Whether this host has a vault: `notes` and `note` are among its ops only then.
    pub(crate) fn has_vault(&self) -> bool {
        !(self.cfg.getenv)(crate::vault::tools::ENV_VAR).is_empty()
    }

    fn vault(&self) -> Result<crate::vault::Vault, ReqErr> {
        crate::vault::Vault::open(&(self.cfg.getenv)(crate::vault::tools::ENV_VAR)).map_err(|e| req_err("failed", (self.scrub)(&e)))
    }

    /// The index brought up to date with the disk, made when there is none, and handed to `f`; its folders are watched.
    fn with_notes<T>(&self, f: impl FnOnce(&mut super::notes::Index, &crate::vault::Vault) -> T) -> Result<T, ReqErr> {
        let vault = self.vault()?;
        let mut g = self.notes.lock().unwrap_or_else(|p| p.into_inner());
        let first = g.is_none();
        let index = g.get_or_insert_with(super::notes::Index::new);
        let (mut files, dirs) = vault.files();
        // what came into a folder before it was watched is seen by looking once more after
        if self.watch.get().is_some_and(|w| w.vault_dirs(&dirs)) {
            files = vault.files().0;
        }
        index.look(&files, &*self.scrub);
        if first {
            // nobody has an older one to bring up to date
            index.untold();
        }
        Ok(f(index, &vault))
    }

    /// The vault changed on the disk: clients are told when a note did, also when one of them asked meanwhile and has it.
    pub(crate) fn look_at_notes(&self) {
        // the vault gone altogether is said when a client asks
        if let Ok(Some((id, last))) = self.with_notes(|i, _| i.untold()) {
            self.emit("", "notes_changed", vec![("index", json_str(&id)), ("last", last.to_string())]);
        }
    }

    /// The notes after `after` of the index `index`, one part of them.
    pub fn notes(&self, index: Option<&str>, after: u64) -> Result<String, ReqErr> {
        self.with_notes(|i, _| i.part(index, after))
    }

    /// One note with its text.
    pub fn note(&self, path: &str) -> Result<String, ReqErr> {
        self.with_notes(|i, v| i.note(v, path, &*self.scrub))?.ok_or_else(|| req_err("not_found", "couldn't find that note"))
    }

    /// A note as a person changed it: saved when its file still has the version they began with, and answered as `note` does.
    pub fn note_save(&self, path: &str, was: &str, text: &str) -> Result<String, ReqErr> {
        use crate::vault::edit::NotSaved;
        // only what `notes` lists; the index is free again before the folder's lock and git are waited for
        if !self.with_notes(|i, _| i.has(path))? {
            return Err(req_err("not_found", "couldn't find that note"));
        }
        let key = |t: &str| ((self.scrub)(t) != t).then(|| "it contains what looks like a key or a password".to_owned());
        self.vault()?.save_edit(&key, path, was, text).map_err(|e| match e {
            NotSaved::Changed => req_err("conflict", "the note was changed in the meantime"),
            NotSaved::Refused(why) => req_err("refused", why),
            NotSaved::Failed(why) => req_err("failed", (self.scrub)(&why)),
        })?;
        self.note(path)
    }

    pub fn tiers(&self) -> Any {
        let (st, _) = self.run_settings();
        readers::tiers(&self.cfg.home, &self.cfg.getenv, None, &st, &*self.scrub)
    }

    /// The conversation marker (SAR-171, docs/CONTRACTS.md "The app host") kept while a run is in progress or waits on
    /// a card, or while a client is connected and the host has a current conversation: made when missing, its time
    /// made now every `marker_refresh`; it holds that conversation's id ("" while the run has not named its own), for the
    /// console's deletion; otherwise, and once the host is ending, removed. Called by the serve loop on
    /// every look (at most 250 ms apart), when a run starts, and when the host ends.
    pub(crate) fn keep_marker(&self) {
        let rt = &self.cfg.runtime_dir;
        if rt.is_empty() {
            return;
        }
        let (want, held) = {
            let g = self.lock();
            let run = g.run.as_ref().filter(|r| r.running());
            let want = !g.stopping && (run.is_some() || !g.approvals.is_empty() || (!g.clients.is_empty() && !g.current.is_empty()));
            (want, run.map_or_else(|| g.current.clone(), |r| r.session()))
        };
        let mut m = self.marker.lock().unwrap_or_else(|p| p.into_inner());
        if want {
            if m.held != held || m.kept.is_none_or(|t| t.elapsed() >= self.cfg.limits.marker_refresh) {
                crate::convmark::keep(rt, crate::convmark::HOST);
                crate::convmark::note(rt, crate::convmark::HOST, &held);
                *m = Marker { maybe_there: true, kept: Some(Instant::now()), held };
            }
        } else if m.maybe_there {
            crate::convmark::remove(rt, crate::convmark::HOST);
            *m = Marker { maybe_there: false, kept: None, held: String::new() };
        }
    }

    /// Whether nothing is going on: no client, no run, no card, no background process.
    pub(crate) fn idle(&self, g: &Inner) -> bool {
        g.clients.is_empty() && !g.run.as_ref().is_some_and(|r| r.running()) && g.approvals.is_empty() && self.procs.running() == 0
    }

    /// The host ends: no new run, the run in flight cancelled and waited for a moment, every client let go, and
    /// everything the runs started stopped (the manager closed for good).
    pub fn shut_down(&self) {
        let r = {
            let mut g = self.lock();
            g.stopping = true;
            for slot in g.clients.values_mut() {
                slot.closed = true;
                if let Some(st) = &slot.stream {
                    let _ = st.shutdown(std::net::Shutdown::Both);
                }
            }
            g.run.clone()
        };
        self.wake.notify_all();
        if let Some(r) = r {
            r.ctx.cancel();
            r.wait(Duration::from_secs(5));
        }
        self.procs.close();
        // `stopping` is set: the marker goes
        self.keep_marker();
    }
}

/// What `start` answers: the run and the session it continues ("" for a new conversation).
pub fn started_view(st: &Started) -> Any {
    obj(vec![("run_id", s(&st.run.id)), ("session_id", s(&st.session_id)), ("resumed", Any::Bool(!st.session_id.is_empty()))])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card answered once is answered: a second answer is `conflict` also after the run has taken the first and
    /// before the card is put away (the moment the channel is empty again).
    #[test]
    fn a_card_is_answered_once() {
        let host = Host::new(Config {
            initial: State::default(),
            home: String::new(),
            getenv: Arc::new(|_: &str| String::new()),
            discover: false,
            approval_timeout: Duration::ZERO,
            tier: Some(0),
            limits: Limits::default(),
            runtime_dir: String::new(),
        });
        let (tx, rx) = sync_channel::<(String, String)>(1);
        let ap = Arc::new(Approval {
            id: "a1-test".into(),
            kind: "tool".into(),
            run_id: "r".into(),
            session_id: String::new(),
            tool: "write_file".into(),
            tool_call_id: "call_0".into(),
            effect: "write".into(),
            arguments: Any::Null,
            plan: String::new(),
            summary: String::new(),
            risk: String::new(),
            choices: cards::PLAN_CHOICES,
            created: String::new(),
            decide: tx,
        });
        host.lock().approvals.insert(ap.id.clone(), ap);
        assert!(host.approve("a1-test", "approve", "").is_ok());
        // the run takes the answer; the card is still listed until the run puts it away
        assert_eq!(rx.try_recv().unwrap().0, "approve");
        assert_eq!(host.approve("a1-test", "reject", "").unwrap_err().code, "conflict");
        assert!(rx.try_recv().is_err(), "a second answer reached the run");
        assert_eq!(host.approve("no-such-card", "approve", "").unwrap_err().code, "not_found");
    }
}
