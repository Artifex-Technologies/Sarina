//! Go: `memory/review.go`: the review pass over a finished session (the model proposes what is worth remembering) and the
//! queue of proposals waiting for the operator, `<workspace>/.port_sessions/memory/pending_review.json` (resolved inside
//! the workspace on every use, read only as a bounded regular file). Nothing is written to memory without an approval,
//! and an approval goes through the same gate as an interactive write.
//!
//! Not as Go, which read a queue file it could not use as an empty queue and wrote the next proposals over it, and
//! never removed an entry (so the file grew past the size it is read at, and was then replaced in silence):
//! - A file that cannot be used (not JSON, not a queue, not a regular file, over 1 MiB) is an error for every reader
//!   and for approve and reject. The next review moves it aside (`pending_review.json.unreadable-N`), starts a new
//!   queue and says so; a file the system would not show (no permission, an error of the disk) may be a good queue,
//!   so it stays where it is and the review's proposals are not stored.
//! - The file never grows past what is read: when it would, the oldest entries go, the decided and blocked ones first,
//!   and a proposal's texts are bounded when it is made.
//! - Reading, changing and writing the queue happens under the folder's lock (crate::dirlock), so a review that ends
//!   in one process while another approves loses neither change.

use super::{read_state, workspace_file, Mutation, Runtime, StateErr, MAX_ENTRY_CHARS, MAX_MEMORY_FILE_BYTES};
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::gojson::{self, Obj};
use crate::gostruct::{self, Ty, Val};
use crate::gotext;
use crate::llm::openai::Request;
use crate::llm::types::Message;
use crate::llm::Completer;
use crate::session::{self, Message as SessionMessage};
use crate::{goos, gopath};
use regex::Regex;
use std::sync::LazyLock;

pub const MAX_PROPOSALS_PER_REVIEW: usize = 5;
pub const MAX_TRANSCRIPT_CHARS: usize = 8000;
/// What is kept of a proposal's rationale (it is shown, never applied).
pub const MAX_RATIONALE_CHARS: usize = 500;

pub const STATUS_PENDING: &str = "pending";
pub const STATUS_APPROVED: &str = "approved";
pub const STATUS_REJECTED: &str = "rejected";
pub const STATUS_BLOCKED: &str = "blocked";

/// The fixed prompt of the review pass.
pub const REVIEW_SYSTEM_PROMPT: &str = "You are reviewing a finished coding-agent session to decide what, if anything, is worth remembering for future sessions.

Propose at most 5 durable memory entries. A durable entry is a fact that will still be true and useful in a different session: an environment quirk, a project convention, a workaround for a specific bug, or a stated user preference. Do NOT propose entries for: task-specific details that won't recur, anything already obvious from reading the code, or instructions to change your own behavior.

Respond with ONLY a JSON array (no prose, no markdown fences). Each item:
{\"scope\": \"agent\"|\"user\", \"action\": \"add\"|\"replace\"|\"remove\", \"old_text\": string or null, \"content\": string or null, \"rationale\": string}

- scope \"agent\": project-specific facts. scope \"user\": facts about the operator that hold across projects.
- action \"add\": content is the new entry. action \"replace\": old_text is a substring uniquely identifying an existing entry to update, content is its replacement. action \"remove\": old_text identifies an entry to delete, content should be null.
- If nothing is worth remembering, respond with an empty array: []
";

/// Vets a proposal's content: (blocked, reason).
pub type ScanFn<'a> = &'a dyn Fn(&str) -> (bool, String);
type ApplyFn<'a> = &'a dyn Fn(&Proposal) -> Result<Mutation, String>;

/// One queued suggestion; the field order and keys are pending_review.json's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proposal {
    pub entry_id: String,
    pub session_id: String,
    pub scope: String,
    pub action: String,
    pub old_text: Option<String>,
    pub content: Option<String>,
    pub rationale: String,
    pub status: String,
    pub blocked_reason: Option<String>,
    pub created_at: String,
}

fn opt_json(v: &Option<String>, html: bool) -> String {
    match v {
        Some(s) => Obj::new(html).str("v", s).end().map(|o| o[5..o.len() - 1].to_string()).unwrap_or_default(),
        None => "null".into(),
    }
}

impl Proposal {
    /// Go's `json.Marshal` (html true) or the Encoder without HTML escaping (false) of the struct, compact.
    pub fn to_json(&self, html: bool) -> String {
        Obj::new(html)
            .str("entry_id", &self.entry_id)
            .str("session_id", &self.session_id)
            .str("scope", &self.scope)
            .str("action", &self.action)
            .raw("old_text", &opt_json(&self.old_text, html))
            .raw("content", &opt_json(&self.content, html))
            .str("rationale", &self.rationale)
            .str("status", &self.status)
            .raw("blocked_reason", &opt_json(&self.blocked_reason, html))
            .str("created_at", &self.created_at)
            .end()
            .unwrap_or_default()
    }
}

fn s(p: &Option<String>) -> &str {
    p.as_deref().unwrap_or("")
}

/// Go's `BuildTranscript`: the user, assistant and tool text of a session, the last `max_chars` characters kept;
/// system messages and the context reminder left out.
pub fn build_transcript(msgs: &[SessionMessage], max_chars: usize) -> String {
    let parts: Vec<String> = msgs
        .iter()
        .filter_map(|m| {
            let c = gotext::trim_space(&m.content);
            (!(m.role.is_empty() || m.role == "system" || c.is_empty() || m.is_reminder())).then(|| format!("{}: {c}", m.role))
        })
        .collect();
    let t = parts.join("\n\n");
    let n = t.chars().count();
    if n > max_chars {
        return format!("...(truncated)...\n{}", t.chars().skip(n - max_chars).collect::<String>());
    }
    t
}

/// Go's fenced-array pattern, written out: its `\s` is ASCII and its `[\s\S]` is any character.
static FENCED_ARRAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"```(?:json)?[\t\n\f\r ]*(\[(?s:.)*?\])[\t\n\f\r ]*```").expect("a fixed pattern"));

/// Go's `extractJSONArray`: the array in a model's answer (fenced, the whole text, or from the first `[` to the last `]`).
pub fn extract_json_array(text: &str) -> Option<Vec<Any>> {
    let text = gotext::trim_space(text);
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(c) = FENCED_ARRAY.captures(text) {
        candidates.push(c.get(1).map_or("", |m| m.as_str()));
    }
    candidates.push(text);
    if let (Some(s), Some(e)) = (text.find('['), text.rfind(']')) {
        if e > s {
            candidates.push(&text[s..=e]);
        }
    }
    for c in candidates {
        // json.Unmarshal into []any: an array (null leaves it nil, which does not count)
        let (v, err) = gojson::unmarshal_any(c.as_bytes());
        if err.is_none() {
            if let Ok(items) = v.into_array() {
                return Some(items);
            }
        }
    }
    None
}

fn opt_text(v: Option<&Any>) -> Option<String> {
    match v {
        Some(Any::String(s)) => {
            let t = gotext::trim_space(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

fn now() -> String {
    // Go's "2006-01-02T15:04:05.000000-07:00" in UTC
    let t = crate::gotime::Time::now();
    let f = t.format_rfc3339_utc();
    format!("{}.{:06}+00:00", &f[..f.len() - 1], t.nanos() / 1000)
}

fn rand_hex(n: usize) -> String {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n.div_ceil(2)];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    h[..n].to_string()
}

/// The first `n` characters of `t`, and how many it had when that was more.
fn bounded(t: String, n: usize) -> (String, Option<usize>) {
    match t.char_indices().nth(n) {
        Some((at, _)) => (t[..at].to_string(), Some(t.chars().count())),
        None => (t, None),
    }
}

/// Go's `buildProposal`: one item of the model's answer as a proposal (its content scanned now: a known-unsafe one is
/// queued as blocked), or None when it does not hold one. Not in Go: the rationale is cut to
/// [`MAX_RATIONALE_CHARS`], and a content or old text longer than a memory entry may be (which an approval could never
/// apply) is queued as blocked, cut to that length, so one answer cannot fill the queue file.
pub fn build_proposal(session_id: &str, item: &Any, scanner: &dyn Fn(&str) -> (bool, String)) -> Option<Proposal> {
    let Any::Object(m) = item else { return None };
    let get = |k: &str| match m.get(k) {
        Some(Any::String(s)) => s.as_str(),
        _ => "",
    };
    let (scope, action) = (get("scope"), get("action"));
    if !matches!(scope, "agent" | "user") || !matches!(action, "add" | "replace" | "remove") {
        return None;
    }
    let (old, content) = (opt_text(m.get("old_text")), opt_text(m.get("content")));
    let rationale = match m.get("rationale") {
        None | Some(Any::Null) => String::new(),
        Some(v) => gotext::trim_space(&session::sprint(v)).to_string(),
    };
    if matches!(action, "add" | "replace") && content.is_none() {
        return None;
    }
    if matches!(action, "replace" | "remove") && old.is_none() {
        return None;
    }
    let mut too_long = None;
    let mut fit = |what: &str, t: Option<String>| {
        t.map(|t| {
            let (t, was) = bounded(t, MAX_ENTRY_CHARS);
            if let Some(n) = was {
                too_long.get_or_insert(format!("{what} is {n} chars, over the {MAX_ENTRY_CHARS}-char limit per entry (kept cut)"));
            }
            t
        })
    };
    let (old, content) = (fit("old_text", old), fit("content", content));
    let mut p = Proposal {
        entry_id: format!("mem_{}", rand_hex(12)),
        session_id: session_id.into(),
        scope: scope.into(),
        action: action.into(),
        old_text: old,
        content,
        rationale: bounded(rationale, MAX_RATIONALE_CHARS).0,
        status: STATUS_PENDING.into(),
        blocked_reason: None,
        created_at: now(),
    };
    if let Some(reason) = too_long {
        p.status = STATUS_BLOCKED.into();
        p.blocked_reason = Some(reason);
    } else if let Some(c) = &p.content {
        let (blocked, reason) = scanner(c);
        if blocked {
            p.status = STATUS_BLOCKED.into();
            p.blocked_reason = Some(reason);
        }
    }
    Some(p)
}

/// Go's `Propose`: the model's proposals about a finished session (none for an empty transcript or an answer that holds
/// no array); `scanner` None is the memory gate.
pub fn propose(
    ctx: &Ctx,
    session_id: &str,
    msgs: &[SessionMessage],
    client: &dyn Completer,
    scanner: Option<ScanFn>,
) -> Result<Vec<Proposal>, String> {
    let transcript = build_transcript(msgs, MAX_TRANSCRIPT_CHARS);
    if gotext::trim_space(&transcript).is_empty() {
        return Ok(Vec::new());
    }
    let gate = |t: &str| {
        let getenv = |k: &str| std::env::var(k).unwrap_or_default();
        let v = crate::guard::Gate::memory().scan(t.as_bytes(), &getenv);
        (v.blocked, v.reason)
    };
    let scanner: &dyn Fn(&str) -> (bool, String) = scanner.unwrap_or(&gate);
    let msg = |role: &str, content: &str| Message { role: role.into(), content: content.into(), ..Message::default() };
    let req = Request { messages: vec![msg("system", REVIEW_SYSTEM_PROMPT), msg("user", &transcript)], ..Request::default() };
    let turn = client.complete(ctx, &req, None).map_err(|e| e.text().to_string())?;
    Ok(extract_json_array(&turn.content)
        .unwrap_or_default()
        .iter()
        .take(MAX_PROPOSALS_PER_REVIEW)
        .filter_map(|it| build_proposal(session_id, it, scanner))
        .collect())
}

/// The pending-review file (Go's `Queue`).
#[derive(Clone, Debug, Default)]
pub struct Queue {
    pub path: String,
    /// the workspace: the file is resolved inside it on every use ("" = taken as it is)
    pub root: String,
}

static FILE_TY: Ty = Ty::Struct(
    r#"struct { Entries []map[string]interface {} "json:\"entries\"" }"#,
    "",
    &[gostruct::Field("entries", &Ty::Slice(&Ty::Map(&Ty::Any)))],
);

fn text(v: Option<&Val>) -> String {
    match v {
        None | Some(Val::Any(Any::Null)) => String::new(),
        Some(Val::Any(Any::String(s))) => s.clone(),
        Some(Val::Any(a)) => session::sprint(a),
        Some(_) => String::new(),
    }
}

fn ptr(v: Option<&Val>) -> Option<String> {
    match v {
        None | Some(Val::Any(Any::Null)) => None,
        v => Some(text(v)),
    }
}

impl Queue {
    /// Go's `QueueFromWorkspace`: next to the agent-scope memory file.
    pub fn from_workspace(cwd: &str) -> Queue {
        let abs = gopath::abs(cwd.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or_else(|_| cwd.to_string());
        let path = gotext::lossy(&gopath::join(&[abs.as_bytes(), b".port_sessions", b"memory", b"pending_review.json"]));
        Queue { path, root: abs }
    }

    fn file(&self) -> Result<String, String> {
        if self.root.is_empty() {
            return Ok(self.path.clone());
        }
        workspace_file(&self.root, &self.path)
    }

    /// Go's `Load`: every entry. No file, or an empty one, is an empty queue; a file that cannot be used is an error
    /// that names it (Go read it as an empty queue).
    pub fn load(&self) -> Result<Vec<Proposal>, String> {
        read(&self.file()?).map_err(StateErr::text)
    }

    /// The entries written to `path` through a new file renamed over it, never more than the file may hold to be read
    /// again: when they would be, the oldest go first, those decided or blocked before those still waiting. How many
    /// waiting ones went.
    fn save(&self, path: &str, entries: &mut Vec<Proposal>) -> Result<usize, String> {
        use std::io::Write;
        let encode = |entries: &[Proposal]| {
            let list: Vec<String> = entries.iter().map(|p| p.to_json(false)).collect();
            session::encode_json(&format!("{{\"entries\":[{}]}}", list.join(",")))
        };
        let mut data = encode(entries);
        let mut dropped = 0;
        if data.len() as u64 > MAX_MEMORY_FILE_BYTES {
            let waiting = |i: &usize| entries[*i].status == STATUS_PENDING;
            let mut order: Vec<usize> = (0..entries.len()).filter(|i| !waiting(i)).collect();
            order.extend((0..entries.len()).filter(waiting));
            let mut gone = vec![false; entries.len()];
            let mut next = order.into_iter();
            while data.len() as u64 > MAX_MEMORY_FILE_BYTES {
                // an entry takes at least its compact length in the file, so this many gone is enough in one pass
                let mut over = data.len() as u64 - MAX_MEMORY_FILE_BYTES;
                while over > 0 {
                    let Some(i) = next.next() else {
                        return Err("cannot write review queue: one proposal is larger than the file may be".into());
                    };
                    gone[i] = true;
                    dropped += usize::from(entries[i].status == STATUS_PENDING);
                    over = over.saturating_sub(entries[i].to_json(false).len() as u64);
                }
                let kept: Vec<Proposal> = entries.iter().zip(&gone).filter(|(_, g)| !**g).map(|(e, _)| e.clone()).collect();
                data = encode(&kept);
            }
            let mut g = gone.iter();
            entries.retain(|_| !g.next().copied().unwrap_or(false));
        }
        crate::testguard::allow(path.as_bytes())?;
        let dir = gopath::dir(path.as_bytes());
        goos::mkdir_all(&dir)?;
        let (mut f, name) = goos::create_temp(&dir, ".review-*.tmp")?;
        let werr = f.write_all(data.as_bytes());
        drop(f);
        let os_name = gopath::os_path(&name);
        if werr.is_err() {
            let _ = std::fs::remove_file(os_name);
            return Err("cannot write review queue".into());
        }
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(os_name, std::fs::Permissions::from_mode(0o600));
        if let Err(e) = std::fs::rename(os_name, path) {
            let _ = std::fs::remove_file(os_name);
            return Err(format!("rename {} {path}: {}", gotext::lossy(&name), crate::goerr::text(&e)));
        }
        Ok(dropped)
    }

    /// Go's `Add`: appends proposals. What else happened, for the one who reads the review's result: a stored queue
    /// that could not be used was moved aside (never written over), waiting proposals were dropped to keep the file
    /// within its bound.
    pub fn add(&self, ps: &[Proposal]) -> Result<Vec<String>, String> {
        let mut notes = Vec::new();
        if ps.is_empty() {
            return Ok(notes);
        }
        let path = self.file()?;
        crate::testguard::allow(path.as_bytes())?;
        let dir = gopath::dir(path.as_bytes());
        goos::mkdir_all(&dir)?;
        let _held = crate::dirlock::exclusive(&dir).ok();
        let mut all = match read(&path) {
            Ok(all) => all,
            // the system would not show the file: it may be a good queue, so it stays where it is
            Err(StateErr::System(why)) => return Err(format!("cannot use the review queue, so nothing was changed: {why}")),
            Err(StateErr::File(why)) => {
                let aside = set_aside(&path)?;
                notes.push(format!("the stored review queue could not be used ({why}): it is kept as {aside} and a new queue was started"));
                Vec::new()
            }
        };
        all.extend_from_slice(ps);
        let dropped = self.save(&path, &mut all)?;
        if dropped > 0 {
            notes.push(format!("the review queue was full: the {dropped} oldest proposals still waiting were dropped"));
        }
        Ok(notes)
    }

    /// Go's `Pending`: the proposals awaiting a decision.
    pub fn pending(&self) -> Result<Vec<Proposal>, String> {
        Ok(self.load()?.into_iter().filter(|e| e.status == STATUS_PENDING).collect())
    }

    /// Go's `Get`: a proposal by id.
    pub fn get(&self, id: &str) -> Result<Option<Proposal>, String> {
        Ok(self.load()?.into_iter().find(|e| e.entry_id == id))
    }

    /// The queue read, one entry decided and the queue written, under the folder's lock from the read to the write.
    /// The memory files have a lock of their own, taken inside `apply`, always after this one.
    fn set_status(&self, id: &str, status: &str, apply: Option<ApplyFn>) -> Result<Option<Mutation>, String> {
        let path = self.file()?;
        let _held = crate::dirlock::exclusive(&gopath::dir(path.as_bytes())).ok();
        let mut entries = read(&path).map_err(|e| format!("cannot use the review queue, so nothing was changed: {}", e.text()))?;
        let Some(i) = entries.iter().position(|e| e.entry_id == id) else {
            return Err(format!("no pending review entry with id {id}"));
        };
        if entries[i].status != STATUS_PENDING {
            return Err(format!("entry {id} is not pending (status={})", entries[i].status));
        }
        let m = match apply {
            Some(f) => Some(f(&entries[i])?),
            None => None,
        };
        entries[i].status = status.into();
        self.save(&path, &mut entries)?;
        Ok(m)
    }

    /// Go's `Approve`: applies a pending proposal through the same entry points an interactive tool call uses (so it is
    /// scanned again).
    pub fn approve(&self, id: &str, rt: &Runtime) -> Result<Mutation, String> {
        let apply = |e: &Proposal| match e.action.as_str() {
            "add" => rt.add(&e.scope, s(&e.content)),
            "replace" => rt.replace(&e.scope, s(&e.old_text), s(&e.content)),
            _ => rt.remove(&e.scope, s(&e.old_text)),
        };
        self.set_status(id, STATUS_APPROVED, Some(&apply)).map(|m| m.expect("applied"))
    }

    /// Go's `Reject`.
    pub fn reject(&self, id: &str) -> Result<(), String> {
        self.set_status(id, STATUS_REJECTED, None).map(|_| ())
    }

    /// Go's `RenderSummary` (`memory-review-list`); an error when the queue file cannot be used.
    pub fn render_summary(&self) -> Result<String, String> {
        let aside = "(the next review keeps that file aside under another name and starts a new queue)";
        let entries = match self.file().map(|p| read(&p)) {
            Ok(Ok(entries)) => entries,
            Ok(Err(StateErr::System(e))) => return Err(format!("cannot use the review queue: {e}")),
            Ok(Err(StateErr::File(e))) | Err(e) => return Err(format!("cannot use the review queue: {e} {aside}")),
        };
        if entries.is_empty() {
            return Ok("# Memory Review Queue\n\nNo review proposals are currently stored.".into());
        }
        let mut lines = vec!["# Memory Review Queue".to_string(), String::new()];
        for e in &entries {
            lines.push(format!("- {}; status={}; scope={}; action={}", e.entry_id, e.status, e.scope, e.action));
            if !e.rationale.is_empty() {
                lines.push(format!("  rationale: {}", e.rationale));
            }
            if !s(&e.content).is_empty() {
                lines.push(format!("  content: {}", s(&e.content)));
            }
            if !s(&e.old_text).is_empty() {
                lines.push(format!("  old_text: {}", s(&e.old_text)));
            }
            if !s(&e.blocked_reason).is_empty() {
                lines.push(format!("  blocked: {}", s(&e.blocked_reason)));
            }
        }
        Ok(lines.join("\n"))
    }
}

/// The queue file at `path` as entries: none for no file or an empty one, an error that names the file for one that
/// cannot be used.
fn read(path: &str) -> Result<Vec<Proposal>, StateErr> {
    let Some(raw) = read_state(path)? else { return Ok(Vec::new()) };
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let (v, err) = gostruct::unmarshal(&FILE_TY, &raw);
    if err.is_some() {
        return Err(StateErr::File(format!("{path} does not read as a review queue")));
    }
    let Some(Val::Slice(Some(entries))) = gostruct::field(&FILE_TY, &v, "entries") else { return Ok(Vec::new()) };
    Ok(entries
        .iter()
        .map(|e| {
            let m = match e {
                Val::Map(Some(m)) => Some(m),
                _ => None,
            };
            let get = |k: &str| m.and_then(|m| m.get(k));
            let mut status = text(get("status"));
            if status.is_empty() {
                status = STATUS_PENDING.into();
            }
            Proposal {
                entry_id: text(get("entry_id")),
                session_id: text(get("session_id")),
                scope: text(get("scope")),
                action: text(get("action")),
                old_text: ptr(get("old_text")),
                content: ptr(get("content")),
                rationale: text(get("rationale")),
                status,
                blocked_reason: ptr(get("blocked_reason")),
                created_at: text(get("created_at")),
            }
        })
        .collect())
}

/// A queue file that cannot be used moved to the first free `<path>.unreadable-N` beside it (whatever it is: a rename
/// follows no link and opens nothing); the new name.
fn set_aside(path: &str) -> Result<String, String> {
    for n in 1..=1000 {
        let aside = format!("{path}.unreadable-{n}");
        if matches!(std::fs::symlink_metadata(&aside), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            crate::testguard::allow(aside.as_bytes())?;
            std::fs::rename(path, &aside).map_err(|e| format!("rename {path} {aside}: {}", crate::goerr::text(&e)))?;
            return Ok(aside);
        }
    }
    Err(format!("cannot keep {path} aside: {path}.unreadable-1 to -1000 exist"))
}

/// Go's `reviewOutcome` (cli/memorycmd.go): one review pass over a finished session, the proposals staged, and the one
/// line to print.
pub fn review_outcome(ctx: &Ctx, cwd: &str, session_id: &str, msgs: &[SessionMessage], client: &dyn Completer) -> Result<String, String> {
    let proposals = propose(ctx, session_id, msgs, client, None)?;
    let notes = Queue::from_workspace(cwd).add(&proposals)?;
    let blocked = proposals.iter().filter(|p| p.status == STATUS_BLOCKED).count();
    let pending = proposals.len() - blocked;
    let noun = if proposals.len() == 1 { "entry" } else { "entries" };
    let mut line = format!(
        "memory_review: proposed {} {noun} ({pending} pending, {blocked} blocked) -- run 'sarina memory-review-list' to inspect, \
         'sarina memory-review-approve <id>' to apply",
        proposals.len()
    );
    for n in notes {
        line += &format!("; {n}");
    }
    Ok(line)
}
