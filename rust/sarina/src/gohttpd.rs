//! Go 1.27's `net/http` server, as far as Sarina's service uses it (`http.Server` with `ReadHeaderTimeout` and
//! `IdleTimeout`, `DisableGeneralOptionsHandler`, its handlers answering whole bodies): reading a request the way Go does
//! (the request line, the MIME header with its continuation lines and checks, the Host rules, Content-Length and chunked
//! bodies, `Expect: 100-continue`), the errors Go answers before any handler runs (400, 431, 501, 505 with Go's texts),
//! and an answer written as Go writes it (the header in sorted order, then Date, Content-Length, Connection and
//! Transfer-Encoding; a body over 2 KiB chunked; the connection kept alive or closed by Go's rules, the unread part of a
//! body drained up to 256 KiB). One thread per connection, at most [`MAX_CONNS`] at once.
//!
//! What is not Go's (docs/RUST_PORT.md "Differences"): the head's 1 MiB limit counts the head's own bytes where Go counts
//! what its 4 KiB reads took from the socket (the same answer but within 4 KiB of the limit); a trailer after a chunked
//! body must arrive with the last chunk; past [`MAX_CONNS`] connections a new one takes the place of the connection
//! that has waited longest for its next request or, when none waits, of the one that has taken longest over a request's
//! head or a body that has not come, and is closed at once when every other connection is in a request (Go has no
//! limit);
//! the body of a request refused for its `Expect` header is left unread (Go drains it with no deadline); an answer the
//! client does not take within [`Settings::write_timeout`] ends the connection (Go's service sets no `WriteTimeout`, so
//! a client that asks and never reads holds its goroutine for good; here it would hold one of the threads). A connection
//! is one descriptor, shared by its reader, the handler and the shutdown's list, so [`MAX_CONNS`] bounds the
//! descriptors too (Go lifts the process's descriptor limit instead).

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::gourl::{self, Url};

/// Go's `DefaultMaxHeaderBytes`; the head may be this plus 4 KiB (`initialReadLimitSize`).
pub const MAX_HEADER_BYTES: i64 = 1 << 20;
const INITIAL_READ_LIMIT: i64 = MAX_HEADER_BYTES + 4096;
/// Go's bufio size for a connection's reader.
const READ_CHUNK: usize = 4096;
/// Go's `maxPostHandlerReadBytes`: how much of an unread body is drained to keep a connection.
const MAX_POST_HANDLER_READ: i64 = 256 << 10;
/// Go's `bufferBeforeChunkingSize`: an answer longer than this was written before the handler ended, so it is chunked.
const BUFFER_BEFORE_CHUNKING: usize = 2048;
/// Go's `rstAvoidanceDelay`.
const RST_AVOIDANCE: Duration = Duration::from_millis(500);
/// The longest line of a chunked body with its `\r\n` (Go reads it within its 4096-byte buffer).
const MAX_CHUNK_LINE: usize = 4096;
/// Go's limit to what a chunked body may spend on chunk lines beyond 16 bytes a chunk and twice its data.
const MAX_CHUNK_EXCESS: i64 = 16 << 10;
/// The connection threads' stack: reserved, used as needed. A handler walks JSON up to 10,000 levels deep (Go's limit).
const CONN_STACK: usize = 8 << 20;
/// The most connections served at once (each is a thread); Go has no limit.
pub const MAX_CONNS: usize = 256;
/// How long the accept loop waits for the thread of a connection it closed to make room ([`Tracker::make_room`])
/// to end. The thread was waiting in a read, which the close ends at once; a new connection that still finds no place
/// after this is closed.
const MAKE_ROOM_WAIT: Duration = Duration::from_millis(250);

/// Go's `StatusText` for the codes the service and the console answer with.
pub fn status_text(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        412 => "Precondition Failed",
        413 => "Request Entity Too Large",
        415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable",
        417 => "Expectation Failed",
        422 => "Unprocessable Entity",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

// ---- the connection's reader ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum RErr {
    Eof,
    /// a read deadline passed
    Timeout,
    /// any other error of the socket
    Other,
}

/// Go's `connReader` (a byte limit while the head is read, a read deadline) under a `bufio.Reader`.
struct Conn {
    /// the socket: one descriptor, shared with the shutdown's list ([`Tracker`])
    stream: Arc<TcpStream>,
    buf: Vec<u8>,
    pos: usize,
    /// bytes the reader may still take from the socket (Go's `remain`)
    remain: i64,
    deadline: Option<Instant>,
    /// how long one write of an answer may take ([`Settings::write_timeout`])
    write_timeout: Duration,
    eof: bool,
}

impl Conn {
    fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn hit_read_limit(&self) -> bool {
        self.remain <= 0
    }

    /// One read from the socket into the buffer; Ok(false) at the end of input (or the read limit).
    fn fill(&mut self) -> Result<bool, RErr> {
        if self.eof {
            return Ok(false);
        }
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        if self.remain <= 0 {
            return Ok(false);
        }
        let timeout = match self.deadline {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    return Err(RErr::Timeout);
                }
                Some(d - now)
            }
            None => None,
        };
        let _ = self.stream.set_read_timeout(timeout);
        let want = READ_CHUNK.min(self.remain.max(0) as usize);
        let mut tmp = [0u8; READ_CHUNK];
        loop {
            match (&*self.stream).read(&mut tmp[..want]) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(false);
                }
                Ok(n) => {
                    self.remain -= n as i64;
                    if self.pos > 0 {
                        self.buf.drain(..self.pos);
                        self.pos = 0;
                    }
                    self.buf.extend_from_slice(&tmp[..n]);
                    return Ok(true);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Err(RErr::Timeout),
                Err(_) => return Err(RErr::Other),
            }
        }
    }

    /// Go's `bufio.Reader.ReadLine` joined: a line without its `\n` (or `\r\n`); what is left at the end of input as a
    /// line of its own; `Eof` when nothing is left.
    fn read_line(&mut self) -> Result<Vec<u8>, RErr> {
        let mut from = 0;
        loop {
            if let Some(i) = self.buffered()[from..].iter().position(|&c| c == b'\n') {
                let end = self.pos + from + i;
                let mut line = self.buf[self.pos..end].to_vec();
                self.pos = end + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            from = self.buffered().len();
            if !self.fill()? {
                if self.buffered().is_empty() {
                    return Err(RErr::Eof);
                }
                let line = self.buffered().to_vec();
                self.pos = self.buf.len();
                return Ok(line);
            }
        }
    }

    /// Go's `readChunkLine` over its 4096-byte buffer: a chunked body's line without its `\r\n`. `Other` when 4096 bytes
    /// hold no end of line (Go's `ErrLineTooLong`), when the line ends in a bare `\n`, or when a `\r` stands before its
    /// end; `Eof` when the input ends before the line does. Never more than two reads are held for it: a sender cannot
    /// make the buffer grow by withholding the newline.
    fn read_chunk_line(&mut self) -> Result<Vec<u8>, RErr> {
        loop {
            let held = self.buffered();
            let within = &held[..held.len().min(MAX_CHUNK_LINE)];
            if let Some(i) = within.iter().position(|&c| c == b'\n') {
                let line = match &within[..i] {
                    [line @ .., b'\r'] if !line.contains(&b'\r') => Ok(line.to_vec()),
                    _ => Err(RErr::Other),
                };
                self.pos += i + 1;
                return line;
            }
            if held.len() >= MAX_CHUNK_LINE {
                return Err(RErr::Other);
            }
            if !self.fill()? {
                return Err(RErr::Eof);
            }
        }
    }

    /// Go's `Peek(n)`: at least `n` bytes buffered, or fewer at the end of input (with the reason).
    fn peek(&mut self, n: usize) -> Result<&[u8], (RErr, usize)> {
        while self.buffered().len() < n {
            match self.fill() {
                Ok(true) => {}
                Ok(false) => return Err((RErr::Eof, self.buffered().len())),
                Err(e) => return Err((e, self.buffered().len())),
            }
        }
        Ok(&self.buffered()[..n])
    }

    fn read_byte(&mut self) -> Result<u8, RErr> {
        if self.buffered().is_empty() && !self.fill()? {
            return Err(RErr::Eof);
        }
        let c = self.buf[self.pos];
        self.pos += 1;
        Ok(c)
    }

    /// Up to `max` bytes (fewer when that much is buffered); empty at the end of input.
    fn read_some(&mut self, max: usize) -> Result<Vec<u8>, RErr> {
        if self.buffered().is_empty() && !self.fill()? {
            return Ok(Vec::new());
        }
        let n = self.buffered().len().min(max);
        let out = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        Ok(out)
    }

    /// The whole of `b` written within the write timeout; false when the client did not take it in that time (it asked
    /// and does not read) or the socket is broken.
    fn write_all(&mut self, mut b: &[u8]) -> bool {
        let until = Instant::now() + self.write_timeout;
        while !b.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let _ = self.stream.set_write_timeout(Some(left));
            match (&*self.stream).write(b) {
                Ok(0) => return false,
                Ok(n) => b = &b[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }
}

// ---- the request ----------------------------------------------------------------------------------------------------

/// A request as Go's `readRequest` makes it.
pub struct Request {
    pub method: String,
    /// the target as written (Go's `RequestURI`)
    pub request_uri: Vec<u8>,
    pub proto_major: u32,
    pub proto_minor: u32,
    pub proto: String,
    pub url: Url,
    /// Go's `Header` (a map of lists)
    pub header: Header,
    /// Go's `Host`: the target's host, else the Host header
    pub host: Vec<u8>,
    /// -1: chunked
    pub content_length: i64,
    pub close: bool,
    /// the wildcard of the matched route (Go's `PathValue("id")`)
    pub path_id: String,
}

impl Request {
    /// Go's `Header.Get`: the first value of a canonical name.
    pub fn header(&self, name: &str) -> &[u8] {
        self.values(name).first().map(|v| v.as_slice()).unwrap_or_default()
    }

    /// Go's `Header[name]`: every value of a canonical name.
    pub fn values(&self, name: &str) -> &[Vec<u8>] {
        self.header.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_slice()).unwrap_or_default()
    }

    pub fn proto_at_least(&self, major: u32, minor: u32) -> bool {
        self.proto_major > major || self.proto_major == major && self.proto_minor >= minor
    }

    fn is_h2_upgrade(&self) -> bool {
        self.method == "PRI" && self.header.is_empty() && self.url.path == b"*" && self.proto == "HTTP/2.0"
    }
}

/// Why a request could not be read (Go's `c.serve` branches).
#[derive(Debug, PartialEq)]
enum ReqErr {
    /// nothing to say: the connection just ends (end of input before a request, a timeout, a broken socket)
    Quiet,
    /// 431
    TooLarge,
    /// 501
    UnsupportedTe,
    /// Go's statusError: "CODE TEXT: msg"
    Status(u16, &'static str),
    /// "400 Bad Request"
    Bad,
}

fn is_tchar(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
}

/// Go's `textproto.validHeaderFieldByte`.
fn valid_field_byte(c: u8) -> bool {
    is_tchar(c)
}

/// Go's `textproto.validHeaderValueByte`: not a control character but tab; bytes from 0x80 allowed.
fn valid_value_byte(c: u8) -> bool {
    c >= 0x80 || c == b'\t' || (0x20..0x7f).contains(&c)
}

/// Go's `canonicalMIMEHeaderKey`.
fn canonical_key(a: &[u8]) -> Option<String> {
    if a.is_empty() {
        return None;
    }
    let mut no_canon = false;
    for &c in a {
        if valid_field_byte(c) {
            continue;
        }
        if c == b' ' {
            no_canon = true;
            continue;
        }
        return None;
    }
    if no_canon {
        return Some(String::from_utf8_lossy(a).into_owned());
    }
    let mut out = Vec::with_capacity(a.len());
    let mut upper = true;
    for &c in a {
        let c = if upper && c.is_ascii_lowercase() {
            c.to_ascii_uppercase()
        } else if !upper && c.is_ascii_uppercase() {
            c.to_ascii_lowercase()
        } else {
            c
        };
        out.push(c);
        upper = c == b'-';
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Go's `CanonicalHeaderKey` for a name already known to be a token (a trailer's names).
fn canonical_name(s: &[u8]) -> String {
    canonical_key(s).unwrap_or_else(|| String::from_utf8_lossy(s).into_owned())
}

fn trim_ows(s: &[u8]) -> &[u8] {
    let mut s = s;
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

/// httpguts's `headerValueContainsToken` over every value.
fn values_contain_token(values: &[Vec<u8>], token: &str) -> bool {
    values.iter().any(|v| v.split(|&c| c == b',').any(|t| trim_ows(t).eq_ignore_ascii_case(token.as_bytes())))
}

/// Go's server `hasToken`: `token` in `v` between token boundaries (space, comma, tab), case folded.
fn has_token(v: &[u8], token: &str) -> bool {
    let t = token.as_bytes();
    if t.len() > v.len() || t.is_empty() {
        return false;
    }
    if v == t {
        return true;
    }
    let boundary = |b: u8| b == b' ' || b == b',' || b == b'\t';
    for sp in 0..=v.len() - t.len() {
        let b = v[sp];
        if b != t[0] && b | 0x20 != t[0] {
            continue;
        }
        if sp > 0 && !boundary(v[sp - 1]) {
            continue;
        }
        let end = sp + t.len();
        if end != v.len() && !boundary(v[end]) {
            continue;
        }
        if v[sp..end].eq_ignore_ascii_case(t) {
            return true;
        }
    }
    false
}

/// httpguts's `ValidHostHeader`.
fn valid_host_header(h: &[u8]) -> bool {
    h.iter().all(|&c| c.is_ascii_alphanumeric() || b"!$%&()*+,-.:;=[]'_~".contains(&c))
}

/// Go's `ParseHTTPVersion`.
fn parse_version(v: &str) -> Option<(u32, u32)> {
    match v {
        "HTTP/1.1" => return Some((1, 1)),
        "HTTP/1.0" => return Some((1, 0)),
        _ => {}
    }
    let b = v.as_bytes();
    if !v.starts_with("HTTP/") || b.len() != 8 || b[6] != b'.' || !b[5].is_ascii_digit() || !b[7].is_ascii_digit() {
        return None;
    }
    Some(((b[5] - b'0') as u32, (b[7] - b'0') as u32))
}

/// Go's `textproto.TrimString`.
fn trim_ascii_space(s: &[u8]) -> &[u8] {
    let sp = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r');
    let start = s.iter().position(|c| !sp(c)).unwrap_or(s.len());
    let end = s.iter().rposition(|c| !sp(c)).map_or(start, |i| i + 1);
    &s[start..end]
}

/// A request's header: the canonical names and their values, in the order first seen.
type Header = Vec<(String, Vec<Vec<u8>>)>;

/// Go's `readMIMEHeader` (no limits but the connection's read limit, as the server uses it).
fn read_mime_header(c: &mut Conn) -> Result<Header, RErr2> {
    let mut m: Header = Vec::new();
    // the first line cannot start with a space
    if let Ok(b) = c.peek(1) {
        if b[0] == b' ' || b[0] == b'\t' {
            return Err(RErr2::Protocol);
        }
    }
    loop {
        let mut kv = c.read_line().map_err(RErr2::Read)?;
        if kv.is_empty() {
            return Ok(m);
        }
        if !kv.contains(&b':') {
            return Err(RErr2::Protocol);
        }
        kv = trim_ows(&kv).to_vec();
        // continuation lines
        loop {
            match c.peek(1) {
                Ok(b) if b[0] == b' ' || b[0] == b'\t' => {}
                _ => break,
            }
            while let Ok(b) = c.peek(1) {
                if b[0] != b' ' && b[0] != b'\t' {
                    break;
                }
                let _ = c.read_byte();
            }
            kv.push(b' ');
            let line = c.read_line().map_err(RErr2::Read)?;
            kv.extend_from_slice(trim_ows(&line));
        }
        let i = kv.iter().position(|&b| b == b':').unwrap_or(kv.len());
        let (k, v) = (&kv[..i], &kv[(i + 1).min(kv.len())..]);
        let Some(key) = canonical_key(k) else { return Err(RErr2::Protocol) };
        if !v.iter().all(|&b| valid_value_byte(b)) {
            return Err(RErr2::Protocol);
        }
        let mut s = v;
        while let [b' ' | b'\t', rest @ ..] = s {
            s = rest;
        }
        match m.iter_mut().find(|(k, _)| *k == key) {
            Some((_, vv)) => vv.push(s.to_vec()),
            None => m.push((key, vec![s.to_vec()])),
        }
    }
}

enum RErr2 {
    Read(RErr),
    Protocol,
}

/// Go's `readRequest` with the server's checks after it (`conn.readRequest`).
fn read_request(c: &mut Conn) -> Result<Request, ReqErr> {
    let r = read_request_inner(c);
    if r.is_err() && c.hit_read_limit() {
        return Err(ReqErr::TooLarge);
    }
    let req = r?;
    if !(req.proto_major == 1 || req.proto_major == 2 && req.proto_minor == 0 && req.method == "PRI" && req.request_uri == b"*") {
        return Err(ReqErr::Status(505, "unsupported protocol version"));
    }
    let hosts = req.values("Host");
    let h2 = req.is_h2_upgrade();
    if req.proto_at_least(1, 1) && hosts.is_empty() && !h2 && req.method != "CONNECT" {
        return Err(ReqErr::Status(400, "missing required Host header"));
    }
    if hosts.len() == 1 && !valid_host_header(&hosts[0]) {
        return Err(ReqErr::Status(400, "malformed Host header"));
    }
    for (k, vv) in &req.header {
        if k.is_empty() || !k.bytes().all(valid_field_byte) {
            return Err(ReqErr::Status(400, "invalid header name"));
        }
        for v in vv {
            if v.iter().any(|&b| b < 0x20 && b != b'\t' || b == 0x7f) {
                return Err(ReqErr::Status(400, "invalid header value"));
            }
        }
    }
    Ok(req)
}

fn read_request_inner(c: &mut Conn) -> Result<Request, ReqErr> {
    // the first line: a read error or the end of input is nothing to answer
    let line = c.read_line().map_err(|_| ReqErr::Quiet)?;
    // after it, the end of input is an unexpected one (400); a timeout or a broken socket still nothing
    let after = |e: RErr| match e {
        RErr::Eof => ReqErr::Bad,
        _ => ReqErr::Quiet,
    };
    let mut parts = line.splitn(2, |&b| b == b' ');
    let method = parts.next().unwrap_or_default();
    let Some(rest) = parts.next() else { return Err(ReqErr::Bad) };
    let Some(sp) = rest.iter().position(|&b| b == b' ') else { return Err(ReqErr::Bad) };
    let (uri, proto) = (&rest[..sp], &rest[sp + 1..]);
    if method.is_empty() || !method.iter().all(|&b| is_tchar(b)) {
        return Err(ReqErr::Bad);
    }
    let method = String::from_utf8_lossy(method).into_owned();
    let proto = String::from_utf8_lossy(proto).into_owned();
    let Some((major, minor)) = parse_version(&proto) else { return Err(ReqErr::Bad) };
    let just_authority = method == "CONNECT" && !uri.starts_with(b"/");
    let url = if just_authority {
        let mut u = gourl::parse_request_uri(&[b"http://", uri].concat()).ok_or(ReqErr::Bad)?;
        u.scheme.clear();
        u
    } else {
        gourl::parse_request_uri(uri).ok_or(ReqErr::Bad)?
    };
    let header = match read_mime_header(c) {
        Ok(h) => h,
        Err(RErr2::Read(e)) => return Err(after(e)),
        Err(RErr2::Protocol) => return Err(ReqErr::Bad),
    };
    let mut req = Request {
        method,
        request_uri: uri.to_vec(),
        proto_major: major,
        proto_minor: minor,
        proto,
        url,
        header,
        host: Vec::new(),
        content_length: 0,
        close: false,
        path_id: String::new(),
    };
    if req.values("Host").len() > 1 {
        return Err(ReqErr::Bad);
    }
    req.host = if !req.url.host.is_empty() { req.url.host.clone() } else { req.header("Host").to_vec() };
    // shouldClose
    let conn = req.values("Connection").to_vec();
    let has_close = values_contain_token(&conn, "close");
    req.close = if major < 1 {
        true
    } else if major == 1 && minor == 0 {
        has_close || !values_contain_token(&conn, "keep-alive")
    } else {
        has_close
    };
    // readTransfer
    let mut chunked = false;
    if let Some(i) = req.header.iter().position(|(k, _)| k == "Transfer-Encoding") {
        let (_, raw) = req.header.remove(i);
        if req.proto_at_least(1, 1) {
            if raw.len() != 1 || !raw[0].eq_ignore_ascii_case(b"chunked") {
                return Err(ReqErr::UnsupportedTe);
            }
            chunked = true;
        }
    }
    let cls = req.values("Content-Length").to_vec();
    if cls.len() > 1 {
        let first = trim_ascii_space(&cls[0]);
        if cls[1..].iter().any(|v| trim_ascii_space(v) != first) {
            return Err(ReqErr::Bad);
        }
    }
    let mut n: i64 = 0;
    if let Some(cl) = cls.first() {
        let cl = trim_ascii_space(cl);
        if cl.is_empty() || !cl.iter().all(u8::is_ascii_digit) {
            return Err(ReqErr::Bad);
        }
        n = std::str::from_utf8(cl).ok().and_then(|s| s.parse::<u64>().ok()).filter(|&v| v < 1 << 63).ok_or(ReqErr::Bad)? as i64;
    }
    if chunked {
        req.header.retain(|(k, _)| k != "Content-Length");
        req.content_length = -1;
    } else {
        req.content_length = n;
    }
    // fixTrailer
    if chunked {
        if let Some(i) = req.header.iter().position(|(k, _)| k == "Trailer") {
            let (_, vv) = req.header.remove(i);
            for v in vv {
                for name in v.split(|&b| b == b',') {
                    let name = trim_ascii_space(name);
                    if name.is_empty() {
                        continue;
                    }
                    if matches!(canonical_name(name).as_str(), "Transfer-Encoding" | "Trailer" | "Content-Length") {
                        return Err(ReqErr::Bad);
                    }
                }
            }
        }
    }
    if req.is_h2_upgrade() {
        req.close = true;
    }
    Ok(req)
}

// ---- the body ---------------------------------------------------------------------------------------------------------

enum Kind {
    None,
    Length(i64),
    /// bytes left in the current chunk (0: a chunk line is next); done when the last chunk and trailer are read
    Chunked {
        left: u64,
        started: bool,
        /// Go's `excess`: the bytes spent on chunk lines beyond what the data read so far allows
        excess: i64,
    },
}

/// A request's body (Go's `body`, with `doEarlyClose`).
struct Body {
    kind: Kind,
    saw_eof: bool,
    closed: bool,
    early_close: bool,
    /// the request asked for the connection to close (Go's `closing`)
    closing: bool,
    failed: bool,
}

#[derive(Debug, PartialEq)]
pub enum BodyErr {
    /// more than the handler's limit (Go's `MaxBytesError`)
    TooLarge,
    /// cut short, too slow, badly chunked
    Broken,
}

impl Body {
    fn remains(&self) -> bool {
        !matches!(self.kind, Kind::None) && !self.saw_eof
    }

    /// Up to `max` bytes; empty at the end of the body.
    fn read(&mut self, c: &mut Conn, max: usize) -> Result<Vec<u8>, BodyErr> {
        if self.saw_eof || self.failed {
            return if self.failed { Err(BodyErr::Broken) } else { Ok(Vec::new()) };
        }
        let r = self.read_inner(c, max);
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    fn read_inner(&mut self, c: &mut Conn, max: usize) -> Result<Vec<u8>, BodyErr> {
        match &mut self.kind {
            Kind::None => {
                self.saw_eof = true;
                Ok(Vec::new())
            }
            Kind::Length(left) => {
                if *left == 0 {
                    self.saw_eof = true;
                    return Ok(Vec::new());
                }
                let b = c.read_some(max.min(*left as usize)).map_err(|_| BodyErr::Broken)?;
                if b.is_empty() {
                    return Err(BodyErr::Broken);
                }
                *left -= b.len() as i64;
                if *left == 0 {
                    self.saw_eof = true;
                }
                Ok(b)
            }
            Kind::Chunked { left, started, excess } => {
                if *left == 0 {
                    if *started {
                        // the CRLF after a chunk's data
                        let mut two = [0u8; 2];
                        for b in &mut two {
                            *b = c.read_byte().map_err(|_| BodyErr::Broken)?;
                        }
                        if &two != b"\r\n" {
                            return Err(BodyErr::Broken);
                        }
                    }
                    *started = true;
                    // Go's beginChunk: the line, spaces and tabs at its end dropped, then an extension; what is left is
                    // the size, hexadecimal digits only (16 at most)
                    let line = c.read_chunk_line().map_err(|_| BodyErr::Broken)?;
                    let mut size = line.as_slice();
                    while let [rest @ .., b' ' | b'\t'] = size {
                        size = rest;
                    }
                    let size = size.split(|&b| b == b';').next().unwrap_or_default();
                    if size.is_empty() || size.len() > 16 || !size.iter().all(u8::is_ascii_hexdigit) {
                        return Err(BodyErr::Broken);
                    }
                    let n = u64::from_str_radix(std::str::from_utf8(size).unwrap_or("x"), 16).map_err(|_| BodyErr::Broken)?;
                    // a sender may not spend the body on chunk lines (long extensions around single bytes)
                    *excess = (*excess + line.len() as i64 + 2 - 16 - 2 * (n.min(i64::MAX as u64 / 4) as i64)).max(0);
                    if n != 0 && *excess > MAX_CHUNK_EXCESS {
                        return Err(BodyErr::Broken);
                    }
                    if n == 0 {
                        read_trailer(c).map_err(|_| BodyErr::Broken)?;
                        self.saw_eof = true;
                        return Ok(Vec::new());
                    }
                    *left = n;
                }
                let b = c.read_some(max.min((*left).min(usize::MAX as u64) as usize)).map_err(|_| BodyErr::Broken)?;
                if b.is_empty() {
                    return Err(BodyErr::Broken);
                }
                *left -= b.len() as u64;
                Ok(b)
            }
        }
    }

    /// Go's `MaxBytesReader` and `io.ReadAll`: the whole body, or `TooLarge` once it holds more than `max` bytes.
    fn read_all(&mut self, c: &mut Conn, max: usize) -> Result<Vec<u8>, BodyErr> {
        let mut out = Vec::new();
        loop {
            let room = max + 1 - out.len();
            let b = self.read(c, room.min(64 << 10))?;
            if b.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&b);
            if out.len() > max {
                return Err(BodyErr::TooLarge);
            }
        }
    }

    /// The unread part Go weighs (a Length body's bytes left; -1 for chunked).
    fn unread(&self) -> i64 {
        match self.kind {
            Kind::Length(n) => n,
            _ => -1,
        }
    }

    /// Go's `body.Close` with `doEarlyClose`: the unread part drained up to 256 KiB to keep the connection. A body that
    /// is too long for that, or that cannot be read to its end (cut short, too slow, badly chunked), closes the connection
    /// after the answer: what is left on the wire must never be read as a next request. As Go's `CopyN` of one byte more
    /// than the limit: a body whose unread part is exactly the limit ends within it and keeps the connection, so the read
    /// goes on until the end of the body is seen or one byte past the limit has come.
    fn close(&mut self, c: &mut Conn) {
        if self.closed {
            return;
        }
        self.closed = true;
        let chunked = matches!(self.kind, Kind::Chunked { .. });
        if self.saw_eof || matches!(self.kind, Kind::None) || !chunked && self.closing {
            return;
        }
        if self.failed {
            self.early_close = true;
            return;
        }
        if let Kind::Length(n) = self.kind {
            if n > MAX_POST_HANDLER_READ {
                self.early_close = true;
                return;
            }
        }
        let mut n: i64 = 0;
        while n <= MAX_POST_HANDLER_READ {
            match self.read(c, (MAX_POST_HANDLER_READ + 1 - n) as usize) {
                Ok(b) if b.is_empty() => return,
                Ok(b) => n += b.len() as i64,
                Err(_) => break,
            }
        }
        self.early_close = true;
    }
}

/// Go's `body.readTrailer`: the blank line after the last chunk, or trailer lines that are already buffered.
fn read_trailer(c: &mut Conn) -> Result<(), ()> {
    match c.peek(2) {
        Ok(b) if b == b"\r\n" => {
            c.pos += 2;
            return Ok(());
        }
        Ok(_) => {}
        Err(_) => return Err(()),
    }
    if !c.buffered().windows(4).any(|w| w == b"\r\n\r\n") {
        return Err(());
    }
    loop {
        let line = c.read_line().map_err(|_| ())?;
        if line.is_empty() {
            return Ok(());
        }
        if !line.contains(&b':') {
            return Err(());
        }
    }
}

// ---- the exchange a handler sees --------------------------------------------------------------------------------------

/// An answer: status, the header (canonical names, Go's map), the body written in one piece.
pub struct Response {
    pub status: u16,
    pub header: BTreeMap<String, Vec<String>>,
    pub body: Vec<u8>,
    /// the body was written with `io.WriteString`: through the 2 KiB buffer, so a chunked body goes out in 2 KiB chunks
    /// (a plain `Write` of a long body is one chunk)
    pub buffered: bool,
}

impl Response {
    pub fn new(status: u16) -> Response {
        Response { status, header: BTreeMap::new(), body: Vec::new(), buffered: false }
    }

    pub fn set(&mut self, k: &str, v: &str) {
        self.header.insert(k.to_owned(), vec![v.to_owned()]);
    }

    /// Go's `Header().Get` of a canonical name.
    pub fn get(&self, k: &str) -> &str {
        self.header.get(k).and_then(|v| v.first()).map(String::as_str).unwrap_or("")
    }
}

/// One request being served: what the handler reads, and what Go's response writer keeps.
pub struct Exchange<'a> {
    pub req: Request,
    conn: &'a mut Conn,
    body: Body,
    /// `Expect: 100-continue` honoured (Go's ecReader): the 100 is written at the first read of the body
    expect_continue: bool,
    wrote_continue: bool,
    close_after: bool,
    limit_hit: bool,
    /// the connection's entry: its state while it waits for the body, and the server shutting down (Go's
    /// `doKeepAlives` false)
    tracker: &'a Tracker,
    id: usize,
    /// an answer whose head was written by [`Exchange::begin_stream`]
    stream: Option<Streamed>,
}

/// What a streamed answer's head decided.
struct Streamed {
    chunking: bool,
    close_after: bool,
    eat: bool,
    wrote: bool,
}

impl Exchange<'_> {
    /// The body, at most `max` bytes (Go's `io.ReadAll(http.MaxBytesReader(w, r.Body, max))`). Past the limit the
    /// connection closes after the answer, which says `Connection: close` after its length (Go 1.27.4's
    /// `requestTooLarge`; 1.27.3 put the header first, into the handler's own).
    pub fn read_body(&mut self, max: usize) -> Result<Vec<u8>, BodyErr> {
        if self.expect_continue && !self.wrote_continue && self.body.remains() {
            self.wrote_continue = true;
            let _ = self.conn.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
        // while it waits for the body the connection is in no request yet: one whose body never comes can be closed to
        // make room ([`Tracker::make_room`]), and then what was read of it is not served
        let waits = self.body.remains();
        if waits && !self.tracker.set(self.id, State::Body) {
            return Err(BodyErr::Broken);
        }
        let mut r = self.body.read_all(self.conn, max);
        if waits && !self.tracker.set(self.id, State::Active) {
            r = Err(BodyErr::Broken);
        }
        if r == Err(BodyErr::TooLarge) {
            self.close_after = true;
            self.limit_hit = true;
        }
        r
    }

    /// The body closed ([`Body::close`]): what is left of it drained, during which the connection waits for its client
    /// as it does for a body the handler reads.
    fn close_body(&mut self) {
        let waits = !self.body.closed && self.body.remains() && self.tracker.set(self.id, State::Body);
        self.body.close(self.conn);
        if waits {
            self.tracker.set(self.id, State::Active);
        }
    }

    /// Go's `ResponseController.SetReadDeadline`.
    pub fn set_read_deadline(&mut self, d: Option<Instant>) {
        self.conn.deadline = d;
    }

    /// Go's `WriteHeader` then `Flush` with nothing written yet: the head is written at once (no length: chunked for
    /// HTTP/1.1, else the connection closes after the body); the body follows with [`Exchange::stream_write`]. The
    /// handler's own returned answer is then ignored, and the end of the body is written when it returns.
    pub fn begin_stream(&mut self, resp: &Response) {
        let h = head(self, resp, &[], false);
        let wrote = self.conn.write_all(&h.bytes);
        self.stream = Some(Streamed { chunking: h.chunking, close_after: h.close_after, eat: h.is_head || !h.body_allowed, wrote });
    }

    /// Go's `Write` then `Flush` on a streamed answer: one chunk (or the bytes as they are without chunking). False once
    /// the connection is broken.
    pub fn stream_write(&mut self, b: &[u8]) -> bool {
        let Some(st) = self.stream.as_mut() else { return false };
        if st.eat || b.is_empty() {
            return st.wrote;
        }
        let ok = if st.chunking {
            let mut out = format!("{:x}\r\n", b.len()).into_bytes();
            out.extend_from_slice(b);
            out.extend_from_slice(b"\r\n");
            self.conn.write_all(&out)
        } else {
            self.conn.write_all(b)
        };
        st.wrote &= ok;
        st.wrote
    }

    /// While a turn runs: whether the client hung up (Go's background read after the body: the end of input, or an
    /// error, cancels the request's context; a byte of a next request ends the watch). Some(true): hung up;
    /// Some(false): data came, stop asking; None: nothing yet.
    pub fn peer_gone(&self) -> Option<bool> {
        let fd = std::os::fd::AsRawFd::as_raw_fd(&*self.conn.stream);
        let mut b = [0u8; 1];
        // SAFETY: a non-blocking peek of one byte into a local buffer on our own socket.
        let n = unsafe { libc::recv(fd, b.as_mut_ptr().cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        if n == 0 {
            return Some(true);
        }
        if n > 0 {
            return Some(false);
        }
        let e = std::io::Error::last_os_error();
        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
            None
        } else {
            Some(true)
        }
    }
}

/// What the server's handler is.
pub type Handler = dyn Fn(&mut Exchange) -> Response + Send + Sync;

// ---- the server -------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// accepted, the head of its first request not yet read
    New,
    /// in a request: its head is read, its handler runs or its answer is written
    Active,
    /// waits for its next request, of which nothing has come
    Idle,
    /// Not Go's (which leaves such a connection idle): the head of a later request has begun to arrive
    Head,
    /// Not Go's (which leaves such a connection active): its last answer is written and it waits a moment before it
    /// closes (`close_write_and_wait`)
    Closing,
    /// Not Go's (which leaves such a connection active): in a request, but waiting for its body, which the handler
    /// reads or what is left of it is drained after the answer
    Body,
}

/// A connection in the [`Tracker`]: its socket (the connection's own descriptor, shared), its state and since when.
type Entry = (Arc<TcpStream>, State, Instant);

/// The connections being served, for a shutdown (Go's `activeConn`), and how many threads serve one.
#[derive(Default)]
pub struct Tracker {
    next: AtomicUsize,
    conns: Mutex<BTreeMap<usize, Entry>>,
    /// the connection threads running (at most [`MAX_CONNS`])
    live: AtomicUsize,
    pub shutting_down: AtomicBool,
}

/// A connection's entry in the [`Tracker`], made by the accept loop before the connection's thread starts (so a thread
/// that is slow to start, or never does, holds no place that cannot be taken back) and taken out when the thread ends,
/// also by a handler's panic (the socket then closes with the thread, as Go's `conn.serve` closes it after recovering),
/// or when it cannot start.
struct Tracked(Arc<Tracker>, usize);

impl Drop for Tracked {
    fn drop(&mut self) {
        self.0.conns.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.1);
    }
}

/// One of the [`MAX_CONNS`] places, given back when the connection's thread ends, however it ends (or never starts).
struct Place(Arc<Tracker>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Tracker {
    /// The connection's new state; false when it is no longer listed: it was closed to make room
    /// ([`Tracker::make_room`]) or for a shutdown, and whatever its thread has read since must not be served.
    fn set(&self, id: usize, st: State) -> bool {
        match self.conns.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&id) {
            Some(e) => {
                e.1 = st;
                e.2 = Instant::now();
                true
            }
            None => false,
        }
    }

    /// A new connection's entry ([`Tracked`]), not yet in a request.
    fn register(self: &Arc<Self>, stream: Arc<TcpStream>) -> Tracked {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.conns.lock().unwrap_or_else(|p| p.into_inner()).insert(id, (stream, State::New, Instant::now()));
        Tracked(self.clone(), id)
    }

    fn listed(&self, id: usize) -> bool {
        self.conns.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&id)
    }

    /// Go's `closeIdleConns`: idle connections closed, and new ones older than 5 s; true when none is left.
    pub fn close_idle(&self) -> bool {
        let mut m = self.conns.lock().unwrap_or_else(|p| p.into_inner());
        let mut quiescent = true;
        for (s, st, since) in m.values() {
            match st {
                State::Idle | State::Head => {
                    let _ = s.shutdown(Shutdown::Both);
                }
                State::New if since.elapsed() > Duration::from_secs(5) => {
                    let _ = s.shutdown(Shutdown::Both);
                }
                _ => quiescent = false,
            }
        }
        m.retain(|_, (_, st, _)| !matches!(st, State::Idle | State::Head));
        quiescent && m.is_empty()
    }

    /// Not Go's (it has no limit to make room under): one connection that is in no request is closed, so its thread
    /// ends and gives its place back; false when every connection is in a request. First one whose answer is written
    /// and that only waits to close (a request that ends that way costs a client nothing, and each held its place for
    /// the half second of that wait). Then the one that has waited longest for its next request: a client that keeps
    /// idle keep-alive connections open (each may wait [`Settings::idle_timeout`], and a new one costs it nothing)
    /// cannot hold every place. When none waits, the one that has taken longest over a head (a connection that has
    /// sent nothing yet, or a head begun and not ended, may take [`Settings::read_header_timeout`]) or over a body (a
    /// head that announced one that does not come may take the handler's read deadline): silent connections cannot
    /// hold every place either, and a caller that sends its request at once has it under way long before it is the
    /// oldest of them. A connection in a request (its head and body read, its answer not yet written) is never closed
    /// here. The entry leaves the list, so the connection is not picked a second time and its thread,
    /// should it have read a head in that moment, serves nothing ([`Tracker::set`]): the client finds the connection
    /// closed with no answer, as when the idle timeout closes it, and may ask again.
    fn make_room(&self) -> bool {
        let mut m = self.conns.lock().unwrap_or_else(|p| p.into_inner());
        let oldest = |of: &[State]| m.iter().filter(|(_, e)| of.contains(&e.1)).min_by_key(|(_, e)| e.2).map(|(id, _)| *id);
        let pick = oldest(&[State::Closing]).or_else(|| oldest(&[State::Idle])).or_else(|| oldest(&[State::New, State::Head, State::Body]));
        let Some(id) = pick else {
            return false;
        };
        if let Some((s, _, _)) = m.remove(&id) {
            let _ = s.shutdown(Shutdown::Both);
        }
        true
    }

    /// Whether a new connection has a place, making room when all are taken ([`Tracker::make_room`]). Only the
    /// accept loop takes places, so one that is free here stays free until it takes it.
    fn has_place(&self, max: usize) -> bool {
        let full = || self.live.load(Ordering::SeqCst) >= max;
        if !full() {
            return true;
        }
        if !self.make_room() {
            return false;
        }
        let until = Instant::now() + MAKE_ROOM_WAIT;
        while full() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        !full()
    }
}

/// The server's settings (Go's `http.Server` fields the service sets).
pub struct Settings {
    pub read_header_timeout: Duration,
    pub idle_timeout: Duration,
    /// How long the client may take to accept one write of an answer (the whole of an answer written in one piece, or
    /// one piece of a streamed one). Not Go's: a thread per connection must not wait for good on a client that never
    /// reads.
    pub write_timeout: Duration,
}

/// Serves one connection, listed as `id` ([`Tracker::register`]), until it ends (Go's `conn.serve`).
fn serve_conn(stream: Arc<TcpStream>, id: usize, settings: &Settings, handler: &Handler, tracker: &Tracker) {
    if !tracker.listed(id) {
        // closed to make room before its thread started
        return;
    }
    let mut c = Conn {
        stream,
        buf: Vec::new(),
        pos: 0,
        remain: INITIAL_READ_LIMIT,
        deadline: None,
        write_timeout: settings.write_timeout,
        eof: false,
    };
    serve_loop(&mut c, settings, handler, tracker, id);
}

/// Go's `closeWriteAndWait`: the writing side closed, then a wait before the connection closes, so that an answer the
/// client has not read yet is not lost to a reset. Not Go's: the wait ends early when the connection's place is needed
/// ([`Tracker::make_room`]).
fn close_write_and_wait(c: &mut Conn, tracker: &Tracker, id: usize) {
    let _ = (&*c.stream).flush();
    let _ = c.stream.shutdown(Shutdown::Write);
    if !tracker.set(id, State::Closing) {
        return;
    }
    let until = Instant::now() + RST_AVOIDANCE;
    while tracker.listed(id) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(5)));
    }
}

fn serve_loop(c: &mut Conn, settings: &Settings, handler: &Handler, tracker: &Tracker, id: usize) {
    const ERR_HEADERS: &str = "\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n";
    let mut last_method = String::new();
    let mut first = true;
    loop {
        // readRequest: the header's deadline, the read limit, an old client's CR/LF after a POST
        c.deadline = Some(Instant::now() + settings.read_header_timeout);
        c.remain = INITIAL_READ_LIMIT;
        if last_method == "POST" {
            let skip = match c.peek(4) {
                Ok(b) => b.iter().take_while(|&&x| x == b'\r' || x == b'\n').count(),
                Err((_, n)) => c.buffered()[..n].iter().take_while(|&&x| x == b'\r' || x == b'\n').count(),
            };
            c.pos += skip;
        }
        let r = read_request(c);
        if (!first || !c.buffered().is_empty() || c.remain != INITIAL_READ_LIMIT) && !tracker.set(id, State::Active) {
            // closed to make room, or for a shutdown, while the head was read: nothing of it is served
            return;
        }
        first = false;
        if tracker.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let req = match r {
            Ok(r) => r,
            Err(ReqErr::Quiet) => return,
            Err(ReqErr::TooLarge) => {
                const E: &str = "431 Request Header Fields Too Large";
                c.write_all(format!("HTTP/1.1 {E}{ERR_HEADERS}{E}").as_bytes());
                close_write_and_wait(c, tracker, id);
                return;
            }
            Err(ReqErr::UnsupportedTe) => {
                c.write_all(format!("HTTP/1.1 501 Not Implemented{ERR_HEADERS}Unsupported transfer encoding").as_bytes());
                return;
            }
            Err(ReqErr::Status(code, text)) => {
                let s = format!("{code} {}: {text}", status_text(code));
                c.write_all(format!("HTTP/1.1 {s}{ERR_HEADERS}{s}").as_bytes());
                return;
            }
            Err(ReqErr::Bad) => {
                c.write_all(format!("HTTP/1.1 400 Bad Request{ERR_HEADERS}400 Bad Request").as_bytes());
                return;
            }
        };
        last_method = req.method.clone();
        c.remain = i64::MAX;
        c.deadline = None;
        let kind = if req.content_length == -1 {
            Kind::Chunked { left: 0, started: false, excess: 0 }
        } else if req.content_length > 0 {
            Kind::Length(req.content_length)
        } else {
            Kind::None
        };
        let body = Body { kind, saw_eof: false, closed: false, early_close: false, closing: req.close, failed: false };
        let expects = has_token(req.header("Expect"), "100-continue");
        let mut ex = Exchange {
            expect_continue: expects && req.proto_at_least(1, 1) && req.content_length != 0,
            close_after: req.is_h2_upgrade(),
            req,
            conn: c,
            body,
            wrote_continue: false,
            limit_hit: false,
            tracker,
            id,
            stream: None,
        };
        if !expects && !ex.req.header("Expect").is_empty() {
            // Go's sendExpectationFailed, but with the body left unread: no handler ran, so no deadline is set, and Go's
            // drain would hold this thread for as long as the client stalls. The answer says the connection closes; the
            // close waits as after any unread body, so a body already sent does not turn the 417 into a reset.
            let mut resp = Response::new(417);
            resp.set("Connection", "close");
            ex.body.closed = true;
            finish(&mut ex, resp);
            close_write_and_wait(ex.conn, tracker, id);
            return;
        }
        let resp = handler(&mut ex);
        let reuse = finish(&mut ex, resp);
        if !reuse {
            if ex.limit_hit || ex.body.early_close {
                close_write_and_wait(ex.conn, tracker, id);
            }
            return;
        }
        tracker.set(id, State::Idle);
        if tracker.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        // wait for the next request, at most the idle timeout
        c.deadline = Some(Instant::now() + settings.idle_timeout);
        if c.peek(4).is_err() || !tracker.set(id, State::Head) {
            return;
        }
    }
}

/// The head of an answer as Go's `chunkWriter.writeHeader` writes it, and what it decided.
struct Head {
    bytes: Vec<u8>,
    chunking: bool,
    close_after: bool,
    content_length: i64,
    body_allowed: bool,
    is_head: bool,
}

/// Go's `chunkWriter.writeHeader` for an answer whose first bytes are `p` (`handler_done`: the handler returned with no
/// more than these; else the head goes out before the body is known).
fn head(ex: &mut Exchange, resp: &Response, p: &[u8], handler_done: bool) -> Head {
    let keep_alives = !ex.tracker.shutting_down.load(Ordering::SeqCst);
    let req = &ex.req;
    let is_head = req.method == "HEAD";
    let is_connect = req.method == "CONNECT";
    let status = resp.status;
    let body_allowed = !(100..200).contains(&status) && status != 204 && status != 304;
    let mut header = resp.header.clone();
    let get = |h: &BTreeMap<String, Vec<String>>, k: &str| h.get(k).and_then(|v| v.first()).cloned().unwrap_or_default();
    // WriteHeader: an explicit Content-Length
    let mut content_length: i64 = -1;
    let cl = get(&header, "Content-Length");
    if !cl.is_empty() {
        match cl.parse::<i64>() {
            Ok(v) if v >= 0 => content_length = v,
            _ => {
                header.remove("Content-Length");
            }
        }
    }
    let wants10 = req.proto_major == 1 && req.proto_minor == 0 && has_token(req.header("Connection"), "keep-alive");
    let wants_close = req.close || has_token(req.header("Connection"), "close");
    let mut close_after = ex.close_after;
    let mut x_cl: Option<usize> = None;
    let mut x_conn = String::new();
    let mut x_te = String::new();
    if handler_done && body_allowed && !header.contains_key("Content-Length") && (!is_head || !p.is_empty()) {
        content_length = p.len() as i64;
        x_cl = Some(p.len());
    }
    if wants10 && keep_alives {
        let sent = !get(&header, "Content-Length").is_empty();
        if sent && get(&header, "Connection") == "keep-alive" {
            close_after = false;
        }
    }
    let has_cl = content_length != -1;
    if wants10 && (is_head || has_cl || !body_allowed) {
        if !header.contains_key("Connection") {
            x_conn = "keep-alive".into();
        }
    } else if !req.proto_at_least(1, 1) || wants_close {
        close_after = true;
    }
    if get(&header, "Connection") == "close" || !keep_alives {
        close_after = true;
    }
    if ex.expect_continue && ex.body.remains() {
        close_after = true;
    }
    if is_connect {
        close_after = true;
    }
    if req.content_length != 0 && !matches!(ex.body.kind, Kind::None) && !close_after {
        let mut too_big = false;
        if ex.body.closed {
            if !ex.body.saw_eof {
                close_after = true;
            }
        } else if ex.body.unread() >= MAX_POST_HANDLER_READ {
            too_big = true;
        } else {
            ex.close_body();
            if ex.body.early_close {
                close_after = true;
            }
        }
        if too_big {
            close_after = true;
            ex.limit_hit = true;
            header.remove("Connection");
            x_conn = "close".into();
        }
    }
    let req = &ex.req;
    let mut chunking = false;
    if is_head || !body_allowed || status == 204 || has_cl {
        header.remove("Transfer-Encoding");
    } else if req.proto_at_least(1, 1) {
        chunking = true;
        x_te = "chunked".into();
    } else {
        close_after = true;
        header.remove("Transfer-Encoding");
    }
    if chunking {
        header.remove("Content-Length");
    }
    let conn_close_given = has_token(get(&header, "Connection").as_bytes(), "close");
    if close_after && (!keep_alives || !conn_close_given) {
        header.remove("Connection");
        x_conn = if req.proto_at_least(1, 1) { "close".into() } else { String::new() };
    }
    let mut out = Vec::with_capacity(256 + p.len());
    out.extend_from_slice(if req.proto_at_least(1, 1) { b"HTTP/1.1 " } else { b"HTTP/1.0 " });
    match status_text(status) {
        "" => out.extend_from_slice(format!("{status:03} status code {status}\r\n").as_bytes()),
        t => out.extend_from_slice(format!("{status} {t}\r\n").as_bytes()),
    }
    for (k, vv) in &header {
        for v in vv {
            out.extend_from_slice(format!("{k}: {}\r\n", v.replace(['\r', '\n'], " ").trim()).as_bytes());
        }
    }
    if !header.contains_key("Date") {
        out.extend_from_slice(format!("Date: {}\r\n", http_date(std::time::SystemTime::now())).as_bytes());
    }
    if let Some(n) = x_cl {
        out.extend_from_slice(format!("Content-Length: {n}\r\n").as_bytes());
    }
    for (k, v) in [("Connection", &x_conn), ("Transfer-Encoding", &x_te)] {
        if !v.is_empty() {
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
    }
    out.extend_from_slice(b"\r\n");
    Head { bytes: out, chunking, close_after, content_length, body_allowed, is_head }
}

/// Writes the answer as Go's `chunkWriter.writeHeader`, `Write` and `finishRequest` do (a streamed answer only gets its
/// end); whether the connection may serve another request (Go's `shouldReuseConnection`).
fn finish(ex: &mut Exchange, resp: Response) -> bool {
    if let Some(st) = ex.stream.take() {
        let mut wrote = st.wrote;
        if st.chunking && !st.eat && wrote {
            wrote = ex.conn.write_all(b"0\r\n\r\n");
        }
        ex.close_body();
        ex.close_after = st.close_after;
        return !st.close_after && wrote && !ex.body.early_close;
    }
    let p = &resp.body;
    let h = head(ex, &resp, p, p.len() <= BUFFER_BEFORE_CHUNKING);
    let mut out = h.bytes;
    let mut written = 0usize;
    if !h.is_head && h.body_allowed && !p.is_empty() {
        written = p.len();
        if h.chunking {
            let size = if resp.buffered { BUFFER_BEFORE_CHUNKING } else { p.len() };
            for c in p.chunks(size) {
                out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
                out.extend_from_slice(c);
                out.extend_from_slice(b"\r\n");
            }
        } else {
            out.extend_from_slice(p);
        }
    }
    if h.chunking {
        out.extend_from_slice(b"0\r\n\r\n");
    }
    let wrote = ex.conn.write_all(&out);
    // finishRequest: the body closed (drained up to 256 KiB, with the connection's read deadline)
    ex.close_body();
    ex.close_after = h.close_after;
    if h.close_after || !wrote {
        return false;
    }
    if !h.is_head && h.content_length != -1 && h.body_allowed && h.content_length != written as i64 {
        return false;
    }
    !ex.body.early_close
}

/// Go's `http.TimeFormat` of a time: "Mon, 02 Jan 2006 15:04:05 GMT".
pub fn http_date(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    format!("{wd}, {d:02} {mon} {y:04} {h:02}:{mi:02}:{s:02} GMT")
}

/// Go's `Serve` after a failed accept: 5 ms, then twice the last pause, at most 1 s.
fn accept_pause(last: Duration) -> Duration {
    if last.is_zero() {
        Duration::from_millis(5)
    } else {
        (last * 2).min(Duration::from_secs(1))
    }
}

/// Accepts connections on `listener` until the tracker is shutting down, each served on a thread of its own (at most
/// [`MAX_CONNS`]: with all places taken, a new connection gets the place of one that is in no request
/// ([`Tracker::make_room`]), and is closed when there is none). A failed accept (no descriptor left) is tried again after a pause, as
/// Go's `Serve` does: tried at once, it would fail again at once and take a whole core for as long as the descriptors
/// are held.
pub fn accept_loop(listener: std::net::TcpListener, settings: Arc<Settings>, handler: Arc<Handler>, tracker: Arc<Tracker>) {
    accept_up_to(MAX_CONNS, listener, settings, handler, tracker, &|serve| {
        // a thread that cannot start drops the closure, and with it the place, the entry and the connection
        let _ = std::thread::Builder::new().name("conn".into()).stack_size(CONN_STACK).spawn(serve);
    });
}

/// A connection's thread started (`serve`: what it runs).
type Start = dyn Fn(Box<dyn FnOnce() + Send>);

/// [`accept_loop`] with at most `max` connections at once, their threads started by `start`.
fn accept_up_to(
    max: usize,
    listener: std::net::TcpListener,
    settings: Arc<Settings>,
    handler: Arc<Handler>,
    tracker: Arc<Tracker>,
    start: &Start,
) {
    let mut pause = Duration::ZERO;
    for conn in listener.incoming() {
        if tracker.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = conn else {
            pause = accept_pause(pause);
            std::thread::sleep(pause);
            if tracker.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            continue;
        };
        pause = Duration::ZERO;
        if !tracker.has_place(max) {
            drop(stream);
            continue;
        }
        tracker.live.fetch_add(1, Ordering::SeqCst);
        let place = Place(tracker.clone());
        let stream = Arc::new(stream);
        // listed before its thread starts: a connection whose thread has yet to run can make room like any other
        let tracked = tracker.register(stream.clone());
        let (s, h, t) = (settings.clone(), handler.clone(), tracker.clone());
        start(Box::new(move || {
            // dropped in this order: the entry, then the place
            let _place = place;
            let tracked = tracked;
            serve_conn(stream, tracked.1, &s, &*h, &t);
        }));
    }
}

// ---- the mux ------------------------------------------------------------------------------------------------------------

/// Go's `cleanPath`: path.Clean with the trailing slash kept.
pub fn clean_path(p: &[u8]) -> Vec<u8> {
    if p.is_empty() {
        return b"/".to_vec();
    }
    let p2 = if p[0] != b'/' { [b"/", p].concat() } else { p.to_vec() };
    let mut np = crate::gopath::clean(&p2);
    if p2.last() == Some(&b'/') && np != b"/" {
        np.push(b'/');
    }
    np
}

/// One segment unescaped (Go's `pathUnescape`: the segment as it is when it does not unescape).
fn path_unescape(s: &[u8]) -> Vec<u8> {
    gourl::unescape(s, gourl::Mode::Path).unwrap_or_else(|| s.to_vec())
}

/// Go's routing-tree segments of an escaped path: each unescaped, a trailing slash as a segment "/" of its own.
pub fn segments(path: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = path;
    while !rest.is_empty() {
        if rest == b"/" {
            out.push(b"/".to_vec());
            break;
        }
        let r = &rest[1..];
        let i = r.iter().position(|&b| b == b'/').unwrap_or(r.len());
        out.push(path_unescape(&r[..i]));
        rest = &r[i..];
    }
    out
}

/// What the service's mux picks (Go's `ServeMux.findHandler` for its five patterns).
#[derive(Debug, PartialEq)]
pub enum Route {
    Healthz,
    Create,
    Chat(String),
    Evict(String),
    /// the "/" pattern
    CatchAll,
    /// a redirect to a cleaned path (307), the Location before Redirect's own cleaning
    Redirect(String),
    /// Go's NotFoundHandler: no pattern matched (only a CONNECT without a path reaches it)
    NotFound,
    /// RequestURI "*": 400 with Connection: close
    Star,
}

/// The route for a request.
pub fn route(req: &Request) -> Route {
    if req.request_uri == b"*" {
        return Route::Star;
    }
    let escaped = req.url.escaped_path().into_bytes();
    let path = if req.method == "CONNECT" {
        escaped.clone()
    } else {
        let clean = clean_path(&escaped);
        if clean != escaped {
            let mut to = String::from_utf8_lossy(&clean).into_owned();
            if !req.url.raw_query.is_empty() {
                to.push('?');
                to.push_str(&String::from_utf8_lossy(&req.url.raw_query));
            }
            return Route::Redirect(to);
        }
        clean
    };
    if path.is_empty() {
        return Route::NotFound;
    }
    let segs = segments(&path);
    let s: Vec<&[u8]> = segs.iter().map(|x| x.as_slice()).collect();
    let m = req.method.as_str();
    let wild = |x: &[u8]| x != b"/";
    match s.as_slice() {
        [b"healthz"] if m == "GET" || m == "HEAD" => Route::Healthz,
        [b"v1", b"sessions"] if m == "POST" => Route::Create,
        [b"v1", b"sessions", id, b"chat"] if m == "POST" && wild(id) => Route::Chat(String::from_utf8_lossy(id).into_owned()),
        [b"v1", b"sessions", id] if m == "DELETE" && wild(id) => Route::Evict(String::from_utf8_lossy(id).into_owned()),
        _ => Route::CatchAll,
    }
}

/// Go's `http.Redirect(w, r, to, 307)` for a path the mux cleaned.
pub fn redirect(req: &Request, to: &str) -> Response {
    let (path, query) = match to.find('?') {
        Some(i) => (&to[..i], &to[i..]),
        None => (to, ""),
    };
    let mut url = String::from_utf8_lossy(&crate::gopath::clean(path.as_bytes())).into_owned();
    if path.ends_with('/') && !url.ends_with('/') {
        url.push('/');
    }
    url.push_str(query);
    let mut r = Response::new(307);
    let mut loc = String::new();
    for c in url.bytes() {
        if c >= 0x80 {
            loc.push_str(&format!("%{c:02x}"));
        } else {
            loc.push(c as char);
        }
    }
    r.set("Location", &loc);
    if req.method == "GET" || req.method == "HEAD" {
        r.set("Content-Type", "text/html; charset=utf-8");
    }
    if req.method == "GET" {
        let esc = url.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;");
        r.body = format!("<a href=\"{esc}\">Temporary Redirect</a>.\n\n").into_bytes();
    }
    r
}

/// Go's `http.Error(w, "404 page not found", 404)` (NotFoundHandler).
pub fn not_found_text() -> Response {
    let mut r = Response::new(404);
    r.set("Content-Type", "text/plain; charset=utf-8");
    r.set("X-Content-Type-Options", "nosniff");
    r.body = b"404 page not found\n".to_vec();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_and_paths() {
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_762_000_000);
        assert_eq!(http_date(t), "Sat, 01 Nov 2025 12:26:40 GMT");
        assert_eq!(clean_path(b"/v1/../healthz"), b"/healthz");
        assert_eq!(clean_path(b"/a/b/"), b"/a/b/");
        assert_eq!(clean_path(b""), b"/");
        assert!(has_token(b"Keep-Alive, Close", "close"));
        assert!(!has_token(b"closed", "close"));
        assert_eq!(canonical_key(b"x-api-KEY").as_deref(), Some("X-Api-Key"));
        assert_eq!(canonical_key(b"X A").as_deref(), Some("X A"));
        assert_eq!(canonical_key(b"a\x01"), None);
    }

    // ---- a real server on a loopback port the kernel picks -----------------------------------------------------------

    use std::net::{SocketAddr, TcpListener};

    /// A server with `handler` on a loopback port the kernel picks: its address and its tracker.
    fn server(handler: impl Fn(&mut Exchange) -> Response + Send + Sync + 'static) -> (SocketAddr, Arc<Tracker>) {
        server_with(Duration::from_secs(30), handler)
    }

    /// The same with a write timeout of the test's choice.
    fn server_with(
        write_timeout: Duration,
        handler: impl Fn(&mut Exchange) -> Response + Send + Sync + 'static,
    ) -> (SocketAddr, Arc<Tracker>) {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let tracker = Arc::new(Tracker::default());
        let settings =
            Arc::new(Settings { read_header_timeout: Duration::from_secs(15), idle_timeout: Duration::from_secs(120), write_timeout });
        let t = tracker.clone();
        std::thread::spawn(move || accept_loop(ln, settings, Arc::new(handler), t));
        (addr, tracker)
    }

    /// A handler that answers without reading the body, as a refusal does (no token, an unknown path): 404 for `/nope`,
    /// else 200; the paths it was asked for are kept.
    fn refusing(seen: Arc<Mutex<Vec<String>>>) -> impl Fn(&mut Exchange) -> Response + Send + Sync + 'static {
        move |ex: &mut Exchange| {
            let path = String::from_utf8_lossy(&ex.req.url.path).into_owned();
            let code = if path == "/nope" { 404 } else { 200 };
            seen.lock().unwrap().push(path);
            let mut r = Response::new(code);
            r.body = b"answered\n".to_vec();
            r
        }
    }

    /// A handler that reads the whole body: 200 with its length, or 400 with `Connection: close` (the service's answer).
    fn reading(ex: &mut Exchange) -> Response {
        match ex.read_body(8 << 20) {
            Ok(b) => {
                let mut r = Response::new(200);
                r.body = format!("{} bytes\n", b.len()).into_bytes();
                r
            }
            Err(_) => {
                let mut r = Response::new(400);
                r.set("Connection", "close");
                r
            }
        }
    }

    /// Sends `parts` one after the other (a failed write is the server having closed: not an error here), keeps its end
    /// open, and reads until the server closes or `limit` passes: what came, whether the server closed, how long it took.
    fn talk(addr: SocketAddr, parts: &[&[u8]], limit: Duration) -> (String, bool, Duration) {
        let start = Instant::now();
        let mut c = TcpStream::connect(addr).unwrap();
        for p in parts {
            if c.write_all(p).is_err() {
                break;
            }
        }
        let (got, closed) = read_to_close(&mut c, start + limit);
        (got, closed, start.elapsed())
    }

    fn read_to_close(c: &mut TcpStream, until: Instant) -> (String, bool) {
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return (String::from_utf8_lossy(&got).into_owned(), false);
            }
            c.set_read_timeout(Some(left)).unwrap();
            match c.read(&mut buf) {
                Ok(0) => return (String::from_utf8_lossy(&got).into_owned(), true),
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                // a reset: the server closed with bytes of ours unread
                Err(_) => return (String::from_utf8_lossy(&got).into_owned(), true),
            }
        }
    }

    fn answers(text: &str) -> usize {
        text.matches("HTTP/1.1 ").count()
    }

    const CHUNKED: &[u8] = b"POST /v1/sessions HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n";

    /// The reader itself: a megabyte without a newline never makes it hold more than two reads, and the limit is Go's
    /// (a line of 4096 bytes with its end is read, one byte more is refused).
    #[test]
    fn a_chunk_size_line_is_read_within_its_bound() {
        let conn = |bytes: Vec<u8>| {
            let ln = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut w = TcpStream::connect(ln.local_addr().unwrap()).unwrap();
            let (stream, _) = ln.accept().unwrap();
            std::thread::spawn(move || {
                let _ = w.write_all(&bytes);
                // kept open: the reader must not need the end of input to give up
                std::thread::sleep(Duration::from_secs(20));
            });
            let deadline = Some(Instant::now() + Duration::from_secs(10));
            Conn {
                stream: Arc::new(stream),
                buf: Vec::new(),
                pos: 0,
                remain: i64::MAX,
                deadline,
                write_timeout: Duration::from_secs(30),
                eof: false,
            }
        };
        let mut c = conn(vec![b'A'; 1 << 20]);
        assert_eq!(c.read_chunk_line(), Err(RErr::Other));
        assert!(c.buf.len() <= 2 * READ_CHUNK, "{} bytes held for a line that never ends", c.buf.len());

        let line = |n: usize| [vec![b'a'; n], b"\r\nrest".to_vec()].concat();
        assert_eq!(conn(line(4094)).read_chunk_line().map(|l| l.len()), Ok(4094));
        assert_eq!(conn(line(4095)).read_chunk_line(), Err(RErr::Other));
        let mut c = conn(b"5\r\nhello".to_vec());
        assert_eq!(c.read_chunk_line(), Ok(b"5".to_vec()));
        assert_eq!(c.buffered(), b"hello");
        // Go's line ends: `\r\n` only, and no `\r` before it
        assert_eq!(conn(b"5\nhello".to_vec()).read_chunk_line(), Err(RErr::Other));
        assert_eq!(conn(b"5\r;x\r\nhello".to_vec()).read_chunk_line(), Err(RErr::Other));
        assert_eq!(conn(b"\r\n".to_vec()).read_chunk_line(), Ok(Vec::new()));
        // the input ending before the line does is no line
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut w = TcpStream::connect(ln.local_addr().unwrap()).unwrap();
        let (stream, _) = ln.accept().unwrap();
        w.write_all(b"5").unwrap();
        drop(w);
        let mut c = Conn {
            stream: Arc::new(stream),
            buf: Vec::new(),
            pos: 0,
            remain: i64::MAX,
            deadline: None,
            write_timeout: Duration::from_secs(30),
            eof: false,
        };
        assert_eq!(c.read_chunk_line(), Err(RErr::Eof));
    }

    /// An endless chunk-size line, sent without a token (the handler refuses without reading): the answer comes and the
    /// connection closes at the line's bound, not at a deadline (this handler sets none) and not after a megabyte.
    #[test]
    fn an_endless_chunk_size_line_ends_the_connection() {
        let (addr, tracker) = server(refusing(Arc::default()));
        let (got, closed, took) = talk(addr, &[CHUNKED, &vec![b'A'; 1 << 20]], Duration::from_secs(10));
        assert!(closed, "still open after {took:?}: {got:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert!(got.starts_with("HTTP/1.1 200 OK\r\n") && got.contains("\r\nConnection: close\r\n"), "{got:?}");
        assert_eq!(answers(&got), 1, "{got:?}");
        // and the same when the handler does read the body, also after a first chunk that was fine
        let (addr2, _) = server(reading);
        for start in [&b""[..], &b"2\r\n{}\r\n"[..]] {
            let (got, closed, took) = talk(addr2, &[CHUNKED, start, &vec![b'A'; 1 << 20]], Duration::from_secs(10));
            assert!(closed && took < Duration::from_secs(5), "{took:?}: {got:?}");
            assert!(got.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{got:?}");
        }
        // Go's limit to the byte: a size line of 4096 bytes with its end is read, of 4097 refused
        for (n, want) in [(4092, "HTTP/1.1 200 OK\r\n"), (4093, "HTTP/1.1 400 Bad Request\r\n")] {
            let body = [b"2;".to_vec(), vec![b'x'; n], b"\r\n{}\r\n0\r\n\r\n".to_vec()].concat();
            let (got, _, _) = talk(addr2, &[CHUNKED, &body], Duration::from_millis(1500));
            assert!(got.starts_with(want), "an extension of {n} bytes: {got:?}");
        }
        wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the connection's thread to end");
    }

    /// A chunk's size line is read as Go reads it: what Go refuses is refused, so the service and anything in front of it
    /// that reads as Go does agree on where a body ends.
    #[test]
    fn a_chunk_size_line_is_read_as_go_reads_it() {
        let (addr, _) = server(reading);
        let answer = |body: &[u8]| {
            let (got, _, _) = talk(addr, &[CHUNKED, body], Duration::from_millis(1500));
            got.split("\r\n").next().unwrap_or_default().to_owned()
        };
        const OK: &str = "HTTP/1.1 200 OK";
        const BAD: &str = "HTTP/1.1 400 Bad Request";
        assert_eq!(answer(b"2\r\n{}\r\n0\r\n\r\n"), OK);
        assert_eq!(answer(b"2 \t\r\n{}\r\n0\r\n\r\n"), OK, "spaces and tabs at the line's end");
        assert_eq!(answer(b"2;ext=1\r\n{}\r\n0;last\r\n\r\n"), OK, "an extension");
        assert_eq!(answer(b"2;ext \r\n{}\r\n0\r\n\r\n"), OK);
        assert_eq!(answer(b"2\n{}\r\n0\r\n\r\n"), BAD, "a bare newline");
        assert_eq!(answer(b"2\r;x\r\n{}\r\n0\r\n\r\n"), BAD, "a carriage return inside the line");
        assert_eq!(answer(b" 2\r\n{}\r\n0\r\n\r\n"), BAD, "a space before the size");
        assert_eq!(answer(b"2 ;ext\r\n{}\r\n0\r\n\r\n"), BAD, "a space between the size and the extension");
        assert_eq!(answer(b"\r\n{}\r\n0\r\n\r\n"), BAD, "no size");
        assert_eq!(answer(b"00000000000000002\r\n{}\r\n0\r\n\r\n"), BAD, "17 digits");
        // a body spent on chunk lines: single bytes, each behind a kilobyte of extension (Go allows 16 KiB of it)
        let wasteful = |chunks: usize| {
            let one = [b"1;".to_vec(), vec![b'x'; 1000], b"\r\n \r\n".to_vec()].concat();
            [one.repeat(chunks), b"0\r\n\r\n".to_vec()].concat()
        };
        assert_eq!(answer(&wasteful(16)), OK);
        assert_eq!(answer(&wasteful(17)), BAD);
    }

    fn wait_for(done: impl Fn() -> bool, what: &str) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "waited 10 s for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// An `Expect` the server does not know is answered 417 and the connection closes without waiting for the body the
    /// request announced: no handler ran, so no deadline would ever end that wait.
    #[test]
    fn an_unknown_expect_does_not_wait_for_its_body() {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (addr, tracker) = server(refusing(seen.clone()));
        let stalled: [&[u8]; 3] = [
            b"POST / HTTP/1.1\r\nHost: x\r\nExpect: nope\r\nContent-Length: 100\r\n\r\n",
            b"POST / HTTP/1.1\r\nHost: x\r\nExpect: nope\r\nTransfer-Encoding: chunked\r\n\r\n",
            // the body sent: the whole 417 still arrives (no reset in its place)
            b"POST / HTTP/1.1\r\nHost: x\r\nExpect: something\r\nContent-Length: 2\r\n\r\n{}",
        ];
        for head in stalled {
            let (got, closed, took) = talk(addr, &[head], Duration::from_secs(10));
            assert!(closed, "still open after {took:?}: {got:?}");
            assert!(took < Duration::from_secs(3), "{took:?}");
            assert!(got.starts_with("HTTP/1.1 417 Expectation Failed\r\n") && got.contains("\r\nConnection: close\r\n"), "{got:?}");
            assert!(got.ends_with("\r\n\r\n") && answers(&got) == 1, "{got:?}");
        }
        // an endless chunk-size line after it is not read at all
        let head = b"POST / HTTP/1.1\r\nHost: x\r\nExpect: x\r\nTransfer-Encoding: chunked\r\n\r\n";
        let (got, closed, took) = talk(addr, &[head, &vec![b'A'; 1 << 20]], Duration::from_secs(10));
        assert!(closed && took < Duration::from_secs(3), "{took:?}: {got:?}");
        assert!(got.starts_with("HTTP/1.1 417 "), "{got:?}");
        assert!(seen.lock().unwrap().is_empty(), "no handler runs for a refused Expect");
        wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the connections' threads to end");
    }

    /// A body that cannot be drained closes the connection: the bytes after it are never read as a request.
    #[test]
    fn what_follows_a_broken_body_is_not_a_request() {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (addr, _) = server(refusing(seen.clone()));
        let smuggled = b"POST /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n\
            DELETE /v1/sessions/ID HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let (got, closed, _) = talk(addr, &[smuggled], Duration::from_secs(10));
        assert!(closed, "{got:?}");
        assert_eq!(answers(&got), 1, "{got:?}");
        assert!(got.starts_with("HTTP/1.1 404 Not Found\r\n") && got.contains("\r\nConnection: close\r\n"), "{got:?}");
        assert_eq!(*seen.lock().unwrap(), ["/nope"]);

        // a body that does not come within the handler's deadline: what comes late is not a request either
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let inner = refusing(seen.clone());
        let (addr, _) = server(move |ex: &mut Exchange| {
            ex.set_read_deadline(Some(Instant::now() + Duration::from_millis(300)));
            inner(ex)
        });
        let start = Instant::now();
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(b"POST /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 10\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let _ = c.write_all(b"GET /late HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let (got, closed) = read_to_close(&mut c, start + Duration::from_secs(10));
        assert!(closed, "{got:?}");
        assert_eq!(answers(&got), 1, "{got:?}");
        assert!(got.contains("\r\nConnection: close\r\n"), "{got:?}");
        assert_eq!(*seen.lock().unwrap(), ["/nope"]);
        // a handler that read the broken body and says nothing about the connection in its answer
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let inner = refusing(seen.clone());
        let (addr, _) = server(move |ex: &mut Exchange| {
            let _ = ex.read_body(8 << 20);
            inner(ex)
        });
        let (got, closed, _) = talk(addr, &[smuggled], Duration::from_secs(10));
        assert!(closed && answers(&got) == 1 && got.contains("\r\nConnection: close\r\n"), "{got:?}");
        assert_eq!(*seen.lock().unwrap(), ["/nope"]);
        // a body that is whole keeps the connection, as before
        let (addr, _) = server(refusing(Arc::default()));
        let two = b"POST /a HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        let (got, closed, _) = talk(addr, &[two], Duration::from_secs(10));
        assert!(closed && answers(&got) == 2, "{got:?}");
    }

    /// A handler that panics: the client's connection closes, the connection's place and its entry in the shutdown's
    /// list are given back, and the server goes on serving.
    #[test]
    fn a_handler_panic_gives_the_connection_back() {
        let (addr, tracker) = server(|ex: &mut Exchange| {
            if ex.req.url.path == b"/boom" {
                panic!("a handler's own fault (this test's)");
            }
            let mut r = Response::new(200);
            r.body = b"fine\n".to_vec();
            r
        });
        for _ in 0..3 {
            let (got, closed, took) = talk(addr, &[b"GET /boom HTTP/1.1\r\nHost: x\r\n\r\n"], Duration::from_secs(10));
            assert!(closed && got.is_empty(), "after {took:?}: {got:?}");
        }
        wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the places to come back");
        assert!(tracker.conns.lock().unwrap().is_empty());
        assert!(tracker.close_idle(), "a shutdown would wait for a connection that is gone");
        let (got, _, _) = talk(addr, &[b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"], Duration::from_secs(10));
        assert!(got.starts_with("HTTP/1.1 200 OK\r\n") && got.ends_with("fine\n"), "{got:?}");
    }

    /// The local and the peer's port of a descriptor that is a connected IPv4 socket.
    fn socket_ports(fd: i32) -> Option<(u16, u16)> {
        let port = |f: unsafe extern "C" fn(i32, *mut libc::sockaddr, *mut libc::socklen_t) -> i32| {
            // SAFETY: the kernel fills at most `len` bytes of a zeroed sockaddr_in of our own; a descriptor that is
            // closed or no socket is an error, read as None.
            unsafe {
                let mut a: libc::sockaddr_in = std::mem::zeroed();
                let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
                let r = f(fd, (&raw mut a).cast(), &mut len);
                (r == 0 && a.sin_family == libc::AF_INET as libc::sa_family_t).then(|| u16::from_be(a.sin_port))
            }
        };
        Some((port(libc::getsockname)?, port(libc::getpeername)?))
    }

    /// A connection costs the server one descriptor, while a request is handled and while it waits for the next: with
    /// [`MAX_CONNS`] connections the process stays far below the usual limit of 1024.
    #[test]
    fn a_connection_is_one_descriptor() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let (addr, _) = server(move |ex: &mut Exchange| {
            if ex.req.url.path == b"/held" {
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(20));
            }
            Response::new(200)
        });
        // per connection of ours: the descriptors of the server's end of it
        let count = |clients: &[TcpStream]| -> Vec<usize> {
            let mine: Vec<u16> = clients.iter().map(|c| c.local_addr().unwrap().port()).collect();
            let mut n = vec![0usize; mine.len()];
            for e in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
                let Some(fd) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
                if let Some((local, peer)) = socket_ports(fd) {
                    if let Some(i) = mine.iter().position(|&p| local == addr.port() && peer == p) {
                        n[i] += 1;
                    }
                }
            }
            n
        };
        // waiting for the next request
        let mut idle = Vec::new();
        for _ in 0..8 {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut got = Vec::new();
            let mut b = [0u8; 512];
            while !got.ends_with(b"\r\n\r\n") {
                let n = c.read(&mut b).unwrap();
                assert!(n > 0);
                got.extend_from_slice(&b[..n]);
            }
            idle.push(c);
        }
        // inside a handler
        let mut busy = Vec::new();
        for _ in 0..2 {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(b"GET /held HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            busy.push(c);
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(count(&idle), vec![1; 8], "descriptors per connection that waits for a request");
        assert_eq!(count(&busy), vec![1; 2], "descriptors per connection inside a handler");
        drop(release_tx);
    }

    /// A client that asks and never reads: once the socket's buffers are full of answers, the write that waits for room
    /// gives up at the write timeout and the connection's thread ends, with the client's end still open.
    #[test]
    fn an_answer_nobody_reads_does_not_hold_its_thread() {
        let (addr, tracker) = server_with(Duration::from_millis(500), |_: &mut Exchange| {
            let mut r = Response::new(200);
            r.body = vec![b'x'; 1 << 20];
            r
        });
        // needs no token: requests one after the other on one connection, their answers (a megabyte each) left unread
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_write_timeout(Some(Duration::from_millis(500))).unwrap();
        for _ in 0..512 {
            if c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").is_err() {
                break;
            }
        }
        wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the thread of a connection whose answers nobody reads");
        assert!(tracker.conns.lock().unwrap().is_empty());
        // what was written before the buffers filled is still the client's to read
        let mut first = [0u8; 17];
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        c.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"HTTP/1.1 200 OK\r\n");
    }

    // ---- the places and who gets one --------------------------------------------------------------------------------

    /// A server that serves at most `max` connections at once. Its handler holds a request for `/held` until `release`
    /// is dropped, reads the body of one for `/body` as the service does (with its 30 s deadline), and answers every
    /// other with an empty 200.
    fn small_server(max: usize) -> (SocketAddr, Arc<Tracker>, std::sync::mpsc::Sender<()>) {
        small_server_started(max, |serve| {
            std::thread::spawn(serve);
        })
    }

    /// [`small_server`] with its connections' threads started by `start`.
    fn small_server_started(
        max: usize,
        start: impl Fn(Box<dyn FnOnce() + Send>) + Send + 'static,
    ) -> (SocketAddr, Arc<Tracker>, std::sync::mpsc::Sender<()>) {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let handler = move |ex: &mut Exchange| {
            if ex.req.url.path == b"/held" {
                let rx = held.lock().unwrap();
                let _ = rx.recv_timeout(Duration::from_secs(20));
            }
            if ex.req.url.path == b"/body" {
                ex.set_read_deadline(Some(Instant::now() + Duration::from_secs(30)));
                if ex.read_body(1 << 20).is_err() {
                    return Response::new(400);
                }
            }
            Response::new(200)
        };
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let tracker = Arc::new(Tracker::default());
        let settings = Arc::new(Settings {
            read_header_timeout: Duration::from_secs(15),
            idle_timeout: Duration::from_secs(120),
            write_timeout: Duration::from_secs(30),
        });
        let t = tracker.clone();
        std::thread::spawn(move || accept_up_to(max, ln, settings, Arc::new(handler), t, &start));
        (addr, tracker, release)
    }

    /// One request on a connection that stays open: the answer's head, or what came before the server closed.
    fn ask(c: &mut TcpStream, path: &str) -> String {
        let _ = c.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes());
        read_head(c)
    }

    fn read_head(c: &mut TcpStream) -> String {
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut got = Vec::new();
        let mut b = [0u8; 512];
        while !got.ends_with(b"\r\n\r\n") {
            match c.read(&mut b) {
                Ok(n) if n > 0 => got.extend_from_slice(&b[..n]),
                _ => break,
            }
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    fn served(answer: &str) -> bool {
        answer.starts_with("HTTP/1.1 200 OK\r\n")
    }

    /// A client has its answer a moment before the server counts the connection as one that waits for its next request.
    /// Whoever needs that waits here until only so many requests are under way.
    fn settled(tracker: &Tracker, under_way: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while tracker.conns.lock().unwrap().values().filter(|e| e.1 == State::Active).count() > under_way {
            assert!(Instant::now() < until, "waited 10 s for the answered connections to wait for a request");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Whether the server has closed this connection (nothing was asked on it since its last answer).
    fn closed_by_server(c: &mut TcpStream) -> bool {
        let (got, closed) = read_to_close(c, Instant::now() + Duration::from_secs(5));
        closed && got.is_empty()
    }

    /// A local client can open every place and keep each as an idle keep-alive connection, for the idle timeout and
    /// again after it: every new connection was closed unanswered. With every place taken a new connection now gets
    /// the place of the connection that has waited longest for its next request; the others stay, and the server never
    /// serves more than its limit.
    #[test]
    fn with_every_place_taken_the_connection_idle_longest_makes_room() {
        let (addr, tracker, _release) = small_server(4);
        let live = || tracker.live.load(Ordering::SeqCst);
        let mut held: Vec<TcpStream> = (0..4)
            .map(|_| {
                let mut c = TcpStream::connect(addr).unwrap();
                assert!(served(&ask(&mut c, "/")));
                settled(&tracker, 0);
                c
            })
            .collect();
        // the second has asked since: of the four it has waited the shortest
        assert!(served(&ask(&mut held[1], "/again")));
        settled(&tracker, 0);
        assert_eq!(live(), 4);

        let mut new1 = TcpStream::connect(addr).unwrap();
        let got = ask(&mut new1, "/");
        assert!(served(&got), "a new connection is not served while idle ones hold every place: {got:?}");
        assert!(closed_by_server(&mut held[0]), "the connection idle longest made room");
        assert!(live() <= 4);
        settled(&tracker, 0);

        let mut new2 = TcpStream::connect(addr).unwrap();
        assert!(served(&ask(&mut new2, "/")));
        assert!(closed_by_server(&mut held[2]), "then the next longest, not the one that asked again");
        assert!(live() <= 4);
        // the two that were not the longest idle, and the first new one, still serve
        assert!(served(&ask(&mut held[1], "/")) && served(&ask(&mut held[3], "/")) && served(&ask(&mut new1, "/")));
        wait_for(|| live() == 4, "the places of the closed connections to be the new ones'");
        assert_eq!(tracker.conns.lock().unwrap().len(), 4);
    }

    /// A connection closed to make room is not picked again while its thread has yet to end: each call closes another
    /// one. One that only waits to close goes first; then those that wait for a request, the longest idle before the
    /// others; then those that have not ended a head, the oldest first; one that is in a request is never picked.
    #[test]
    fn a_connection_closed_to_make_room_is_not_picked_twice() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let tracker = Tracker::default();
        let t0 = Instant::now();
        let mut clients = Vec::new();
        let conns = [
            (0, State::Active, 0),
            (1, State::Idle, 20),
            (2, State::New, 5),
            (3, State::Idle, 10),
            (4, State::Head, 0),
            (5, State::New, 30),
            (6, State::Closing, 40),
        ];
        for (id, st, age) in conns {
            clients.push(TcpStream::connect(addr).unwrap());
            let (served, _) = ln.accept().unwrap();
            tracker.conns.lock().unwrap().insert(id, (Arc::new(served), st, t0 + Duration::from_millis(age)));
        }
        let listed = || tracker.conns.lock().unwrap().keys().copied().collect::<Vec<_>>();
        let order = [
            (6, vec![0, 1, 2, 3, 4, 5]),
            (3, vec![0, 1, 2, 4, 5]),
            (1, vec![0, 2, 4, 5]),
            (4, vec![0, 2, 5]),
            (2, vec![0, 5]),
            (5, vec![0]),
        ];
        for (closed, left) in order {
            assert!(tracker.make_room());
            assert_eq!(listed(), left);
            assert!(closed_by_server(&mut clients[closed]));
        }
        assert!(!tracker.make_room(), "a connection that is in a request makes no room");
        assert_eq!(listed(), [0]);
        assert!(!tracker.set(3, State::Active), "a connection that was closed is told so");
        assert!(tracker.set(0, State::Idle));
    }

    /// The limit holds: with a request under way in every place a new connection is closed at once, unanswered, and
    /// none of the others is disturbed.
    #[test]
    fn a_new_connection_is_closed_when_every_connection_is_in_a_request() {
        let (addr, tracker, release) = small_server(4);
        let live = || tracker.live.load(Ordering::SeqCst);
        let mut busy: Vec<TcpStream> = (0..4)
            .map(|_| {
                let mut c = TcpStream::connect(addr).unwrap();
                c.write_all(b"GET /held HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                c
            })
            .collect();
        wait_for(
            || tracker.conns.lock().unwrap().values().filter(|e| e.1 == State::Active).count() == 4,
            "the four requests to reach their handler",
        );
        for _ in 0..3 {
            let mut c = TcpStream::connect(addr).unwrap();
            let got = ask(&mut c, "/");
            assert!(got.is_empty(), "served past the limit: {got:?}");
            assert_eq!(live(), 4);
        }
        assert_eq!(tracker.conns.lock().unwrap().len(), 4, "no connection was closed to make room");
        // the handlers end: their answers come, and those connections now wait for a request
        drop(release);
        for c in &mut busy {
            let got = read_head(c);
            assert!(served(&got), "{got:?}");
        }
        settled(&tracker, 0);
        let mut c = TcpStream::connect(addr).unwrap();
        assert!(served(&ask(&mut c, "/")), "an idle connection makes room again");
        assert!(live() <= 4);
    }

    /// A request whose head announces a body that never comes held its place for the handler's whole read deadline
    /// (30 s in the service), as a request under way: a client could hold every place with heads alone. While it waits
    /// for the body the connection can make room like one that has not ended its head; the place is free at once.
    #[test]
    fn requests_whose_body_never_comes_cannot_hold_every_place() {
        let (addr, tracker, _release) = small_server(4);
        let live = || tracker.live.load(Ordering::SeqCst);
        // one after the other, each handler reading its body before the next comes
        let mut heads: Vec<TcpStream> = (0..4)
            .map(|n| {
                let mut c = TcpStream::connect(addr).unwrap();
                c.write_all(b"POST /body HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\n").unwrap();
                wait_for(|| live() == n + 1, "the head to have its place");
                std::thread::sleep(Duration::from_millis(100));
                c
            })
            .collect();
        // a body that has begun and not ended is still awaited
        heads[3].write_all(b"12345").unwrap();
        let start = Instant::now();
        let mut new1 = TcpStream::connect(addr).unwrap();
        let got = ask(&mut new1, "/");
        assert!(served(&got), "a new connection is not served while bodies that never come hold every place: {got:?}");
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        let (got, closed) = read_to_close(&mut heads[0], Instant::now() + Duration::from_secs(5));
        assert!(closed && got.is_empty(), "the one that waited longest made room, unanswered: {got:?}");
        assert!(live() <= 4);
        // the others still wait for their bodies, and one that comes is read and answered
        heads[1].write_all(b"0123456789").unwrap();
        assert!(served(&read_head(&mut heads[1])));
    }

    /// The accept loop takes a connection's place before its thread runs, and the thread listed the connection only
    /// once it ran: with every place held by threads yet to start, there was none to close and a new connection was
    /// closed unanswered. A connection is listed from its accept on, so one whose thread has not started makes room
    /// like any other; the thread, when it starts, finds it closed and gives the place back.
    #[test]
    fn a_connection_whose_thread_has_not_started_can_make_room() {
        type Held = Arc<Mutex<Option<Vec<Box<dyn FnOnce() + Send>>>>>;
        let held: Held = Arc::new(Mutex::new(Some(Vec::new())));
        let h = held.clone();
        let (addr, tracker, _release) = small_server_started(4, move |serve| match h.lock().unwrap().as_mut() {
            Some(waiting) => waiting.push(serve),
            None => {
                std::thread::spawn(serve);
            }
        });
        let live = || tracker.live.load(Ordering::SeqCst);
        let mut silent: Vec<TcpStream> = (0..4).map(|_| TcpStream::connect(addr).unwrap()).collect();
        wait_for(|| held.lock().unwrap().as_ref().is_some_and(|w| w.len() == 4), "four threads waiting to start");
        assert_eq!(live(), 4);
        let asker = std::thread::spawn(move || {
            let mut c = TcpStream::connect(addr).unwrap();
            ask(&mut c, "/")
        });
        wait_for(|| tracker.conns.lock().unwrap().len() == 3, "the oldest connection to be closed to make room");
        // the threads start now: the closed connection's ends at once, the others serve
        for serve in held.lock().unwrap().take().unwrap() {
            std::thread::spawn(serve);
        }
        let got = asker.join().unwrap();
        assert!(served(&got), "a new connection is not served while threads yet to start hold every place: {got:?}");
        assert!(closed_by_server(&mut silent[0]));
        assert!(served(&ask(&mut silent[1], "/")));
        assert!(live() <= 4);
    }

    /// A local client can also hold every place without ever asking: connections that send nothing, or a head that
    /// never ends, each for the header timeout and again after it. With no connection waiting for a request, the one
    /// that has taken longest over its head makes room; one that waits for a request still goes before any of them,
    /// and a request under way is left alone.
    #[test]
    fn connections_that_never_end_a_head_cannot_hold_every_place() {
        let (addr, tracker, release) = small_server(4);
        let live = || tracker.live.load(Ordering::SeqCst);
        let states = |want: State| tracker.conns.lock().unwrap().values().filter(|e| e.1 == want).count();
        let mut silent = TcpStream::connect(addr).unwrap();
        wait_for(|| states(State::New) == 1, "the silent connection to have its place");
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").unwrap();
        wait_for(|| states(State::New) == 2, "the connection with half a head to have its place");
        // one that was served and has begun its second head
        let mut second = TcpStream::connect(addr).unwrap();
        assert!(served(&ask(&mut second, "/")));
        second.write_all(b"GET /again HTTP/1.1\r\n").unwrap();
        wait_for(|| states(State::Head) == 1, "the second head to have begun");
        let mut busy = TcpStream::connect(addr).unwrap();
        busy.write_all(b"GET /held HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        wait_for(|| states(State::Active) == 1 && live() == 4, "the request to reach its handler");

        let mut new1 = TcpStream::connect(addr).unwrap();
        let got = ask(&mut new1, "/");
        assert!(served(&got), "a new connection is not served while silent ones hold every place: {got:?}");
        assert!(closed_by_server(&mut silent), "the connection that took longest over its head made room");
        // new1 now waits for a request: it goes before the two that have not ended a head
        settled(&tracker, 1);
        let mut new2 = TcpStream::connect(addr).unwrap();
        assert!(served(&ask(&mut new2, "/")));
        assert!(closed_by_server(&mut new1), "a connection that waits for a request goes first");
        settled(&tracker, 1);
        assert_eq!((states(State::New), states(State::Head), states(State::Active)), (1, 1, 1));
        // the two heads end: each is served, late as it is
        slow.write_all(b"\r\n").unwrap();
        assert!(served(&read_head(&mut slow)));
        second.write_all(b"Host: x\r\n\r\n").unwrap();
        assert!(served(&read_head(&mut second)));
        assert!(live() <= 4);
        drop(release);
        assert!(served(&read_head(&mut busy)), "the request under way was left alone");
    }

    /// A request whose body is broken is answered and its connection closed after a wait of half a second (so the
    /// answer is not lost to a reset). Such requests cost a client nothing, and with one in every place each new
    /// connection was closed unanswered for that half second, again and again. A connection in that wait gives its
    /// place to a new one.
    #[test]
    fn connections_that_wait_to_close_cannot_hold_every_place() {
        let (addr, tracker, _release) = small_server(4);
        let states = |want: State| tracker.conns.lock().unwrap().values().filter(|e| e.1 == want).count();
        let broken = b"POST /x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
        for _ in 0..3 {
            let start = Instant::now();
            let mut closing: Vec<TcpStream> = (0..4)
                .map(|_| {
                    let mut c = TcpStream::connect(addr).unwrap();
                    c.write_all(broken).unwrap();
                    c
                })
                .collect();
            for c in &mut closing {
                let got = read_head(c);
                assert!(got.contains("\r\nConnection: close\r\n"), "{got:?}");
            }
            // each sets out on its wait a moment after its answer is written
            while states(State::Closing) < 4 && start.elapsed() < RST_AVOIDANCE / 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
            if states(State::Closing) < 4 {
                // too slow a run to have all four in their wait at once: once more
                wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the four to close");
                continue;
            }
            let mut c = TcpStream::connect(addr).unwrap();
            let got = ask(&mut c, "/");
            assert!(served(&got), "a new connection is not served while connections that wait to close hold every place: {got:?}");
            assert!(tracker.live.load(Ordering::SeqCst) <= 4);
            return;
        }
        panic!("three runs, and never four connections in their wait at once");
    }

    /// A request can arrive in the moment its connection is closed to make room: its bytes are in the socket, or its
    /// head is being read, while the connection still counts as waiting. Such a request must not run (its answer could
    /// not be written, and the client, finding the connection closed, sends it again: it would run twice).
    #[test]
    fn a_request_on_a_connection_closed_to_make_room_is_not_run() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(ln.local_addr().unwrap()).unwrap();
        let (stream, _) = ln.accept().unwrap();
        let stream = Arc::new(stream);
        let tracker = Tracker::default();
        let settings = Settings {
            read_header_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(5),
        };
        let ran = Arc::new(AtomicUsize::new(0));
        let count = ran.clone();
        let handler = move |_: &mut Exchange| {
            count.fetch_add(1, Ordering::SeqCst);
            Response::new(200)
        };
        // the whole request is in the socket before the connection is picked
        client.write_all(b"POST /v1/chat HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut one = [0u8; 1];
        assert_eq!(stream.peek(&mut one).unwrap(), 1);
        tracker.conns.lock().unwrap().insert(7, (stream.clone(), State::Idle, Instant::now()));
        assert!(tracker.make_room());
        let mut c = Conn {
            stream,
            buf: Vec::new(),
            pos: 0,
            remain: INITIAL_READ_LIMIT,
            deadline: None,
            write_timeout: settings.write_timeout,
            eof: false,
        };
        serve_loop(&mut c, &settings, &handler, &tracker, 7);
        assert_eq!(ran.load(Ordering::SeqCst), 0, "the request of a connection that was closed to make room ran");
        drop(c);
        let (got, closed) = read_to_close(&mut client, Instant::now() + Duration::from_secs(5));
        assert!(closed && got.is_empty(), "{got:?}");
    }

    /// Connections that come and go, of every kind, leave nothing behind: no thread, no listed connection, and the
    /// server still serves. Most of them find every place taken and are let in by closing another.
    #[test]
    fn connections_that_come_and_go_leave_no_thread_and_no_entry() {
        let (addr, tracker, _release) = small_server(4);
        let live = || tracker.live.load(Ordering::SeqCst);
        let mut kept = std::collections::VecDeque::new();
        for i in 0..2000 {
            let mut c = TcpStream::connect(addr).unwrap();
            match i % 4 {
                0 => {}
                1 => c.write_all(b"GET / HTTP/1.1\r\n").unwrap(),
                2 => assert!(served(&ask(&mut c, "/")), "connection {i}"),
                _ => {
                    assert!(served(&ask(&mut c, "/")), "connection {i}");
                    c.write_all(b"GET /again").unwrap();
                }
            }
            // six stay open at a time, so every place is taken and each new connection has one closed for it
            kept.push_back(c);
            if kept.len() > 6 {
                kept.pop_front();
            }
            assert!(live() <= 4);
            settled(&tracker, 0);
        }
        let mut c = TcpStream::connect(addr).unwrap();
        assert!(served(&ask(&mut c, "/")));
        drop((kept, c));
        wait_for(|| live() == 0, "every connection's thread to end");
        assert!(tracker.conns.lock().unwrap().is_empty());
    }

    // ---- an unread body at the drain's limit -------------------------------------------------------------------------

    /// `n` bytes as a chunked body, in chunks of 64 KiB, with its last chunk when `whole`.
    fn chunked_body(n: usize, whole: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut left = n;
        while left > 0 {
            let k = left.min(64 << 10);
            out.extend_from_slice(format!("{k:x}\r\n").as_bytes());
            out.extend(std::iter::repeat_n(b'x', k));
            out.extend_from_slice(b"\r\n");
            left -= k;
        }
        if whole {
            out.extend_from_slice(b"0\r\n\r\n");
        }
        out
    }

    const NEXT: &[u8] = b"GET /next HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";

    /// A handler that answers without reading the body leaves it to the server, which reads up to 256 KiB of it to keep
    /// the connection. A chunked body of exactly that much is within the limit, as in Go (the drain closed the
    /// connection for it); one byte more is past it, and then what follows on the wire is never read as a request.
    #[test]
    fn an_unread_chunked_body_keeps_the_connection_up_to_the_drains_limit() {
        const LIMIT: usize = MAX_POST_HANDLER_READ as usize;
        let after = |body_len: usize| {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let (addr, _) = server(refusing(seen.clone()));
            let (got, closed, _) = talk(addr, &[CHUNKED, &chunked_body(body_len, true), NEXT], Duration::from_secs(10));
            assert!(closed, "{body_len}");
            let first = got.split("\r\n\r\n").next().unwrap_or_default().to_owned();
            let paths = seen.lock().unwrap().clone();
            (answers(&got), first.contains("\r\nConnection: close"), paths)
        };
        let kept = (2, false, vec!["/v1/sessions".to_owned(), "/next".to_owned()]);
        let closed = (1, true, vec!["/v1/sessions".to_owned()]);
        assert_eq!(after(LIMIT - 1), kept);
        assert_eq!(after(LIMIT), kept, "exactly the limit");
        assert_eq!(after(LIMIT + 1), closed, "one byte past the limit");
        assert_eq!(after(2 * LIMIT), closed);
    }

    /// Whatever is left of a body the handler did not read, the next request is only ever read from behind the body's
    /// true end: a request written into the body, into a trailer or after a chunk line that is no chunk line is never
    /// served, and a body that ends as it should, with a trailer too, is followed by the next request.
    #[test]
    fn nothing_inside_an_unread_body_is_read_as_a_request() {
        const LIMIT: usize = MAX_POST_HANDLER_READ as usize;
        const INSIDE: &[u8] = b"GET /inside HTTP/1.1\r\nHost: x\r\n\r\n";
        let after = |parts: &[&[u8]]| {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            // the service's handler gives a body a time to come in; here a short one, for the body that never ends
            let inner = refusing(seen.clone());
            let (addr, _) = server(move |ex: &mut Exchange| {
                ex.set_read_deadline(Some(Instant::now() + Duration::from_millis(500)));
                inner(ex)
            });
            let (got, closed, _) = talk(addr, parts, Duration::from_secs(10));
            assert!(closed, "{got:?}");
            let paths = seen.lock().unwrap().clone();
            (answers(&got), paths.join(" "))
        };
        let kept = (2, "/v1/sessions /next".to_owned());
        let closed = (1, "/v1/sessions".to_owned());
        let length = |n: usize| format!("POST /v1/sessions HTTP/1.1\r\nHost: x\r\nContent-Length: {n}\r\n\r\n").into_bytes();
        // a body that ends as it should, with a trailer that is one
        assert_eq!(after(&[CHUNKED, &chunked_body(LIMIT, false), b"0\r\nX-Sum: 1\r\n\r\n", NEXT]), kept);
        assert_eq!(after(&[CHUNKED, b"3\r\nabc\r\n0\r\n\r\n", NEXT]), kept);
        // a request where the trailer should be, and one inside a chunk
        assert_eq!(after(&[CHUNKED, b"3\r\nabc\r\n0\r\n", INSIDE, NEXT]), closed);
        let mut chunk = format!("{:x}\r\n", INSIDE.len()).into_bytes();
        chunk.extend_from_slice(INSIDE);
        assert_eq!(after(&[CHUNKED, &chunk, b"\r\n0\r\n\r\n", NEXT]), kept, "a request that is a chunk's data is data");
        // past the drain's limit the rest of the body stays unread, and so does what it holds
        assert_eq!(after(&[CHUNKED, &chunked_body(LIMIT, false), &chunk, b"\r\n0\r\n\r\n", NEXT]), closed);
        assert_eq!(after(&[CHUNKED, &chunked_body(LIMIT + 1, false), INSIDE, b"0\r\n\r\n", NEXT]), closed);
        // chunk lines that are none: too long, a size that is no number, a size past 16 digits, data without its end
        let long = [b"1;".as_slice(), &vec![b'a'; 100_000], b"\r\nx\r\n0\r\n\r\n"].concat();
        assert_eq!(after(&[CHUNKED, &long, NEXT]), closed);
        assert_eq!(after(&[CHUNKED, b"-1\r\n", INSIDE, NEXT]), closed);
        assert_eq!(after(&[CHUNKED, b"00000000000000003\r\nabc\r\n0\r\n\r\n", NEXT]), closed);
        assert_eq!(after(&[CHUNKED, b"3\r\nabcd\r\n0\r\n\r\n", NEXT]), closed);
        assert_eq!(after(&[CHUNKED, b"ffffffffffffffff\r\n", INSIDE, NEXT]), closed, "a chunk that never ends");
        // a declared length: the bytes it counts are the body, whatever they spell
        assert_eq!(after(&[&length(INSIDE.len()), INSIDE, NEXT]), kept);
        assert_eq!(after(&[&length(LIMIT + INSIDE.len()), &vec![b'x'; LIMIT], INSIDE, NEXT]), closed);
        // two lengths, or a length and chunks, are no request at all
        let both = b"POST /v1/sessions HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        let (n, paths) = after(&[both, NEXT]);
        assert!(!paths.contains("/inside") && n <= 2, "{n} {paths}");
        let two = b"POST /v1/sessions HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nContent-Length: 40\r\n\r\nabcd";
        assert_eq!(after(&[two, INSIDE]).1, "");
    }

    /// A body with a declared length is weighed before the answer is written, as in Go: one byte under the limit is
    /// read and the connection kept, the limit itself closes it. The drain's own limit does not move that.
    #[test]
    fn an_unread_body_of_a_declared_length_closes_the_connection_from_the_limit_on() {
        const LIMIT: usize = MAX_POST_HANDLER_READ as usize;
        let after = |body_len: usize| {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let (addr, _) = server(refusing(seen.clone()));
            let head = format!("POST /v1/sessions HTTP/1.1\r\nHost: x\r\nContent-Length: {body_len}\r\n\r\n");
            let (got, closed, _) = talk(addr, &[head.as_bytes(), &vec![b'x'; body_len], NEXT], Duration::from_secs(10));
            assert!(closed, "{body_len}");
            let n = seen.lock().unwrap().len();
            (answers(&got), n)
        };
        assert_eq!(after(LIMIT - 1), (2, 2));
        assert_eq!(after(LIMIT), (1, 1));
        assert_eq!(after(LIMIT + 1), (1, 1));
    }

    /// The read past the limit's last byte waits for the body's end like every read of the drain, under the handler's
    /// deadline: a client that sends exactly the limit and then nothing gets its answer when the deadline passes, the
    /// connection closes, and what it sends late is not a request.
    #[test]
    fn a_body_that_stops_at_the_drains_limit_does_not_hold_the_connection() {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let inner = refusing(seen.clone());
        let (addr, tracker) = server(move |ex: &mut Exchange| {
            ex.set_read_deadline(Some(Instant::now() + Duration::from_millis(300)));
            inner(ex)
        });
        let start = Instant::now();
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(CHUNKED).unwrap();
        c.write_all(&chunked_body(MAX_POST_HANDLER_READ as usize, false)).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let _ = c.write_all(b"0\r\n\r\nGET /late HTTP/1.1\r\nHost: x\r\n\r\n");
        let (got, closed) = read_to_close(&mut c, start + Duration::from_secs(10));
        assert!(closed && answers(&got) == 1 && got.contains("\r\nConnection: close\r\n"), "{got:?}");
        assert_eq!(*seen.lock().unwrap(), ["/v1/sessions"]);
        wait_for(|| tracker.live.load(Ordering::SeqCst) == 0, "the connection's thread to end");
    }

    #[test]
    fn a_failed_accept_is_tried_again_after_a_pause() {
        let mut pause = Duration::ZERO;
        let mut seen = Vec::new();
        for _ in 0..10 {
            pause = accept_pause(pause);
            seen.push(pause.as_millis());
        }
        assert_eq!(seen, [5, 10, 20, 40, 80, 160, 320, 640, 1000, 1000]);
    }
}
