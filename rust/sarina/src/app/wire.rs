//! Not in Go (SAR-138): the app host's protocol on one connection (docs/CONTRACTS.md "The app host"). One JSON object
//! per line both ways: `hello` first each way, then requests with an `id` and an `op` answered by the same `id`, and the
//! events a client asked for, by sequence number from the host's ring.
//!
//! Every connection is bounded: a line is at most `max_line` bytes and must end within `line_time` of its first byte,
//! the hello must come within `handshake`, at most `outbox` answers wait for a client (its reading pauses until it reads
//! them), events are taken from the ring as the client is ready for them (never copied into a queue of their own), and a
//! client that does not take a line within `write_timeout` is let go. The host's last line before it ends a connection
//! is `{"closing": reason}`, when it can still be written.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::host::{json_any, json_str, req_err, Host, ReqErr, Slot, StartReq};
use crate::goany::Any;
use crate::gojson::Value;

/// The protocol's version; a client whose major version differs is refused.
pub const PROTOCOL: &str = "1.0";

/// The ops this host answers, sent in its hello; a client offers only these. An op this host cannot do is left out
/// here, never answered "unavailable" (add-ons are not an op yet).
pub const OPS: [&str; 11] =
    ["state", "sessions", "session", "session_delete", "start", "cancel", "approve", "events", "memory", "memory_review", "tiers"];
/// The ops of a host that has a vault (SAR-264, SAR-267), after the others.
pub const VAULT_OPS: [&str; 3] = ["notes", "note", "note_save"];
const MAJOR: &str = "1";
/// The most events written to a client in one go.
const EVENT_BATCH: usize = 256;
/// The largest request id (2^53, the integers every JSON reader keeps exactly).
const MAX_ID: u64 = 1 << 53;

/// Why a connection ends.
#[derive(Debug, PartialEq)]
pub enum End {
    /// the client closed it
    Gone,
    /// the host closes it, with this reason
    Closing(String),
}

/// Reads lines of at most `max` bytes, each within `line_time` of its first byte.
struct Lines {
    stream: UnixStream,
    buf: Vec<u8>,
    /// when the line in `buf` began (its first byte)
    began: Option<Instant>,
    max: usize,
    line_time: Duration,
}

impl Lines {
    /// The next line (without its newline). `deadline`: the time the line must be complete by (the hello). `gone`
    /// says whether to stop waiting (the host ends, the writer gave up).
    fn next(&mut self, deadline: Option<Instant>, gone: &dyn Fn() -> bool) -> Result<Vec<u8>, End> {
        let mut chunk = [0u8; 16 << 10];
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=i).collect();
                line.pop();
                self.began = if self.buf.is_empty() { None } else { Some(Instant::now()) };
                if line.len() > self.max {
                    return Err(End::Closing(format!("a line is longer than {} bytes", self.max)));
                }
                return Ok(line);
            }
            if self.buf.len() > self.max {
                return Err(End::Closing(format!("a line is longer than {} bytes", self.max)));
            }
            let now = Instant::now();
            if deadline.is_some_and(|d| now >= d) {
                return Err(End::Closing("no hello line in time".into()));
            }
            if self.began.is_some_and(|b| now.duration_since(b) >= self.line_time) {
                return Err(End::Closing("a line took too long to arrive".into()));
            }
            if gone() {
                return Err(End::Gone);
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(End::Gone),
                Ok(n) => {
                    if self.began.is_none() {
                        self.began = Some(Instant::now());
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(_) => return Err(End::Gone),
            }
        }
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(members) => members.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn opt_str(v: &Value, key: &str) -> Result<Option<String>, ReqErr> {
    match field(v, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(req_err("bad_request", format!("{key} must be a string"))),
    }
}

fn need_str(v: &Value, key: &str) -> Result<String, ReqErr> {
    opt_str(v, key)?.ok_or_else(|| req_err("bad_request", format!("{key} is required")))
}

fn opt_bool(v: &Value, key: &str) -> Result<bool, ReqErr> {
    match field(v, key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(req_err("bad_request", format!("{key} must be true or false"))),
    }
}

/// A whole number from 0 to 2^53 written without a fraction or an exponent.
fn whole(v: &Value) -> Option<u64> {
    match v {
        Value::Number(t) if !t.is_empty() && t.len() <= 16 && t.bytes().all(|b| b.is_ascii_digit()) => {
            t.parse().ok().filter(|n| *n <= MAX_ID)
        }
        _ => None,
    }
}

/// What a request line asks for.
enum Op {
    Answer(Result<String, ReqErr>),
    /// follow events after this sequence number (None: from now)
    Events(Option<i64>),
}

/// One request answered (the JSON of its result, or the error), except `events`, which the caller answers together
/// with moving the client's cursor.
fn dispatch(host: &Arc<Host>, op: &str, v: &Value) -> Op {
    let ok = |a: Any| Op::Answer(Ok(json_any(&a)));
    let res = |r: Result<Any, ReqErr>| Op::Answer(r.map(|a| json_any(&a)));
    match op {
        "state" => ok(host.state()),
        "sessions" => match opt_str(v, "query") {
            Ok(q) => ok(host.sessions(&q.unwrap_or_default())),
            Err(e) => Op::Answer(Err(e)),
        },
        "session" => Op::Answer(need_str(v, "session_id").and_then(|id| host.session(&id))),
        "session_delete" => res(need_str(v, "session_id").and_then(|id| host.session_delete(&id))),
        "start" => {
            let req = (|| {
                let mut pasted = BTreeMap::new();
                match field(v, "pasted") {
                    None | Some(Value::Null) => {}
                    Some(Value::Object(m)) => {
                        for (k, t) in m {
                            match t {
                                Value::String(t) => {
                                    pasted.insert(k.clone(), t.clone());
                                }
                                _ => return Err(req_err("bad_request", "pasted must map numbers to strings")),
                            }
                        }
                    }
                    Some(_) => return Err(req_err("bad_request", "pasted must be an object")),
                }
                Ok(StartReq {
                    prompt: need_str(v, "prompt")?,
                    session: opt_str(v, "session_id")?.filter(|s| !s.is_empty()),
                    new: opt_bool(v, "new")?,
                    pasted,
                })
            })();
            match req.and_then(|r| host.start(r)) {
                Ok(st) => ok(crate::app::host::started_view(&st)),
                Err(e) => Op::Answer(Err(e)),
            }
        }
        "cancel" => ok(host.cancel()),
        "approve" => res((|| {
            let id = need_str(v, "approval_id")?;
            let decision = need_str(v, "decision")?;
            host.approve(&id, &decision, &opt_str(v, "reason")?.unwrap_or_default())
        })()),
        "events" => match field(v, "after") {
            None | Some(Value::Null) => Op::Events(None),
            Some(a) => match whole(a) {
                Some(n) => Op::Events(Some(n as i64)),
                None => Op::Answer(Err(req_err("bad_request", "after must be a whole number"))),
            },
        },
        "memory" => ok(host.memory()),
        "memory_review" => res((|| host.memory_review(&need_str(v, "entry_id")?, &need_str(v, "decision")?))()),
        "tiers" => ok(host.tiers()),
        "notes" if host.has_vault() => Op::Answer((|| {
            let after = match field(v, "after") {
                None | Some(Value::Null) => 0,
                Some(a) => whole(a).ok_or_else(|| req_err("bad_request", "after must be a whole number"))?,
            };
            host.notes(opt_str(v, "index")?.as_deref(), after)
        })()),
        "note" if host.has_vault() => Op::Answer(need_str(v, "path").and_then(|p| host.note(&p))),
        "note_save" if host.has_vault() => {
            Op::Answer((|| host.note_save(&need_str(v, "path")?, &need_str(v, "version")?, &need_str(v, "text")?))())
        }
        "hello" => Op::Answer(Err(req_err("bad_request", "hello is only the first line"))),
        _ => Op::Answer(Err(req_err("unknown_op", "no such op"))),
    }
}

fn answer_line(id: Option<u64>, r: Result<String, ReqErr>) -> String {
    let id = id.map_or("null".to_owned(), |n| n.to_string());
    match r {
        Ok(result) => format!("{{\"id\":{id},\"ok\":true,\"result\":{result}}}"),
        Err(e) => format!("{{\"id\":{id},\"ok\":false,\"error\":{{\"code\":{},\"message\":{}}}}}", json_str(e.code), json_str(&e.msg)),
    }
}

/// The answer to request `id`, or, when it is longer than `max` bytes, `too_large` with the same id (the request's
/// line was read within its bound, so its id is known).
fn bounded_answer(id: Option<u64>, r: Result<String, ReqErr>, max: usize) -> String {
    let line = answer_line(id, r);
    if line.len() > max {
        return answer_line(id, Err(req_err("too_large", "the answer is larger than a line may be")));
    }
    line
}

fn closing_line(why: &str) -> String {
    format!("{{\"closing\":{}}}", json_str(why))
}

/// The host's hello.
fn hello_line(host: &Host) -> String {
    let g = host.lock();
    let (first, last) = Host::ring_bounds(&g);
    let ops: Vec<String> = OPS.iter().chain(VAULT_OPS.iter().filter(|_| host.has_vault())).map(|o| json_str(o)).collect();
    format!(
        "{{\"hello\":\"sarina\",\"protocol\":{},\"ops\":[{}],\"first_seq\":{first},\"last_seq\":{last}}}",
        json_str(PROTOCOL),
        ops.join(",")
    )
}

/// Whether a client's hello is one this host speaks: `{"hello": NAME, "protocol": "1.x"}`.
fn check_hello(line: &[u8]) -> Result<(), String> {
    let v = crate::gojson::parse(line).map_err(|_| "the first line must be a hello object".to_owned())?;
    if !matches!(field(&v, "hello"), Some(Value::String(_))) {
        return Err("the first line must be a hello object".into());
    }
    let Some(Value::String(p)) = field(&v, "protocol") else { return Err("the hello names no protocol version".into()) };
    if p.split('.').next() != Some(MAJOR) {
        return Err(format!("protocol {p:?} is not spoken here; this host speaks {PROTOCOL}"));
    }
    Ok(())
}

impl Host {
    /// A line queued for client `id` (waiting while its queue is full); with `cursor`, the client's events then follow
    /// after that sequence number (at most the newest). False when the client is gone.
    fn push(&self, id: u64, line: String, cursor: Option<i64>) -> bool {
        let mut g = self.lock();
        loop {
            let Some(slot) = g.clients.get(&id) else { return false };
            if slot.closed || g.stopping {
                return false;
            }
            if slot.outbox.len() < self.cfg.limits.outbox.max(1) {
                break;
            }
            g = self.wait(g, Duration::from_millis(500));
        }
        let last = g.seq;
        let slot = g.clients.get_mut(&id).expect("checked above");
        slot.outbox.push_back(line);
        if let Some(c) = cursor {
            slot.cursor = Some(c.min(last));
        }
        drop(g);
        self.wake.notify_all();
        true
    }

    /// The `events` answer (the ring's bounds, and whether events after `after` already left it) and the sequence
    /// number the client follows from (`after`, or the newest event when it gave none).
    fn events_answer(&self, req: Option<u64>, after: Option<i64>) -> (String, i64) {
        let g = self.lock();
        let (first, last) = Host::ring_bounds(&g);
        let missed = after.is_some_and(|a| a < first - 1);
        (answer_line(req, Ok(format!("{{\"first_seq\":{first},\"last_seq\":{last},\"missed\":{missed}}}"))), after.unwrap_or(last))
    }

    /// The writer of client `id`: its queued lines first, then the events after its cursor, until it is let go.
    fn writer(&self, id: u64, mut stream: UnixStream) {
        let _ = stream.set_write_timeout(Some(self.cfg.limits.write_timeout));
        loop {
            let mut lines: Vec<String> = Vec::new();
            {
                let mut g = self.lock();
                loop {
                    let (first, last) = Host::ring_bounds(&g);
                    let ring_start = g.ring.front().map_or(0, |e| e.seq);
                    let Some(slot) = g.clients.get_mut(&id) else { return };
                    slot.writing = false;
                    if slot.closed {
                        return;
                    }
                    if let Some(l) = slot.outbox.pop_front() {
                        slot.writing = true;
                        lines.push(l);
                        break;
                    }
                    if let Some(c) = slot.cursor {
                        if last > c {
                            let mut c = c;
                            if c < first - 1 {
                                lines.push(format!("{{\"event\":\"resync\",\"first_seq\":{first},\"last_seq\":{last}}}"));
                                c = first - 1;
                            }
                            let start = (c + 1 - ring_start).max(0) as usize;
                            let take: Vec<_> = g.ring.iter().skip(start).take(EVENT_BATCH).cloned().collect();
                            if let Some(e) = take.last() {
                                c = e.seq;
                            }
                            lines.extend(take.iter().map(|e| e.line.to_string()));
                            if let Some(slot) = g.clients.get_mut(&id) {
                                slot.cursor = Some(c);
                                slot.writing = true;
                            }
                            break;
                        }
                    }
                    g = self.wait(g, Duration::from_secs(1));
                }
            }
            self.wake.notify_all();
            let mut out = Vec::new();
            for l in &lines {
                out.extend_from_slice(l.as_bytes());
                out.push(b'\n');
            }
            if stream.write_all(&out).is_err() {
                let mut g = self.lock();
                if let Some(slot) = g.clients.get_mut(&id) {
                    slot.closed = true;
                }
                drop(g);
                let _ = stream.shutdown(std::net::Shutdown::Both);
                self.wake.notify_all();
                return;
            }
        }
    }

    /// Waits until client `id`'s queue is written (or it is gone), at most the write timeout.
    fn drain(&self, id: u64) {
        let until = Instant::now() + self.cfg.limits.write_timeout;
        let mut g = self.lock();
        while g.clients.get(&id).is_some_and(|s| !s.closed && (s.writing || !s.outbox.is_empty())) && Instant::now() < until {
            g = self.wait(g, Duration::from_millis(50));
        }
    }

    /// One accepted connection from this account, on its own thread: registered (or refused when too many are), the
    /// writer started, the hello exchanged, then requests until it ends.
    pub fn client(self: &Arc<Self>, stream: UnixStream) {
        let limits = self.cfg.limits.clone();
        let (Ok(wstream), Ok(kill)) = (stream.try_clone(), stream.try_clone()) else { return };
        let id = {
            let mut g = self.lock();
            if g.stopping {
                return;
            }
            if g.clients.len() >= limits.max_clients {
                drop(g);
                refuse(&stream, "too many clients are connected");
                return;
            }
            g.next_client += 1;
            let id = g.next_client;
            g.clients.insert(id, Slot { outbox: Default::default(), cursor: None, closed: false, writing: false, stream: Some(kill) });
            id
        };
        let host = self.clone();
        let writer = std::thread::Builder::new().name("app-writer".into()).spawn(move || host.writer(id, wstream));
        let end = match writer {
            Ok(_) => self.converse(id, &stream),
            Err(_) => End::Gone,
        };
        if let End::Closing(why) = &end {
            if self.push(id, closing_line(why), None) {
                self.drain(id);
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
        let mut g = self.lock();
        g.clients.remove(&id);
        g.idle_since = Instant::now();
        drop(g);
        self.wake.notify_all();
    }

    fn converse(self: &Arc<Self>, id: u64, stream: &UnixStream) -> End {
        let limits = &self.cfg.limits;
        let Ok(rs) = stream.try_clone() else { return End::Gone };
        let _ = rs.set_read_timeout(Some(Duration::from_millis(200)));
        let mut lines = Lines { stream: rs, buf: Vec::new(), began: None, max: limits.max_line, line_time: limits.line_time };
        let gone = || {
            let g = self.lock();
            g.stopping || g.clients.get(&id).is_none_or(|s| s.closed)
        };
        if !self.push(id, hello_line(self), None) {
            return End::Gone;
        }
        let first = match lines.next(Some(Instant::now() + limits.handshake), &gone) {
            Ok(l) => l,
            Err(e) => return e,
        };
        if let Err(why) = check_hello(&first) {
            return End::Closing(why);
        }
        loop {
            let line = match lines.next(None, &gone) {
                Ok(l) => l,
                Err(e) => return e,
            };
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let v = match crate::gojson::parse(&line) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    if !self.push(id, answer_line(None, Err(req_err("bad_request", "a request is one JSON object"))), None) {
                        return End::Gone;
                    }
                    continue;
                }
            };
            let req = match field(&v, "id").map(whole) {
                Some(Some(n)) => Some(n),
                _ => {
                    let e = req_err("bad_request", "id must be a whole number from 0 to 2^53");
                    if !self.push(id, answer_line(None, Err(e)), None) {
                        return End::Gone;
                    }
                    continue;
                }
            };
            let op = match field(&v, "op") {
                Some(Value::String(op)) => op.clone(),
                _ => String::new(),
            };
            let ok = match dispatch(self, &op, &v) {
                Op::Answer(r) => self.push(id, bounded_answer(req, r, limits.max_out_line), None),
                Op::Events(after) => {
                    let (line, from) = self.events_answer(req, after);
                    self.push(id, line, Some(from))
                }
            };
            if !ok {
                return End::Gone;
            }
        }
    }
}

/// A connection refused before it is a client: one closing line (if it can be written at once), then closed.
pub fn refuse(stream: &UnixStream, why: &str) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let mut s = stream;
    let _ = s.write_all(format!("{}\n", closing_line(why)).as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hellos_and_ids() {
        assert!(check_hello(br#"{"hello":"yggdrasil-sarina","protocol":"1.0"}"#).is_ok());
        assert!(check_hello(br#"{"hello":"x","protocol":"1.7"}"#).is_ok());
        assert!(check_hello(br#"{"hello":"x","protocol":"2.0"}"#).unwrap_err().contains("not spoken here"));
        assert!(check_hello(br#"{"hello":"x"}"#).is_err());
        assert!(check_hello(br#"{"id":1,"op":"state"}"#).is_err());
        assert!(check_hello(b"not json").is_err());
        for (t, want) in [("0", Some(0)), ("12", Some(12)), ("9007199254740992", Some(1 << 53)), ("9007199254740993", None)] {
            assert_eq!(whole(&Value::Number(t.into())), want, "{t}");
        }
        for t in ["-1", "1.5", "1e3", ""] {
            assert_eq!(whole(&Value::Number(t.into())), None, "{t}");
        }
        assert_eq!(whole(&Value::String("1".into())), None);
        assert_eq!(answer_line(Some(3), Ok("{}".into())), r#"{"id":3,"ok":true,"result":{}}"#);
        assert_eq!(bounded_answer(Some(3), Ok("{}".into()), 64), r#"{"id":3,"ok":true,"result":{}}"#);
        assert_eq!(
            bounded_answer(Some(3), Ok(format!("{:?}", "x".repeat(64))), 64),
            r#"{"id":3,"ok":false,"error":{"code":"too_large","message":"the answer is larger than a line may be"}}"#
        );
        assert_eq!(
            answer_line(None, Err(req_err("busy", "a \"run\""))),
            r#"{"id":null,"ok":false,"error":{"code":"busy","message":"a \"run\""}}"#
        );
    }
}
