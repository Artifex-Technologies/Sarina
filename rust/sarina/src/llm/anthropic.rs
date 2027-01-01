//! Go: `llm/anthropic.go`: the Anthropic Messages API client. The OpenAI-shaped request is translated to Messages blocks
//! (`build_body`) and the answer back (`parse_anthropic`); `complete` makes the call with Go's one retry for a failed
//! connection, 429 and 5xx, and the caller's context. A request that asks for a stream is streamed on the wire (Go's was
//! not): the events go to the caller as they come and the timer starts again with every line, the server's pings
//! included, so a long answer lasts as long as it keeps coming and a silent server is given up after the timeout. A
//! server that answers such a request with one JSON document is read as before and the answer replayed as events. A
//! request that is not streamed gets nothing until the answer is whole, so its timer is longer by a second per 40
//! tokens the answer may have (`per_40_tokens`, as the OpenAI client's). The API key is sent only as `x-api-key` and
//! scrubbed from every error text, the server's own included.

use super::client::{bad_header, deadline_after, error_body, read_bounded, timeout_nanos, Error, Failure, DEFAULT_RETRY_DELAY};
use super::openai::{
    args_too_long, ran_out_of_time, read_events, too_many_parts, BackendError, Request, StreamError, StreamEvent, MAX_STREAM_PARTS,
};
use super::openai::{MAX_ANSWER_BYTES, MAX_RESPONSE_BYTES, MAX_STREAM_LINE};
use super::repair::parse_arguments;
use super::types::{compact_ascii, usage_from_provider, ToolCall, Turn};
use crate::config::ModelConfig;
use crate::goany::Any;
use crate::goctx::{Ctx, CANCELED};
use crate::gohttp::{self, Dial, Fail, Opts};
use crate::gojson;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Read;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The public Messages API host.
pub const DEFAULT_ANTHROPIC_URL: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// The Messages API requires max_tokens.
const DEFAULT_MAX_TOKENS: i64 = 8192;

/// Go's `anthropicID`: any tool-call id in the characters the API accepts (each other character one `_`; "call" for none).
pub fn anthropic_id(id: &str) -> String {
    let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if s.is_empty() {
        "call".into()
    } else {
        s
    }
}

fn obj(kv: Vec<(&str, Any)>) -> Any {
    Any::Object(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn text_block(s: &str) -> Any {
    obj(vec![("type", Any::String("text".into())), ("text", Any::String(s.into()))])
}

/// Go's `parseAnthropic`.
pub fn parse_anthropic(b: &[u8]) -> Result<Turn, BackendError> {
    let bad = |m: &str| BackendError { message: m.into(), status: 0 };
    let root = match gojson::unmarshal_any(b) {
        (v, None) => match v.into_object() {
            Ok(m) => m,
            Err(_) => return Err(bad("backend returned invalid JSON")),
        },
        _ => return Err(bad("backend returned invalid JSON")),
    };
    if let Some(Any::String(t)) = root.get("type") {
        if t == "error" {
            let e = root.get("error").cloned().unwrap_or(Any::Null);
            return Err(bad(&format!("backend error: {}", error_text(&e))));
        }
    }
    let Some(Any::Array(blocks)) = root.get("content") else { return Err(bad("backend response had no content")) };
    let mut t = Turn::default();
    let (mut text, mut thinking) = (String::new(), String::new());
    let s = |v: Option<&Any>| match v {
        Some(Any::String(x)) => x.clone(),
        _ => String::new(),
    };
    for item in blocks {
        let Any::Object(blk) = item else { continue };
        let Some(Any::String(kind)) = blk.get("type") else { continue };
        match kind.as_str() {
            "text" => text.push_str(&s(blk.get("text"))),
            "thinking" => thinking.push_str(&s(blk.get("thinking"))),
            "tool_use" => {
                let name = s(blk.get("name"));
                if name.is_empty() {
                    return Err(bad("tool call missing function name"));
                }
                let input = match blk.get("input") {
                    Some(Any::Object(m)) => m.clone(),
                    _ => BTreeMap::new(),
                };
                let raw = compact_ascii(&Any::Object(input.clone()));
                t.tool_calls.push(ToolCall {
                    id: s(blk.get("id")),
                    name,
                    arguments: Some(input),
                    raw_arguments: raw,
                    ..ToolCall::default()
                });
            }
            _ => {}
        }
    }
    t.content = text;
    t.reasoning = thinking;
    finish(&mut t, root);
    Ok(t)
}

/// The end of an answer, streamed or not: why it stopped (in the OpenAI words the loop knows), its usage, the message.
fn finish(t: &mut Turn, root: BTreeMap<String, Any>) {
    if let Some(Any::String(sr)) = root.get("stop_reason") {
        if !sr.is_empty() {
            t.has_finish_reason = true;
            t.finish_reason = match sr.as_str() {
                "end_turn" | "stop_sequence" | "pause_turn" => "stop".into(),
                "tool_use" => "tool_calls".into(),
                "max_tokens" => "length".into(),
                "refusal" => "content_filter".into(),
                other => other.into(),
            };
        }
    }
    t.usage = usage_from_provider(root.get("usage"));
    t.usage_reported = !t.usage.is_zero();
    t.raw = Some(root);
}

/// One content block of a streamed answer: the block as it started, and what its deltas added.
#[derive(Default)]
struct Block {
    start: BTreeMap<String, Any>,
    text: String,
    thinking: String,
    json: String,
    /// a tool call's place among the answer's tool calls
    call: i64,
}

/// A streamed answer being read (the Messages API's server-sent events).
#[derive(Default)]
struct Streamed {
    /// the message as `message_start` gave it, completed by `message_delta`
    message: BTreeMap<String, Any>,
    blocks: Vec<Block>,
    /// the place in `blocks` of each index the server names
    by_index: BTreeMap<i64, usize>,
    calls: i64,
    events: usize,
    started: bool,
    stopped: bool,
    /// the bytes of tool-call input so far, all calls together, and their bound
    args: usize,
    max_args: usize,
    /// the bytes of the events kept as they came (block starts, message deltas), under the same bound
    kept: usize,
    /// the API reported a passing failure of its own before any content: the request may be sent once more
    early: bool,
}

/// The `error` events that a later try can cure: what the API answers with a 5xx or 429 when it knows before it starts.
fn passing(error: Option<&Any>) -> bool {
    let Some(Any::Object(e)) = error else { return false };
    matches!(text_of(e.get("type")), "overloaded_error" | "api_error" | "timeout_error" | "rate_limit_error")
}

fn text_of(v: Option<&Any>) -> &str {
    match v {
        Some(Any::String(s)) => s,
        _ => "",
    }
}

impl Streamed {
    fn block(&mut self, m: &BTreeMap<String, Any>) -> Option<&mut Block> {
        let index = crate::config::as_int(m.get("index")).unwrap_or(0);
        self.by_index.get(&index).map(|&p| &mut self.blocks[p])
    }

    /// Counts an event that is kept as it came against its bound.
    fn keep(&mut self, payload: &str) -> Result<(), BackendError> {
        self.kept = self.kept.saturating_add(payload.len());
        if self.kept > self.max_args {
            let message = format!("the block starts in the model's streamed answer are longer than {} bytes; not read", self.max_args);
            return Err(BackendError { message, status: 0 });
        }
        Ok(())
    }

    /// One event's data. Ok(true): the message is complete.
    fn event(&mut self, payload: &str, on: &mut dyn FnMut(StreamEvent)) -> Result<bool, BackendError> {
        let bad = |m: &str| BackendError { message: m.into(), status: 0 };
        let mut m = match gojson::unmarshal_any(payload.as_bytes()) {
            (v, None) => v.into_object().map_err(|_| bad("invalid JSON in streaming response (not an object)"))?,
            _ => return Err(bad("invalid JSON in streaming response")),
        };
        self.events += 1;
        let kind = text_of(m.get("type")).to_string();
        match kind.as_str() {
            "error" => {
                self.early = self.blocks.is_empty() && passing(m.get("error"));
                return Err(bad(&format!("backend error: {}", error_text(m.get("error").unwrap_or(&Any::Null)))));
            }
            "message_start" => {
                if let Some(msg) = m.remove("message").and_then(|v| v.into_object().ok()) {
                    self.message = msg;
                }
                if !std::mem::replace(&mut self.started, true) {
                    on(StreamEvent { kind: "message_start".into(), ..StreamEvent::default() });
                }
            }
            "content_block_start" => {
                if self.blocks.len() >= MAX_STREAM_PARTS {
                    return Err(too_many_parts("content blocks"));
                }
                self.keep(payload)?;
                let index = crate::config::as_int(m.get("index")).unwrap_or(0);
                let start = m.remove("content_block").and_then(|v| v.into_object().ok()).unwrap_or_default();
                let mut b = Block { start, ..Block::default() };
                if text_of(b.start.get("type")) == "tool_use" {
                    b.call = self.calls;
                    self.calls += 1;
                    on(StreamEvent {
                        kind: "tool_call_delta".into(),
                        tool_call_index: b.call,
                        tool_call_id: text_of(b.start.get("id")).into(),
                        tool_name: text_of(b.start.get("name")).into(),
                        ..StreamEvent::default()
                    });
                }
                self.blocks.push(b);
                self.by_index.insert(index, self.blocks.len() - 1);
            }
            "content_block_delta" => {
                let Some(Any::Object(d)) = m.get("delta") else { return Ok(false) };
                match text_of(d.get("type")) {
                    "text_delta" => {
                        let s = text_of(d.get("text"));
                        if let (false, Some(b)) = (s.is_empty(), self.block(&m)) {
                            b.text.push_str(s);
                            on(StreamEvent { kind: "content_delta".into(), delta: s.into(), ..StreamEvent::default() });
                        }
                    }
                    "thinking_delta" => {
                        let s = text_of(d.get("thinking"));
                        if let Some(b) = self.block(&m) {
                            b.thinking.push_str(s);
                        }
                    }
                    "input_json_delta" => {
                        let s = text_of(d.get("partial_json"));
                        self.args = self.args.saturating_add(s.len());
                        if self.args > self.max_args {
                            return Err(args_too_long(self.max_args));
                        }
                        if let Some(b) = self.block(&m) {
                            b.json.push_str(s);
                            on(StreamEvent {
                                kind: "tool_call_delta".into(),
                                tool_call_index: b.call,
                                arguments_delta: s.into(),
                                ..StreamEvent::default()
                            });
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                self.keep(payload)?;
                if let Some(Any::Object(d)) = m.get("delta") {
                    for key in ["stop_reason", "stop_sequence"] {
                        if let Some(v) = d.get(key) {
                            self.message.insert(key.into(), v.clone());
                        }
                    }
                }
                // the counts so far, in all: a later one replaces the earlier, key by key
                if let Some(u) = m.remove("usage").and_then(|v| v.into_object().ok()) {
                    match self.message.get_mut("usage") {
                        Some(Any::Object(have)) => have.extend(u),
                        _ => {
                            self.message.insert("usage".into(), Any::Object(u));
                        }
                    }
                }
            }
            "message_stop" => {
                self.stopped = true;
                return Ok(true);
            }
            // ping, content_block_stop and whatever the API adds later
            _ => {}
        }
        Ok(false)
    }

    /// The turn the events made, as `parse_anthropic` reads the same answer when it is not streamed.
    fn turn(mut self, on: &mut dyn FnMut(StreamEvent)) -> Result<Turn, StreamError> {
        let bad = |m: &str| StreamError::Backend(BackendError { message: m.into(), status: 0 });
        if self.events == 0 {
            return Err(bad("backend returned an empty stream"));
        }
        let ended = self.stopped || !text_of(self.message.get("stop_reason")).is_empty();
        if !ended {
            // the connection closed in the middle of the answer: part of an answer is not an answer
            return Err(StreamError::Read("unexpected EOF".into()));
        }
        let mut t = Turn::default();
        let mut content = Vec::new();
        for mut b in std::mem::take(&mut self.blocks) {
            match text_of(b.start.get("type")) {
                "text" => {
                    let text = format!("{}{}", text_of(b.start.get("text")), b.text);
                    t.content.push_str(&text);
                    b.start.insert("text".into(), Any::String(text));
                }
                "thinking" => {
                    let text = format!("{}{}", text_of(b.start.get("thinking")), b.thinking);
                    t.reasoning.push_str(&text);
                    b.start.insert("thinking".into(), Any::String(text));
                }
                "tool_use" => {
                    let name = text_of(b.start.get("name")).to_string();
                    if name.is_empty() {
                        return Err(bad("tool call missing function name"));
                    }
                    let mut call = ToolCall { id: text_of(b.start.get("id")).into(), name, ..ToolCall::default() };
                    if crate::gotext::trim_space(&b.json).is_empty() {
                        // no input came in pieces: the block's own (an empty object, by the API's rule)
                        let input = b.start.remove("input").and_then(|v| v.into_object().ok()).unwrap_or_default();
                        call.raw_arguments = compact_ascii(&Any::Object(input.clone()));
                        call.arguments = Some(input);
                    } else {
                        // cut short by max_tokens, the pieces may not make a whole document: read as the OpenAI
                        // client reads a streamed call's arguments
                        let (parsed, truncated, err) = parse_arguments(&b.json);
                        call.raw_arguments = std::mem::take(&mut b.json);
                        if err.is_empty() {
                            call.arguments = parsed;
                            call.truncated = truncated;
                        } else {
                            call.arguments = Some(BTreeMap::new());
                            call.parse_error = err.into();
                        }
                    }
                    b.start.insert("input".into(), Any::Object(call.arguments.clone().unwrap_or_default()));
                    t.tool_calls.push(call);
                }
                _ => {}
            }
            content.push(Any::Object(b.start));
        }
        self.message.insert("content".into(), Any::Array(content));
        finish(&mut t, self.message);
        if t.usage_reported {
            on(StreamEvent { kind: "usage".into(), usage: Some(t.usage), ..StreamEvent::default() });
        }
        on(StreamEvent { kind: "message_stop".into(), finish_reason: t.finish_reason.clone(), ..StreamEvent::default() });
        Ok(t)
    }
}

/// The turn a stream of the Messages API's server-sent events makes, each event handed to `on` as it comes; `touch` on
/// every line (the caller's idle timer). The whole stream is at most `max_response` bytes; a line, an event's data and
/// the input of the answer's tool calls together at most `max_line`.
pub fn read_message_stream(
    r: impl Read,
    max_response: usize,
    max_line: usize,
    touch: &mut dyn FnMut(),
    on: &mut dyn FnMut(StreamEvent),
) -> Result<Turn, StreamError> {
    read_message(r, max_response, max_line, touch, on).0
}

/// `read_message_stream`, and whether a refused answer is worth asking for once more (`Streamed::early`).
fn read_message(
    r: impl Read,
    max_response: usize,
    max_line: usize,
    touch: &mut dyn FnMut(),
    on: &mut dyn FnMut(StreamEvent),
) -> (Result<Turn, StreamError>, bool) {
    let mut st = Streamed { max_args: max_line, ..Streamed::default() };
    match read_events(r, max_response, max_line, touch, &mut |payload| st.event(payload, on)) {
        Ok(()) => (st.turn(on), false),
        Err(e) => (Err(e), st.early),
    }
}

/// The bytes read ahead of a body to see what it is, then the rest of it.
struct Ahead<'a, R: Read> {
    head: &'a [u8],
    rest: &'a mut R,
}

impl<R: Read> Read for Ahead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.head.is_empty() {
            return self.rest.read(buf);
        }
        let n = self.head.len().min(buf.len());
        buf[..n].copy_from_slice(&self.head[..n]);
        self.head = &self.head[n..];
        Ok(n)
    }
}

/// Go's `errorText`.
fn error_text(v: &Any) -> String {
    match v {
        Any::String(s) => s.clone(),
        Any::Object(m) => match m.get("message") {
            Some(Any::String(s)) => s.clone(),
            _ => gojson::marshal_any(v).unwrap_or_default(),
        },
        _ => gojson::marshal_any(v).unwrap_or_default(),
    }
}

/// Go's `replay`: a finished answer as the events a stream would have given (for a server that did not stream).
fn replay(t: &Turn, on: &mut dyn FnMut(StreamEvent)) {
    on(StreamEvent { kind: "message_start".into(), ..StreamEvent::default() });
    if !t.content.is_empty() {
        on(StreamEvent { kind: "content_delta".into(), delta: t.content.clone(), ..StreamEvent::default() });
    }
    if t.usage_reported {
        on(StreamEvent { kind: "usage".into(), usage: Some(t.usage), ..StreamEvent::default() });
    }
    on(StreamEvent { kind: "message_stop".into(), finish_reason: t.finish_reason.clone(), ..StreamEvent::default() });
}

/// Go's `AnthropicClient`.
pub struct AnthropicClient {
    pub config: ModelConfig,
    /// the wait before the retry; zero = 750 ms
    pub retry_delay: Duration,
    /// the authorities for https; None = the system's
    pub tls: Option<Arc<rustls::ClientConfig>>,
    /// the answer's bounds (tests set them low), as the OpenAI client's: a streamed answer in all, one line of it, and
    /// an answer that is not streamed
    pub max_response: usize,
    pub max_line: usize,
    pub max_answer: usize,
    /// what a request that is not streamed may take longer for every 40 tokens its answer may have (a second; zero
    /// is Go's flat timeout, which its fixtures hold)
    pub per_40_tokens: Duration,
}

impl AnthropicClient {
    pub fn new(config: ModelConfig) -> AnthropicClient {
        AnthropicClient {
            config,
            retry_delay: Duration::ZERO,
            tls: None,
            max_response: MAX_RESPONSE_BYTES,
            max_line: MAX_STREAM_LINE,
            max_answer: MAX_ANSWER_BYTES,
            per_40_tokens: Duration::from_secs(1),
        }
    }

    fn base(&self) -> String {
        let b = self.config.base_url.trim_end_matches('/');
        if b.is_empty() {
            DEFAULT_ANTHROPIC_URL.into()
        } else {
            b.into()
        }
    }

    pub fn endpoint(&self) -> String {
        let b = self.base();
        if b.ends_with("/v1") {
            format!("{b}/messages")
        } else {
            format!("{b}/v1/messages")
        }
    }

    /// The cheap, free URL a health check can GET.
    pub fn models_endpoint(&self) -> String {
        let b = self.base();
        if b.ends_with("/v1") {
            format!("{b}/models")
        } else {
            format!("{b}/v1/models")
        }
    }

    /// The authentication and version headers (Go's `SetHeaders`, names as Go's canonical form writes them).
    pub fn headers(&self) -> [(&'static str, String); 2] {
        [("X-Api-Key", self.config.api_key.clone()), ("Anthropic-Version", ANTHROPIC_VERSION.into())]
    }

    fn scrub(&self, s: &str) -> String {
        if self.config.api_key.is_empty() {
            s.to_string()
        } else {
            s.replace(&self.config.api_key, "[redacted-key]")
        }
    }

    /// Go's `BuildBody`: the Messages API body (an Encoder without HTML escaping, its newline kept), with `"stream":true`
    /// at its end for a request that asks for a stream.
    pub fn build_body(&self, req: &Request) -> Result<String, String> {
        let mut system: Vec<String> = Vec::new();
        let mut msgs: Vec<(String, Vec<Any>)> = Vec::new();
        let push = |msgs: &mut Vec<(String, Vec<Any>)>, role: &str, blocks: Vec<Any>| {
            if blocks.is_empty() {
                return;
            }
            if let Some(last) = msgs.last_mut() {
                if last.0 == role {
                    last.1.extend(blocks);
                    return;
                }
            }
            msgs.push((role.to_string(), blocks));
        };
        let trim = crate::gotext::trim_space;
        for m in &req.messages {
            match m.role.as_str() {
                "system" => {
                    if !trim(&m.content).is_empty() {
                        system.push(m.content.clone());
                    }
                }
                "assistant" => {
                    let mut blocks = Vec::new();
                    if !trim(&m.content).is_empty() {
                        blocks.push(text_block(&m.content));
                    }
                    for tc in &m.tool_calls {
                        let input = match gojson::unmarshal_any(tc.function.arguments.as_bytes()) {
                            (v, None) => v.into_object().unwrap_or_default(),
                            _ => BTreeMap::new(),
                        };
                        blocks.push(obj(vec![
                            ("type", Any::String("tool_use".into())),
                            ("id", Any::String(anthropic_id(&tc.id))),
                            ("name", Any::String(tc.function.name.clone())),
                            ("input", Any::Object(input)),
                        ]));
                    }
                    push(&mut msgs, "assistant", blocks);
                }
                "tool" => {
                    let content = if trim(&m.content).is_empty() { "(no output)".to_string() } else { m.content.clone() };
                    push(
                        &mut msgs,
                        "user",
                        vec![obj(vec![
                            ("type", Any::String("tool_result".into())),
                            ("tool_use_id", Any::String(anthropic_id(&m.tool_call_id))),
                            ("content", Any::String(content)),
                        ])],
                    );
                }
                // user and anything unknown
                _ => {
                    if !trim(&m.content).is_empty() {
                        push(&mut msgs, "user", vec![text_block(&m.content)]);
                    }
                }
            }
        }
        if msgs.first().is_none_or(|m| m.0 != "user") {
            msgs.insert(0, ("user".into(), vec![text_block("(continuing the conversation)")]));
        }
        if let Some(s) = &req.schema {
            // json.Marshal: HTML escaped; an error leaves it empty
            let raw = gojson::marshal_any(&Any::Object(s.schema.clone())).unwrap_or_default();
            system.push(format!(
                "Reply with a single JSON document and nothing else. It must conform to this JSON Schema (named {}): {raw}",
                s.name
            ));
        }
        let max_tokens = if req.max_tokens <= 0 { DEFAULT_MAX_TOKENS } else { req.max_tokens };
        let e = |e: gojson::Error| e.0;
        let mut out = String::from("{\"model\":");
        gojson::write_str(&mut out, &self.config.model, false);
        out.push_str(&format!(",\"max_tokens\":{max_tokens}"));
        let system = system.join("\n\n");
        if !system.is_empty() {
            out.push_str(",\"system\":");
            gojson::write_str(&mut out, &system, false);
        }
        out.push_str(",\"messages\":[");
        for (i, (role, blocks)) in msgs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"role\":");
            gojson::write_str(&mut out, role, false);
            out.push_str(",\"content\":");
            out.push_str(&gojson::any_json(&Any::Array(blocks.clone()), false).map_err(e)?);
            out.push('}');
        }
        out.push(']');
        if self.config.temperature > 0.0 {
            out.push_str(",\"temperature\":");
            gojson::write_f64(&mut out, self.config.temperature).map_err(e)?;
        }
        if !req.tools.is_empty() {
            let tools: Vec<Any> = req
                .tools
                .iter()
                .map(|t| {
                    let params = match &t.parameters {
                        Some(p) => Any::Object(p.clone()),
                        None => obj(vec![("type", Any::String("object".into())), ("properties", Any::Object(BTreeMap::new()))]),
                    };
                    obj(vec![
                        ("name", Any::String(t.name.clone())),
                        ("description", Any::String(t.description.clone())),
                        ("input_schema", params),
                    ])
                })
                .collect();
            out.push_str(",\"tools\":");
            out.push_str(&gojson::any_json(&Any::Array(tools), false).map_err(e)?);
            out.push_str(",\"tool_choice\":{\"type\":\"auto\"}");
        }
        if req.stream {
            out.push_str(",\"stream\":true");
        }
        out.push_str("}\n");
        Ok(out)
    }

    /// Go's `Complete`: one model call; with `req.stream` the answer's events go to `on` as they come.
    pub fn complete(&self, ctx: &Ctx, req: &Request, mut on: Option<&mut dyn FnMut(StreamEvent)>) -> Result<Turn, Error> {
        let body =
            self.build_body(req).map_err(|e| Error::Backend(BackendError { message: format!("cannot encode request: {e}"), status: 0 }))?;
        let mut none = |_: StreamEvent| {};
        let on: &mut dyn FnMut(StreamEvent) = match on.as_mut() {
            Some(f) => *f,
            None => &mut none,
        };
        // an answer that failed at its start and is asked for again starts once for whoever listens
        let mut begun = false;
        let on = &mut |e: StreamEvent| {
            if e.kind != "message_start" || !std::mem::replace(&mut begun, true) {
                on(e)
            }
        };
        let mut last = None;
        for _attempt in 0..2 {
            let (r, retryable) = self.once(ctx, body.as_bytes(), req, on);
            match r {
                Ok(t) => return Ok(t),
                Err(e) => last = Some(e),
            }
            if !retryable || ctx.err().is_some() || !req.unanswered.room() {
                break;
            }
            let delay = if self.retry_delay.is_zero() { DEFAULT_RETRY_DELAY } else { self.retry_delay };
            if !ctx.sleep(delay) {
                return Err(Error::Ctx(ctx.err().unwrap_or(CANCELED)));
            }
        }
        Err(last.unwrap_or(Error::Ctx(CANCELED)))
    }

    /// One try; the bool says whether another may do better. One that failed after the server had the whole request is
    /// noted on the request.
    fn once(&self, ctx: &Ctx, body: &[u8], req: &Request, on: &mut dyn FnMut(StreamEvent)) -> (Result<Turn, Error>, bool) {
        let mut taken = false;
        let out = self.try_once(ctx, body, req, on, &mut taken);
        if taken && out.0.is_err() {
            req.unanswered.note();
        }
        out
    }

    /// `taken`: whether the server had the whole request and did not refuse it.
    fn try_once(
        &self,
        ctx: &Ctx,
        body: &[u8],
        req: &Request,
        on: &mut dyn FnMut(StreamEvent),
        taken: &mut bool,
    ) -> (Result<Turn, Error>, bool) {
        let mut timeout = timeout_nanos(self.config.timeout_seconds);
        if !req.stream {
            // nothing comes before the answer is whole: longer by the allowance for every 40 tokens it may have
            let max_tokens = if req.max_tokens <= 0 { DEFAULT_MAX_TOKENS } else { req.max_tokens };
            let per = i64::try_from(self.per_40_tokens.as_nanos()).unwrap_or(i64::MAX);
            timeout = timeout.saturating_add(max_tokens.saturating_mul(per) / 40);
        }
        let deadline: gohttp::Deadline = Rc::new(Cell::new(deadline_after(timeout)));
        let endpoint = self.endpoint();
        let base = self.base();
        let fail = |f: Failure, retryable: bool| -> (Result<Turn, Error>, bool) {
            if let Some(e) = ctx.err() {
                return (Err(Error::Ctx(e)), false);
            }
            let be = |m: String| Error::Backend(BackendError { message: self.scrub(&m), status: 0 });
            if Instant::now() >= deadline.get() {
                let d = crate::gotime::duration_string(timeout);
                return (Err(be(format!("request to {endpoint} timed out after {d}"))), false);
            }
            match f {
                Failure::Backend(b) => (Err(Error::Backend(BackendError { message: self.scrub(&b.message), status: b.status })), retryable),
                Failure::Transport(t) => (Err(be(format!("cannot reach backend at {base}: {t}"))), retryable),
            }
        };
        let [(k1, v1), (k2, v2)] = self.headers();
        let headers = [(k1, v1.as_str()), (k2, v2.as_str()), ("Content-Type", "application/json")];
        if let Some(e) = bad_header(&headers) {
            return fail(Failure::Transport(gohttp::go_url_error("POST", &endpoint, &e)), true);
        }
        let o = Opts { dial: Dial::Tcp, method: "POST", url: &endpoint, headers: &headers, body: Some(body), tls: self.tls.clone() };
        let mut resp = match gohttp::open_noting(&o, ctx, &deadline, taken) {
            Ok(r) => r,
            Err(f) => {
                let what = match f {
                    Fail::Other(s) => s,
                    Fail::Deadline | Fail::Ctx => ctx.err().unwrap_or("context deadline exceeded").to_string(),
                };
                return fail(Failure::Transport(gohttp::go_url_error("POST", &endpoint, &what)), true);
            }
        };
        if !(200..=299).contains(&resp.status) {
            *taken = ran_out_of_time(resp.status);
            let b = error_body(&mut resp.body);
            let status = i64::from(resp.status);
            let message = format!("backend returned HTTP {status}: {}", crate::gotext::to_valid_utf8(&b));
            return fail(Failure::Backend(BackendError { message, status }), status >= 500 || status == 429);
        }
        if resp.encoded {
            return fail(Failure::Transport("the answer is compressed (Content-Encoding), which this client does not read".into()), false);
        }
        let scrubbed = |e: BackendError| Error::Backend(BackendError { message: self.scrub(&e.message), status: e.status });
        if !req.stream {
            let b = match read_bounded(&mut resp.body, self.max_answer) {
                Ok(b) => b,
                Err(f) => return fail(f, false),
            };
            return (parse_anthropic(&b).map_err(scrubbed), false);
        }
        // what the answer starts with says what it is: a stream of events, or (a server that does not stream) one JSON
        // document, which is read as an answer that was not streamed and replayed
        let mut head = Vec::new();
        let mut one = [0u8; 1];
        while head.len() < 64 && head.iter().all(u8::is_ascii_whitespace) {
            match resp.body.read(&mut one) {
                Ok(0) => break,
                Ok(_) => head.push(one[0]),
                Err(e) => return fail(Failure::Transport(e.to_string()), false),
            }
        }
        let mut whole = Ahead { head: &head, rest: &mut resp.body };
        if head.last() == Some(&b'{') {
            let b = match read_bounded(&mut whole, self.max_answer) {
                Ok(b) => b,
                Err(f) => return fail(f, false),
            };
            return match parse_anthropic(&b) {
                Ok(t) => {
                    replay(&t, on);
                    (Ok(t), false)
                }
                Err(e) => (Err(scrubbed(e)), false),
            };
        }
        let mut touch = || deadline.set(deadline_after(timeout));
        let (r, again) = read_message(&mut whole, self.max_response, self.max_line, &mut touch, on);
        // "overloaded" and its like before any of the answer is a refusal, as an HTTP status would be
        *taken &= !again;
        match r {
            Ok(t) => (Ok(t), false),
            Err(StreamError::Backend(b)) => {
                fail(Failure::Backend(BackendError { message: self.scrub(&b.message), status: b.status }), again)
            }
            Err(StreamError::Read(s)) => fail(Failure::Transport(s), false),
        }
    }
}
