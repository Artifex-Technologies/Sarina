//! Go: `go/session`: the message model, the secret redactor, and the session file Heimdall reads (`session.go`,
//! `message.go`, `migrate.go`, `plan.go`, `redact.go`). The file is written byte for byte as Go writes it and read with
//! Go's tolerance (testdata/parity/session.json). Saving to disk (`Save`, the atomic write, `MigrateDir`) comes with the
//! agent loop.

pub mod message;
pub mod migrate;
pub mod readfile;
pub mod redact;
pub mod save;
pub mod usedsets;

pub use message::Message;

use crate::config::{self, as_float, as_int, as_map, ModelConfig, RuntimeConfig};
use crate::goany::Any;
use crate::gojson::{self, Obj, Value};
use crate::gotext;
use crate::llm::types::{usage_from_provider, Usage};
use std::collections::BTreeMap;

/// A string map that keeps insertion order across a JSON round trip (Go's `OrderedMap`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrderedMap(pub Vec<(String, String)>);

impl OrderedMap {
    /// Replaces or appends a key.
    pub fn set(&mut self, k: &str, v: &str) {
        match self.0.iter_mut().find(|(key, _)| key == k) {
            Some(kv) => kv.1 = v.to_owned(),
            None => self.0.push((k.to_owned(), v.to_owned())),
        }
    }

    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    /// Go's `MarshalJSON`: an object in insertion order, without HTML escaping.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        for (i, (k, v)) in self.0.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            gojson::write_str(&mut out, k, false);
            out.push(':');
            gojson::write_str(&mut out, v, false);
        }
        out.push('}');
        out
    }

    /// Go's `UnmarshalJSON` (a token stream): anything but an object is empty; each member in order, duplicates kept, a
    /// value that is not a string as `fmt.Sprint` writes it; a value that does not decode (a number out of range) ends the
    /// map there.
    pub fn from_value(v: &Value) -> OrderedMap {
        let mut out = OrderedMap::default();
        let Value::Object(members) = v else { return out };
        for (k, val) in members {
            let (a, err) = gojson::to_any(val);
            if err.is_some() {
                break;
            }
            let s = match a {
                Any::String(ref s) => s.clone(),
                ref other => sprint(other),
            };
            out.0.push((k.clone(), s));
        }
        out
    }
}

/// Go's `fmt.Sprint` of a decoded value. Without recursion: a session file's context values go through it, and a file
/// may nest them as deep as the JSON reader allows.
pub fn sprint(v: &Any) -> String {
    /// A list or a map being written: what is left of it, and whether nothing of it is written yet.
    enum Writing<'a> {
        Array(std::slice::Iter<'a, Any>, bool),
        Object(std::collections::btree_map::Iter<'a, String, Any>, bool),
    }
    let mut out = String::new();
    let mut stack: Vec<Writing> = Vec::new();
    let mut next = Some(v);
    loop {
        if let Some(v) = next.take() {
            match v {
                Any::Null => out.push_str("<nil>"),
                Any::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                Any::Number(f) => out.push_str(&gotext::float_v(*f)),
                Any::Int(i) => out.push_str(&i.to_string()),
                Any::Num(n) => out.push_str(n),
                Any::String(s) => out.push_str(s),
                Any::Array(items) => {
                    out.push('[');
                    stack.push(Writing::Array(items.iter(), true));
                }
                Any::Object(m) => {
                    out.push_str("map[");
                    stack.push(Writing::Object(m.iter(), true));
                }
            }
        }
        let (item, first) = match stack.last_mut() {
            None => return out,
            Some(Writing::Array(rest, first)) => (rest.next().map(|x| (None, x)), first),
            Some(Writing::Object(rest, first)) => (rest.next().map(|(k, x)| (Some(k), x)), first),
        };
        match item {
            Some((key, x)) => {
                if !std::mem::take(first) {
                    out.push(' ');
                }
                if let Some(k) = key {
                    out.push_str(k);
                    out.push(':');
                }
                next = Some(x);
            }
            None => {
                out.push(']');
                stack.pop();
            }
        }
    }
}

/// The most a counter read from a session file counts as (2^53: far past any session, and sums of several stay in range).
pub const MAX_COUNT: i64 = 1 << 53;

/// The persisted counters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BudgetState {
    pub model_calls: i64,
    pub session_turns: i64,
    pub tool_calls: i64,
    pub delegated_tasks: i64,
    pub escalations: i64,
}

/// One conversation and everything saved with it. Empty lists and maps stand for Go's nil ones (the file writes them the
/// same way).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    pub model: ModelConfig,
    pub runtime: RuntimeConfig,
    pub system_prompt_parts: Vec<String>,
    pub user_context: OrderedMap,
    pub system_context: OrderedMap,
    pub messages: Vec<Message>,
    pub turns: i64,
    pub tool_calls: i64,
    pub usage: Usage,
    pub total_cost_usd: f64,
    pub file_history: Vec<BTreeMap<String, Any>>,
    pub budget_state: BudgetState,
    pub plugin_state: BTreeMap<String, Any>,
    /// "" is written as null
    pub scratchpad_directory: String,
}

/// Go's `EncodeJSON` of a value already written compactly without HTML escaping: two-space indent, everything past ASCII
/// as `\u` escapes, no trailing newline.
pub fn encode_json(compact: &str) -> String {
    gojson::ascii_only(&gojson::indent(compact, "  "))
}

impl Session {
    /// "<prefix>_<index of the next message>".
    pub fn next_message_id(&self, prefix: &str) -> String {
        format!("{prefix}_{}", self.messages.len())
    }

    /// Adds a message (state "" becomes final) and returns its index.
    pub fn append(&mut self, mut m: Message) -> usize {
        if m.state.is_empty() {
            m.state = message::STATE_FINAL.into();
        }
        self.messages.push(m);
        self.messages.len() - 1
    }

    /// Not in Go: the counters of a session read from a file, none below zero and none past [`MAX_COUNT`]. A run's
    /// budgets are compared with them, so a count below zero would hand out allowance that this run's flags did not
    /// give; and the run adds to them, so one near the largest number there is would overflow (in a release build it
    /// would wrap round to below zero, which is the same allowance).
    pub fn floor_counts(&mut self) {
        let u = &mut self.usage;
        let b = &mut self.budget_state;
        for n in [
            &mut self.turns,
            &mut self.tool_calls,
            &mut u.input_tokens,
            &mut u.output_tokens,
            &mut u.cache_creation_input_tokens,
            &mut u.cache_read_input_tokens,
            &mut u.reasoning_tokens,
            &mut b.model_calls,
            &mut b.session_turns,
            &mut b.tool_calls,
            &mut b.delegated_tasks,
            &mut b.escalations,
        ] {
            *n = (*n).clamp(0, MAX_COUNT);
        }
    }

    /// Go's `Marshal`: the session file. The API key is never written. A float Go cannot write (a cost of NaN read from a
    /// damaged file) is Go's error, and nothing is written.
    pub fn marshal(&self) -> Result<String, gojson::Error> {
        let rt = &self.runtime; // Normalized: the lists are never nil here
        let mut msgs = Vec::with_capacity(self.messages.len());
        for m in &self.messages {
            msgs.push(m.to_json()?);
        }
        let mut history = Vec::with_capacity(self.file_history.len());
        for h in &self.file_history {
            history.push(gojson::any_json(&Any::Object(h.clone()), false)?);
        }
        let b = &self.budget_state;
        let budget = Obj::new(false)
            .int("model_calls", b.model_calls)
            .int("session_turns", b.session_turns)
            .int("tool_calls", b.tool_calls)
            .int("delegated_tasks", b.delegated_tasks)
            .int("escalations", b.escalations)
            .end();
        let scratch = if self.scratchpad_directory.is_empty() {
            "null".to_owned()
        } else {
            let mut s = String::new();
            gojson::write_str(&mut s, &self.scratchpad_directory, false);
            s
        };
        let compact = Obj::new(false)
            .str("session_id", &self.id)
            .with("model_config", self.model.to_json(false))
            .with("runtime_config", rt.to_json(false))
            .strs("system_prompt_parts", &self.system_prompt_parts)
            .raw("user_context", &self.user_context.to_json())
            .raw("system_context", &self.system_context.to_json())
            .raw("messages", &format!("[{}]", msgs.join(",")))
            .int("turns", self.turns)
            .int("tool_calls", self.tool_calls)
            .raw("usage", &self.usage.to_json())
            .f64("total_cost_usd", self.total_cost_usd)
            .raw("file_history", &format!("[{}]", history.join(",")))
            .with("budget_state", budget)
            .with("plugin_state", gojson::any_json(&Any::Object(self.plugin_state.clone()), false))
            .raw("scratchpad_directory", &scratch)
            .end()?;
        Ok(encode_json(&compact))
    }

    /// The plan-mode state; a missing or malformed entry is normal mode.
    pub fn plan(&self) -> PlanState {
        let Some(Any::Object(m)) = self.plugin_state.get(PLAN_KEY) else {
            return PlanState { mode: PLAN_NORMAL.into(), ..PlanState::default() };
        };
        let s = |k: &str| match m.get(k) {
            Some(Any::String(s)) => s.clone(),
            _ => String::new(),
        };
        let mode = if s("mode") == PLAN_ACTIVE { PLAN_ACTIVE } else { PLAN_NORMAL };
        PlanState { mode: mode.into(), pending: s("pending"), note: s("note") }
    }

    /// Stores the plan state (normal mode with nothing pending leaves no entry).
    pub fn set_plan(&mut self, p: &PlanState) {
        if p.mode != PLAN_ACTIVE && p.pending.is_empty() && p.note.is_empty() {
            self.plugin_state.remove(PLAN_KEY);
            return;
        }
        let mode = if p.mode == PLAN_ACTIVE { PLAN_ACTIVE } else { PLAN_NORMAL };
        let mut m = BTreeMap::from([("mode".to_owned(), Any::String(mode.into()))]);
        if !p.pending.is_empty() {
            m.insert("pending".into(), Any::String(p.pending.clone()));
        }
        if !p.note.is_empty() {
            m.insert("note".into(), Any::String(p.note.clone()));
        }
        self.plugin_state.insert(PLAN_KEY.into(), Any::Object(m));
    }
}

pub const PLAN_NORMAL: &str = "normal";
pub const PLAN_ACTIVE: &str = "plan";
const PLAN_KEY: &str = "plan_mode";

/// A session's plan mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanState {
    pub mode: String,
    pub pending: String,
    pub note: String,
}

impl PlanState {
    pub fn active(&self) -> bool {
        self.mode == PLAN_ACTIVE
    }
}

/// Go's `Path`: `<dir>/<id>.json`.
pub fn path(dir: &str, id: &str) -> String {
    gotext::lossy(&crate::gopath::join(&[
        crate::testguard::checked_dir("the session folder", dir.as_bytes()),
        format!("{id}.json").as_bytes(),
    ]))
}

/// Go's `idRe` (`^[A-Za-z0-9_-]{1,64}$`, the service's and the console's rule for an id a caller names): the ids
/// sessions are stored under. Every id Sarina makes is one (32 hexadecimal digits).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Why `id` is not an id a stored session is loaded or continued under, or Ok. Stricter than [`save::check_id`] (Go's
/// rule for what can name a file at all): no dot, so nothing but `<id>.json` and `<id>.notes.md` is ever named, no
/// separator of any kind, and a bounded length. For an id from a command line or a request, before any file is
/// touched, and for the id inside a session file.
pub fn check_stored_id(id: &str) -> Result<(), String> {
    save::check_id(id)?;
    if !valid_id(id) {
        return Err(format!(
            "session id {} is not one a session is stored under: an id is 1 to 64 letters, digits, \"_\" or \"-\"",
            shown_id(id)
        ));
    }
    Ok(())
}

/// An id for a message, quoted as Go quotes a string and cut: an id inside a file is its writer's text, of any length.
pub fn shown_id(id: &str) -> String {
    gotext::quote(&id.chars().take(SHOWN_ID_CHARS).collect::<String>())
}

/// The most characters of an id a message shows (an id has at most 64).
const SHOWN_ID_CHARS: usize = 80;

/// Go's `FileMode`: 0600 unless SARINA_SESSION_FILE_MODE says 0640 or 0644.
pub fn file_mode(getenv: &dyn Fn(&str) -> String) -> u32 {
    match gotext::trim_space(&getenv("SARINA_SESSION_FILE_MODE")) {
        "0640" | "640" => 0o640,
        "0644" | "644" => 0o644,
        _ => 0o600,
    }
}

/// Go's `Parse`: a session file's bytes, with retired tool names in the history rewritten (in memory).
pub fn parse(b: &[u8]) -> Result<Session, String> {
    let mut s = parse_raw(b)?;
    s.migrate_retired_tools();
    Ok(s)
}

/// Go's `parse`: the file read without migrating anything.
pub fn parse_raw(b: &[u8]) -> Result<Session, String> {
    let doc = gojson::parse(b).map_err(|e| format!("session file is not a JSON object: {e}"))?;
    let members: &[(String, Value)] = match &doc {
        Value::Object(m) => m,
        Value::Null => &[],
        other => {
            let kind = match other {
                Value::Bool(_) => "bool",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => "array",
            };
            return Err(format!(
                "session file is not a JSON object: json: cannot unmarshal {kind} into Go value of type map[string]jsontext.Value"
            ));
        }
    };
    // a map: the last of duplicate keys wins
    let raw = |key: &str| members.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v);
    for key in [
        "session_id",
        "model_config",
        "runtime_config",
        "system_prompt_parts",
        "user_context",
        "system_context",
        "messages",
        "turns",
        "tool_calls",
    ] {
        if raw(key).is_none() {
            return Err(format!("session file is missing required key {}", gotext::quote(key)));
        }
    }
    let generic = |key: &str| raw(key).map_or(Any::Null, |v| gojson::to_any(v).0);
    let mut s = Session::default();
    match &generic("session_id") {
        Any::String(id) if !id.is_empty() => s.id.clone_from(id),
        _ => return Err("session_id must be a non-empty string".into()),
    }
    s.model = config::model_from_map(as_map(Some(&generic("model_config")))).ok_or("model_config.model is required")?;
    s.runtime = config::runtime_from_map(as_map(Some(&generic("runtime_config")))).ok_or("runtime_config.cwd is required")?;
    match &generic("system_prompt_parts") {
        Any::Array(parts) => {
            s.system_prompt_parts = parts
                .iter()
                .filter_map(|p| match p {
                    Any::String(t) => Some(t.clone()),
                    _ => None,
                })
                .collect()
        }
        _ => return Err("system_prompt_parts must be a list".into()),
    }
    s.user_context = raw("user_context").map(OrderedMap::from_value).unwrap_or_default();
    s.system_context = raw("system_context").map(OrderedMap::from_value).unwrap_or_default();
    match &generic("messages") {
        Any::Array(msgs) => {
            for m in msgs {
                if let Any::Object(mm) = m {
                    s.messages.push(message::message_from_map(mm));
                }
            }
        }
        _ => return Err("messages must be a list".into()),
    }
    s.turns = as_int(Some(&generic("turns"))).unwrap_or(0);
    s.tool_calls = as_int(Some(&generic("tool_calls"))).unwrap_or(0);
    s.usage = usage_from_provider(Some(&generic("usage")));
    s.total_cost_usd = as_float(Some(&generic("total_cost_usd"))).unwrap_or(0.0);
    if let Any::Array(fh) = &generic("file_history") {
        for e in fh {
            if let Any::Object(em) = e {
                s.file_history.push(em.clone());
            }
        }
    }
    let bs_any = generic("budget_state");
    let bs = as_map(Some(&bs_any));
    let geti = |k: &str| as_int(bs.get(k)).unwrap_or(0);
    s.budget_state = BudgetState {
        model_calls: geti("model_calls"),
        session_turns: geti("session_turns"),
        tool_calls: geti("tool_calls"),
        delegated_tasks: geti("delegated_tasks"),
        escalations: geti("escalations"),
    };
    if let Ok(ps) = generic("plugin_state").into_object() {
        s.plugin_state = ps;
    }
    if let Any::String(sd) = &generic("scratchpad_directory") {
        s.scratchpad_directory.clone_from(sd);
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goany::tests::{depth, nested, on_a_small_stack};

    #[test]
    fn sprint_writes_as_go_does() {
        let text = r#"{"a":[1,2.5,"x y",null,true,{"b":[]},{}],"c":{"d":{"e":[[],[[3]]]}},"f":""}"#;
        let (v, err) = gojson::unmarshal_any(text.as_bytes());
        assert!(err.is_none());
        assert_eq!(sprint(&v), "map[a:[1 2.5 x y <nil> true map[b:[]] map[]] c:map[d:map[e:[[] [[3]]]]] f:]");
        assert_eq!(sprint(&Any::Array(Vec::new())), "[]");
        assert_eq!(sprint(&Any::Int(-4)), "-4");
        assert_eq!(sprint(&Any::Num("1e400".into())), "1e400");
    }

    #[test]
    fn sprint_of_a_deep_value_needs_no_stack() {
        let (lists, maps) = on_a_small_stack(|| (sprint(&nested(9_990, false)), sprint(&nested(9_990, true))));
        assert_eq!(lists, format!("{}deep{}", "[".repeat(9_990), "]".repeat(9_990)));
        assert_eq!(maps, format!("{}deep{}", "map[a:".repeat(9_990), "]".repeat(9_990)));
    }

    /// A session file a repository could ship: values nested almost as deep as the JSON reader allows where the file
    /// keeps free-form values. It is read on a thread with 1 MiB of stack (what a connection of the HTTP servers had
    /// when a copy part by part ended the process there).
    #[test]
    fn a_deeply_nested_session_file_is_read() {
        let deep = |open: &str, close: &str| format!("{}1{}", open.repeat(9_980), close.repeat(9_980));
        let (maps, lists) = (deep(r#"{"a":"#, "}"), deep("[", "]"));
        let file = format!(
            r#"{{"session_id":"deep","model_config":{{"model":"m"}},"runtime_config":{{"cwd":"/tmp/x"}},"system_prompt_parts":[],
            "user_context":{{"k":{maps},"l":{lists}}},"system_context":{{"k":{lists}}},
            "messages":[{{"role":"user","content":"hi","metadata":{{"m":{maps},"n":{lists}}}}}],
            "turns":1,"tool_calls":0,"file_history":[{{"e":{maps}}},{{"e":{lists}}}],"plugin_state":{{"p":{maps}}}}}"#
        );
        let levels = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let s = parse(file.as_bytes()).unwrap();
                let copy = s.clone();
                let context = s.user_context.get("k").unwrap_or_default().len();
                (
                    depth(&copy.file_history[0]["e"]).0,
                    depth(&copy.file_history[1]["e"]).0,
                    depth(&copy.messages[0].metadata["m"]).0,
                    context,
                )
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(levels, (9_980, 9_980, 9_980, "map[a:".len() * 9_980 + 1 + 9_980));
    }
}
