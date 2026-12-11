//! Go: `gui/api.go` (`listSessions`, `getSession`, `getMemory`, `reviewMemory`, `tierStatus`): what the console and
//! the app host read for a window, without their HTTP shapes; moved from `gui/api.rs` (SAR-138). Every text a reader
//! hands out goes through the caller's scrubber. Nothing here writes, except a memory review decision, which goes
//! through the review queue's own scanned entry points.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::app::state::State;
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::gopath::{self, Kind};
use crate::gotext;
use crate::runkit;
use crate::session::message::Message;
use crate::session::{valid_id, Session};
use crate::tiers::config::EscalationOptions;

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

fn obj(kv: Vec<(&str, Any)>) -> Any {
    Any::Object(kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn json_any(v: &Any) -> String {
    crate::gojson::any_json(v, true).unwrap_or_else(|_| "null".into())
}

/// Go's `preview`.
pub fn preview(msgs: &[Message]) -> String {
    for m in msgs {
        if m.role == "user" && !m.is_reminder() && !gotext::trim_space(&m.content).is_empty() {
            return super::cards::clip(&gotext::fields(&m.content).join(" "), 120);
        }
    }
    String::new()
}

/// Go's `userText`.
fn user_text(msgs: &[Message]) -> String {
    let mut b = String::new();
    for m in msgs {
        if m.role == "user" && !m.is_reminder() {
            b.push_str(&gotext::to_lower(&m.content));
            b.push('\n');
        }
    }
    b
}

/// The session files of a folder (Go's ReadDir filtered as the handlers do): name and path, in name order. Not Go's:
/// the lists load each by its id (`load_by_id`), so a file that holds another session's id is not listed under it.
pub fn session_files(dir: &str) -> Vec<(String, String)> {
    let Ok(entries) = gopath::read_dir(dir.as_bytes()) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries {
        let name = gotext::lossy(&e.name);
        if matches!(e.kind, Kind::Dir) || !name.ends_with(".json") || !name.strip_suffix(".json").is_some_and(valid_id) {
            continue;
        }
        let path = gotext::lossy(&gopath::join(&[dir.as_bytes(), name.as_bytes()]));
        out.push((name, path));
    }
    out
}

/// One saved session of a list, and when its file last changed.
pub struct Listed {
    pub session: Session,
    /// seconds since the epoch
    pub mtime: i64,
    nanos: i128,
}

/// The sessions of `dir` whose user text or id holds `query` (without case; blank: all), newest first, at most
/// `max`. A file that cannot be loaded under its own name is left out.
pub fn sessions(dir: &str, query: &str, max: usize) -> Vec<Listed> {
    let q = gotext::to_lower(gotext::trim_space(query));
    let mut rows = Vec::new();
    for (name, path) in session_files(dir) {
        let Ok(info) = std::fs::symlink_metadata(gopath::os_path(path.as_bytes())) else { continue };
        let Ok(sess) = crate::session::readfile::load_by_id(dir, name.strip_suffix(".json").unwrap_or(&name)) else { continue };
        if !q.is_empty() && !user_text(&sess.messages).contains(&q) && !gotext::to_lower(&sess.id).contains(&q) {
            continue;
        }
        let mtime = std::os::unix::fs::MetadataExt::mtime(&info);
        let nanos = i128::from(mtime) * 1_000_000_000 + i128::from(std::os::unix::fs::MetadataExt::mtime_nsec(&info));
        rows.push(Listed { session: sess, mtime, nanos });
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.nanos));
    rows.truncate(max);
    rows
}

/// The id of the newest session in `dir` that loads under its own name, looking at the `look` newest files only.
pub fn newest(dir: &str, look: usize) -> Option<String> {
    let mut files: Vec<(i128, String)> = session_files(dir)
        .into_iter()
        .filter_map(|(name, path)| {
            let info = std::fs::symlink_metadata(gopath::os_path(path.as_bytes())).ok()?;
            if !info.file_type().is_file() {
                return None;
            }
            let nanos = i128::from(std::os::unix::fs::MetadataExt::mtime(&info)) * 1_000_000_000
                + i128::from(std::os::unix::fs::MetadataExt::mtime_nsec(&info));
            Some((nanos, name.strip_suffix(".json").unwrap_or(&name).to_owned()))
        })
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files.into_iter().take(look).map(|(_, id)| id).find(|id| crate::session::readfile::load_by_id(dir, id).is_ok())
}

/// One session for a window (Go's `getSession` body): its keys and their JSON, in Go's (sorted) order.
pub fn session_view(sess: &Session, scrub: &dyn Fn(&str) -> String) -> BTreeMap<&'static str, String> {
    let plan = sess.plan();
    let fh: Vec<Any> = sess.file_history.iter().map(|e| runkit::scrub_any(&Any::Object(e.clone()), scrub)).collect();
    let json_str = |v: &str| json_any(&s(v));
    let mut m: BTreeMap<&str, String> = BTreeMap::new();
    m.insert("session_id", json_str(&sess.id));
    m.insert("turns", sess.turns.to_string());
    m.insert("tool_calls", sess.tool_calls.to_string());
    m.insert("messages", json_any(&runkit::transcript(&sess.messages, Some(scrub))));
    m.insert("usage", sess.usage.to_json());
    m.insert("total_cost_usd", json_any(&Any::Number(sess.total_cost_usd)));
    m.insert("model", json_str(&sess.model.model));
    m.insert("file_history", json_any(&Any::Array(fh)));
    m.insert("plan", json_any(&obj(vec![("mode", s(&plan.mode)), ("pending", s(&scrub(&plan.pending))), ("note", s(&scrub(&plan.note)))])));
    m
}

/// Curated memory and its review queue (Go's `getMemory` body).
pub fn memory(cwd: &str, home: &str, scrub: &dyn Fn(&str) -> String) -> Any {
    let rt = crate::memory::Runtime::from_workspace(cwd, home);
    let mut scopes = BTreeMap::new();
    for sc in crate::memory::SCOPES {
        let (es, err) = match rt.entries(sc) {
            Ok(es) => (es, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let mut entry = BTreeMap::new();
        entry.insert("entries".to_owned(), Any::Array(es.iter().map(|e| s(&scrub(e))).collect()));
        if let Some(e) = err {
            entry.insert("error".to_owned(), s(&scrub(&e)));
        }
        scopes.insert(sc.to_string(), Any::Object(entry));
    }
    let opt = |p: &Option<String>| p.as_ref().map_or(Any::Null, |t| s(&scrub(t)));
    // a queue file that cannot be used is said so (`pending_review_error`), not shown as an empty queue
    let (waiting, queue_err) = match crate::memory::review::Queue::from_workspace(cwd).pending() {
        Ok(ps) => (ps, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    let pending: Vec<Any> = waiting
        .iter()
        .map(|p| {
            obj(vec![
                ("entry_id", s(&p.entry_id)),
                ("session_id", s(&p.session_id)),
                ("scope", s(&p.scope)),
                ("action", s(&p.action)),
                ("old_text", opt(&p.old_text)),
                ("content", opt(&p.content)),
                ("rationale", s(&scrub(&p.rationale))),
                ("created_at", s(&p.created_at)),
            ])
        })
        .collect();
    let limits = obj(vec![
        ("entry_chars", Any::Int(crate::memory::MAX_ENTRY_CHARS as i64)),
        ("scope_chars", Any::Int(crate::memory::MAX_SCOPE_CHARS as i64)),
    ]);
    let mut out = vec![("scopes", Any::Object(scopes)), ("pending_review", Any::Array(pending)), ("limits", limits)];
    if let Some(e) = queue_err {
        out.push(("pending_review_error", s(&scrub(&e))));
    }
    obj(out)
}

/// Why a memory review decision was not applied.
#[derive(Debug, PartialEq)]
pub enum ReviewErr {
    /// neither `approve` nor `reject`
    BadDecision,
    /// the queue refused it (no such proposal, already decided, the scan refused the text); scrubbed
    Refused(String),
}

/// Go's `reviewMemory`: approving applies the proposal through the same scanned entry points a tool call uses.
pub fn review_memory(cwd: &str, home: &str, id: &str, decision: &str, scrub: &dyn Fn(&str) -> String) -> Result<Any, ReviewErr> {
    let q = crate::memory::review::Queue::from_workspace(cwd);
    match decision {
        "approve" => match q.approve(id, &crate::memory::Runtime::from_workspace(cwd, home)) {
            Err(e) => Err(ReviewErr::Refused(scrub(&e))),
            Ok(m) => Ok(obj(vec![("entry_id", s(id)), ("status", s("approved")), ("scope", s(&m.scope)), ("action", s(&m.action))])),
        },
        "reject" => match q.reject(id) {
            Err(e) => Err(ReviewErr::Refused(scrub(&e))),
            Ok(()) => Ok(obj(vec![("entry_id", s(id)), ("status", s("rejected"))])),
        },
        _ => Err(ReviewErr::BadDecision),
    }
}

/// Each compute tier's state (Go's `tierStatus` body); probing a tier takes at most 15 seconds.
pub fn tiers(
    home: &str,
    getenv: &crate::cli::Getenv,
    escalation: Option<&EscalationOptions>,
    st: &State,
    scrub: &dyn Fn(&str) -> String,
) -> Any {
    use crate::tiers::config as tc;
    let (mut cfg, err) = tc::load(home, Some(&**getenv));
    if err.is_none() {
        if let Some(mut o) = escalation.cloned() {
            o.accept_edits = st.allow_write || st.allow_shell;
            cfg = tc::from_escalation(&cfg, &crate::config::EscalationConfig::default(), &o, Some(&**getenv));
        }
    }
    let warnings = cfg.warnings.as_ref().map_or(Any::Null, |ws| Any::Array(ws.iter().map(|x| s(x)).collect()));
    let mut out = BTreeMap::new();
    out.insert("configured".to_owned(), Any::Bool(false));
    out.insert("config_path".to_owned(), s(&cfg.path));
    out.insert("tiers".to_owned(), Any::Array(Vec::new()));
    out.insert("warnings".to_owned(), warnings);
    if let Some(e) = err {
        out.insert("error".into(), s(&scrub(&e)));
        return Any::Object(out);
    }
    let (m, _) = st.model_runtime();
    let multi = cfg.multi();
    let g = getenv.clone();
    let router = match crate::tiers::router::Router::new(crate::tiers::router::Options {
        config: cfg,
        base: m,
        getenv: Box::new(move |k: &str| g(k)),
        ..crate::tiers::router::Options::default()
    }) {
        Ok(r) => r,
        Err(e) => {
            out.insert("error".into(), s(&scrub(&e)));
            return Any::Object(out);
        }
    };
    let ctx = Ctx::with_deadline(Instant::now() + Duration::from_secs(15));
    let rows: Vec<Any> = router
        .status(&ctx)
        .iter()
        .map(|t| {
            let mut row = BTreeMap::new();
            for (k, v) in [
                ("name", s(&t.name)),
                ("kind", s(&t.kind)),
                ("base_url", s(&scrub(&t.base_url))),
                ("model", s(&t.model)),
                ("api_key_env", s(&t.api_key_env)),
                ("api_key_set", Any::Bool(t.key_set)),
                ("allow_data", s(&t.allow_data)),
                ("max_context", Any::Int(t.max_context)),
                ("enabled", Any::Bool(t.enabled)),
                ("auto", Any::Bool(t.auto)),
                ("healthy", Any::Bool(t.healthy)),
                ("why", s(&scrub(&t.why))),
                ("current", Any::Bool(t.current)),
            ] {
                row.insert(k.to_owned(), v);
            }
            if t.kind == tc::KIND_CLAUDE_CLI {
                row.insert("cli_path".into(), s(&scrub(&t.cli_path)));
                row.insert("cli_found".into(), Any::Bool(t.cli_found));
            }
            Any::Object(row)
        })
        .collect();
    out.insert("configured".into(), Any::Bool(multi));
    out.insert("tiers".into(), Any::Array(rows));
    let (_, why) = router.pressure(&ctx);
    if !why.is_empty() {
        out.insert("pressure".into(), s(&why));
    }
    Any::Object(out)
}
