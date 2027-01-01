//! A small HTTP/1.1 client answering as Go's `net/http` client does where Sarina's code can see it: `http://` and
//! `https://` URLs (`host[:port]`, path and query), one request with its headers and body, the status and body back
//! (Content-Length, chunked or until the connection closes), Go's error texts (`Post "URL": dial tcp ADDR: connect: ...`).
//! Two ways to call it: `request`/`post`, one deadline over the whole exchange like `http.Client.Timeout`, the body read
//! up to a limit; and `open`, the body read as it comes under a deadline the caller can move (the model clients' idle
//! timer) and a context whose cancel shuts the connection (`goctx`).
//!
//! TLS is rustls with ring, TLS 1.3 and 1.2 as Go's client offers them, the server's certificate checked against the
//! system's authorities read from the files Go's crypto/x509 reads on Linux (`roots`), or against the caller's own
//! (tests). The words of the common refusals are Go's (`tls_text`).
//!
//! A URL's user information is left out of the Host and sent as Basic credentials when the request has no Authorization
//! header of its own, as Go's client does.
//!
//! Not as Go, written down in docs/RUST_PORT.md: redirects are not followed (an answer is taken only from the address
//! configured, and an API key never goes elsewhere); no proxy from the environment; no `Accept-Encoding: gzip` is sent, so
//! a body with a `Content-Encoding` is not decoded and reads as an error; one request per connection.

use crate::goctx::{self, Ctx, Sock};
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Where a request goes: the URL's host over TCP, or a unix socket (the URL then only names the path, as Go's clients
/// with a socket dialer do).
pub enum Dial<'a> {
    Tcp,
    Unix(&'a str),
}

enum Conn {
    Tcp(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
    Unix(UnixStream),
}

impl Conn {
    fn timeouts(&self, d: Duration) {
        let d = Some(d.max(Duration::from_millis(1)));
        match self {
            Conn::Tcp(s) => {
                let _ = s.set_read_timeout(d);
                let _ = s.set_write_timeout(d);
            }
            Conn::Tls(s) => {
                let _ = s.sock.set_read_timeout(d);
                let _ = s.sock.set_write_timeout(d);
            }
            Conn::Unix(s) => {
                let _ = s.set_read_timeout(d);
                let _ = s.set_write_timeout(d);
            }
        }
    }
}

impl Read for Conn {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(s) => s.read(b),
            // a peer that closes without TLS's close_notify ends the stream, as in Go's crypto/tls
            Conn::Tls(s) => match s.read(b) {
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
            Conn::Unix(s) => s.read(b),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(s) => s.write(b),
            Conn::Tls(s) => s.write(b),
            Conn::Unix(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Tcp(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
            Conn::Unix(s) => s.flush(),
        }
    }
}

/// A response read whole (the parts Sarina's code reads).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub status: u16,
    /// Go's `Response.Status` ("404 Not Found")
    pub status_text: String,
    /// what was read of the body (at most the limit asked for)
    pub body: Vec<u8>,
    /// the error the body ended with ("unexpected EOF", a timeout...), as Go's reader returns it after the bytes it gave
    pub body_err: Option<String>,
}

struct Target {
    https: bool,
    host: String,
    host_port: String,
    host_header: String,
    request_uri: String,
    /// the URL's user information as Go's client sends it (`Basic` and the base64 of "user:password") when the
    /// request has no Authorization header of its own
    basic: Option<String>,
}

/// Go's `unescape` in its user-information mode: %XX decoded ('+' stays); a bad escape is Go's error, naming at most
/// three bytes from the '%'.
fn unescape_userinfo(s: &str) -> Result<Vec<u8>, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
            match (hex(b.get(i + 1)), hex(b.get(i + 2))) {
                (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
                _ => {
                    let bad = String::from_utf8_lossy(&b[i..(i + 3).min(b.len())]).into_owned();
                    return Err(format!("invalid URL escape {}", crate::gotext::quote(&bad)));
                }
            }
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Ok(out)
}

/// Standard base64 with padding (Go's `base64.StdEncoding`), for the `Basic` credentials.
fn base64_std(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            out.push(if k <= c.len() { A[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Go's `url.validUserinfo`: the characters user information may hold.
fn valid_userinfo(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-._:~!$&'()*+,;=%@".contains(&c))
}

/// Go's `url.Parse` plus the transport's checks, as far as an `http://` or `https://` URL goes.
fn target(url: &str) -> Result<Target, String> {
    let (scheme, rest) = match url.find("://") {
        Some(i) if i > 0 && url[..i].bytes().all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c)) => (&url[..i], &url[i + 3..]),
        _ => return Err("unsupported protocol scheme \"\"".into()),
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("unsupported protocol scheme {}", crate::gotext::quote(&scheme)));
    }
    let https = scheme == "https";
    let rest = rest.split('#').next().unwrap_or("");
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // user information (up to the last '@'): left out of the Host, sent as Basic credentials (Go's client)
    let (basic, authority) = match authority.rfind('@') {
        Some(i) => {
            let info = &authority[..i];
            if !valid_userinfo(info) {
                return Err("net/url: invalid userinfo".into());
            }
            let (user, pass) = match info.find(':') {
                Some(j) => (&info[..j], &info[j + 1..]),
                None => (info, ""),
            };
            let mut cred = unescape_userinfo(user)?;
            cred.push(b':');
            cred.extend(unescape_userinfo(pass)?);
            (Some(format!("Basic {}", base64_std(&cred))), &authority[i + 1..])
        }
        None => (None, authority),
    };
    if authority.is_empty() {
        return Err("no Host in request URL".into());
    }
    let has_port = match authority.rfind(':') {
        Some(i) => !authority.ends_with(']') && authority[..i].rfind(']').is_none_or(|j| j < i),
        None => false,
    };
    let host = if has_port { &authority[..authority.rfind(':').unwrap_or(0)] } else { authority };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let host_port = if has_port { authority.to_string() } else { format!("{authority}:{}", if https { 443 } else { 80 }) };
    let request_uri = if path.is_empty() {
        "/".to_string()
    } else if path.starts_with('?') {
        format!("/{path}")
    } else {
        path.to_string()
    };
    Ok(Target { https, host, host_port, host_header: authority.to_string(), request_uri, basic })
}

// ---- TLS ----

/// The most a certificate bundle file is read (Arch's bundle is about 220 KiB).
const MAX_CERT_FILE: u64 = 16 << 20;

/// The system's certificate authorities as Go's crypto/x509 finds them on Linux: the first bundle that can be read
/// (SSL_CERT_FILE, else Go's list of six), and every file in the folders (SSL_CERT_DIR, colon-separated, else
/// /etc/ssl/certs and /etc/pki/tls/certs).
pub fn roots() -> rustls::RootCertStore {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut store = rustls::RootCertStore::empty();
    let files: Vec<String> = match std::env::var("SSL_CERT_FILE") {
        Ok(f) if !f.is_empty() => vec![f],
        _ => [
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
            "/etc/ssl/ca-bundle.pem",
            "/etc/pki/tls/cacert.pem",
            "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
            "/etc/ssl/cert.pem",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    let read = |p: &std::path::Path| -> Option<Vec<u8>> {
        let f = std::fs::File::open(p).ok()?;
        let mut b = Vec::new();
        f.take(MAX_CERT_FILE).read_to_end(&mut b).ok()?;
        Some(b)
    };
    let mut add = |data: &[u8]| {
        for c in CertificateDer::pem_slice_iter(data).flatten() {
            let _ = store.add(c);
        }
    };
    for f in files {
        if let Some(b) = read(std::path::Path::new(&f)) {
            add(&b);
            break;
        }
    }
    let dirs: Vec<String> = match std::env::var("SSL_CERT_DIR") {
        Ok(d) if !d.is_empty() => d.split(':').map(str::to_string).collect(),
        _ => vec!["/etc/ssl/certs".into(), "/etc/pki/tls/certs".into()],
    };
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            if p.is_file() {
                if let Some(b) = read(&p) {
                    add(&b);
                }
            }
        }
    }
    store
}

/// A client configuration trusting `roots`: TLS 1.3 and 1.2, ring's crypto.
pub fn tls_config(roots: rustls::RootCertStore) -> Arc<rustls::ClientConfig> {
    let p = Arc::new(rustls::crypto::ring::default_provider());
    let c = rustls::ClientConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(c)
}

/// The system's configuration, made once.
pub fn system_tls() -> Arc<rustls::ClientConfig> {
    static C: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    C.get_or_init(|| tls_config(roots())).clone()
}

/// Go's words for a TLS failure, as its transport returns them.
fn tls_text(e: &rustls::Error, host: &str) -> String {
    use rustls::CertificateError as C;
    let x509 = |s: String| format!("tls: failed to verify certificate: x509: {s}");
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer | C::BadSignature | C::UnhandledCriticalExtension => x509("certificate signed by unknown authority".into()),
            C::NotValidForNameContext { presented, .. } => {
                let unwrap = |p: &String, pre: &str| -> Option<String> {
                    p.strip_prefix(pre).and_then(|x| x.strip_suffix(')')).map(|x| x.trim_matches('"').to_string())
                };
                if host.parse::<std::net::IpAddr>().is_ok() {
                    let ips: Vec<String> = presented.iter().filter_map(|p| unwrap(p, "IpAddress(")).collect();
                    if ips.is_empty() {
                        x509(format!("cannot validate certificate for {host} because it doesn't contain any IP SANs"))
                    } else {
                        x509(format!("certificate is valid for {}, not {host}", ips.join(", ")))
                    }
                } else {
                    let names: Vec<String> = presented.iter().filter_map(|p| unwrap(p, "DnsName(")).collect();
                    if names.is_empty() {
                        x509(format!("certificate is not valid for any names, but wanted to match {host}"))
                    } else {
                        x509(format!("certificate is valid for {}, not {host}", names.join(", ")))
                    }
                }
            }
            C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. } => {
                x509("certificate has expired or is not yet valid".into())
            }
            other => x509(format!("{other:?}")),
        },
        other => format!("tls: {other}"),
    }
}

// ---- errors ----

/// Why a request failed before its status came (the text is what follows `Post "URL": ` in Go's error).
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// the deadline passed
    Deadline,
    /// the context ended (its error is `ctx.err()`)
    Ctx,
    Other(String),
}

/// Go's `url.Error` text for a request that failed.
fn url_error(method: &str, url: &str, what: &str) -> String {
    let verb = format!("{}{}", &method[..1.min(method.len())], method.get(1..).unwrap_or("").to_ascii_lowercase());
    format!("{verb} {}: {what}", crate::gotext::quote(url))
}

/// The body-read error texts (`std::io::Error` carrying Go's words).
const BODY_DEADLINE: &str = "context deadline exceeded (Client.Timeout or context cancellation while reading body)";

// ---- the request ----

/// One request to send.
pub struct Opts<'a> {
    pub dial: Dial<'a>,
    /// in capitals
    pub method: &'a str,
    pub url: &'a str,
    /// sent after Host, User-Agent and Content-Length, in the order given (Content-Type among them)
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a [u8]>,
    /// None: the system's authorities
    pub tls: Option<Arc<rustls::ClientConfig>>,
}

/// An answer whose body is read as it comes.
pub struct Response {
    pub status: u16,
    /// Go's `Response.Status`: the status line after the version ("404 Not Found")
    pub status_text: String,
    /// a Content-Encoding other than identity (never asked for: such a body is not read)
    pub encoded: bool,
    pub body: Body,
}

/// The deadline every step of a request waits for at most; the caller may move it (`Rc` so a reader and its timer share it).
pub type Deadline = Rc<Cell<Instant>>;

/// Opens the request: connects (TLS for https), sends it, reads the head. Every wait ends at `deadline` (as it is when the
/// wait starts) or when `ctx` ends; a cancel shuts the connection.
pub fn open(o: &Opts, ctx: &Ctx, deadline: &Deadline) -> Result<Response, Fail> {
    open_noting(o, ctx, deadline, &mut false)
}

/// [`open`], and `sent` is set once the whole request has gone out: from then on the server may have done the work,
/// whatever comes back.
pub fn open_noting(o: &Opts, ctx: &Ctx, deadline: &Deadline, sent: &mut bool) -> Result<Response, Fail> {
    let t = target(o.url).map_err(Fail::Other)?;
    let left = || -> Result<Duration, Fail> {
        if ctx.err().is_some() {
            return Err(Fail::Ctx);
        }
        let mut by = deadline.get();
        if let Some(d) = ctx.deadline() {
            by = by.min(d);
        }
        let l = by.saturating_duration_since(Instant::now());
        if l.is_zero() {
            return Err(if ctx.err().is_some() { Fail::Ctx } else { Fail::Deadline });
        }
        Ok(l)
    };
    let (mut conn, watch) = match o.dial {
        Dial::Unix(path) => match UnixStream::connect(path) {
            Ok(c) => {
                let w = c.try_clone().ok().map(|s| ctx.watch(Sock::Unix(s)));
                (Conn::Unix(c), w)
            }
            Err(e) => return Err(Fail::Other(format!("dial unix {path}: connect: {}", crate::goerr::text(&e)))),
        },
        Dial::Tcp => {
            let tcp = dial_tcp(&t.host_port, ctx, deadline)?;
            let w = tcp.try_clone().ok().map(|s| ctx.watch(Sock::Tcp(s)));
            if t.https {
                let cfg = o.tls.clone().unwrap_or_else(system_tls);
                let name = rustls::pki_types::ServerName::try_from(t.host.clone())
                    .map_err(|_| Fail::Other(format!("tls: invalid server name {}", crate::gotext::quote(&t.host))))?;
                let c = rustls::ClientConnection::new(cfg, name).map_err(|e| Fail::Other(tls_text(&e, &t.host)))?;
                let mut s = rustls::StreamOwned::new(c, tcp);
                while s.conn.is_handshaking() {
                    let l = left()?;
                    let _ = s.sock.set_read_timeout(Some(l));
                    let _ = s.sock.set_write_timeout(Some(l));
                    if let Err(e) = s.conn.complete_io(&mut s.sock) {
                        return Err(io_fail(&e, ctx, &t.host, true));
                    }
                }
                (Conn::Tls(Box::new(s)), w)
            } else {
                (Conn::Tcp(tcp), w)
            }
        }
    };
    let mut req = format!("{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Go-http-client/1.1\r\n", o.method, t.request_uri, t.host_header);
    if let Some(b) = o.body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    for (k, v) in o.headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = &t.basic {
        if !o.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Authorization")) {
            req.push_str(&format!("Authorization: {b}\r\n"));
        }
    }
    req.push_str("Connection: close\r\n\r\n");
    let mut req = req.into_bytes();
    if let Some(b) = o.body {
        req.extend_from_slice(b);
    }
    conn.timeouts(left()?);
    conn.write_all(&req).and_then(|_| conn.flush()).map_err(|e| io_fail(&e, ctx, &t.host, false))?;
    *sent = true;
    // the head: lines end in \n (a \r before it is dropped), and an empty line ends it (Go's textproto); informational
    // answers (1xx but 101) are skipped as Go's transport skips them, their heads counting toward its 10 MiB
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let mut skipped = 0usize;
    let (head, head_end, status, status_text) = loop {
        let head_end = loop {
            if let Some(end) = head_end(&raw) {
                break end;
            }
            conn.timeouts(left()?);
            match conn.read(&mut buf) {
                Ok(0) if ctx.err().is_some() => return Err(Fail::Ctx),
                Ok(0) => return Err(Fail::Other(if raw.is_empty() && skipped == 0 { "EOF".into() } else { "unexpected EOF".into() })),
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset && raw.is_empty() && ctx.err().is_none() => {
                    return Err(Fail::Other("EOF".into()))
                }
                Err(e) => return Err(io_fail(&e, ctx, &t.host, false)),
            }
            // Go's Transport: 10 MiB of head at most
            if skipped + raw.len() > 10 << 20 {
                return Err(Fail::Other("net/http: server response headers exceeded 10485760 bytes; aborted".into()));
            }
        };
        let head = String::from_utf8_lossy(&raw[..head_end.0]).into_owned();
        let first = head.split('\n').next().unwrap_or("");
        let first = first.strip_suffix('\r').unwrap_or(first);
        let broken = |what: String| Fail::Other(format!("net/http: HTTP/1.x transport connection broken: {what}"));
        let (proto, rest) =
            first.split_once(' ').ok_or_else(|| broken(format!("malformed HTTP response {}", crate::gotext::quote(first))))?;
        let pb = proto.as_bytes();
        if !(pb.len() == 8 && proto.starts_with("HTTP/") && pb[5].is_ascii_digit() && pb[6] == b'.' && pb[7].is_ascii_digit()) {
            return Err(broken(format!("malformed HTTP version {}", crate::gotext::quote(proto))));
        }
        let code = rest.split(' ').next().unwrap_or("");
        if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(broken(format!("malformed HTTP status code {}", crate::gotext::quote(code))));
        }
        let status: u16 = code.parse().unwrap_or(0);
        if (100..200).contains(&status) && status != 101 {
            skipped += head_end.1;
            raw.drain(..head_end.1);
            continue;
        }
        let text = rest.trim_start_matches(' ').to_string();
        break (head, head_end, status, text);
    };
    let broken = |what: String| Fail::Other(format!("net/http: HTTP/1.x transport connection broken: {what}"));
    let lines = head.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).skip(1);
    let (mut chunked, mut length, mut encoded) = (false, None::<usize>, false);
    let mut te_count = 0;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "transfer-encoding" => {
                    te_count += 1;
                    if te_count > 1 || !v.eq_ignore_ascii_case("chunked") {
                        return Err(broken(format!("unsupported transfer encoding: {}", crate::gotext::quote(v))));
                    }
                    chunked = true;
                }
                "content-length" => {
                    let n: usize = v.parse().map_err(|_| broken(format!("bad Content-Length {}", crate::gotext::quote(v))))?;
                    if length.is_some_and(|m| m != n) {
                        return Err(broken("http: message cannot contain multiple Content-Length headers".into()));
                    }
                    length = Some(n);
                }
                "content-encoding" if !v.is_empty() && !v.eq_ignore_ascii_case("identity") => encoded = true,
                _ => {}
            }
        }
    }
    let no_body = status == 204 || status == 304 || (100..200).contains(&status) || o.method == "HEAD";
    let framing = if no_body {
        Framing::Length(0)
    } else if chunked {
        Framing::Chunked(Chunk::default())
    } else {
        match length {
            Some(n) => Framing::Length(n),
            None => Framing::Close,
        }
    };
    let body = Body {
        conn,
        _watch: watch,
        ctx: ctx.clone(),
        deadline: deadline.clone(),
        pending: raw[head_end.1..].to_vec(),
        at: 0,
        framing,
        failed: None,
        stashed: None,
    };
    Ok(Response { status, status_text, encoded, body })
}

/// Go's dialer waits at most this long for a connection, whatever the request's own deadline.
const DIAL_CAP: Duration = Duration::from_secs(30);
/// How long the first address's family is tried alone before the other family is tried beside it (Go's
/// `FallbackDelay`).
const DIAL_FALLBACK_DELAY: Duration = Duration::from_millis(300);
/// No address of several is given less than this while that much time is left (Go's `partialDeadline`).
const DIAL_SHARE_MIN: Duration = Duration::from_secs(2);

type Resolve = dyn Fn(&str) -> std::io::Result<Vec<SocketAddr>> + Send + Sync;
type Connect = dyn Fn(&SocketAddr, Duration) -> std::io::Result<TcpStream> + Send + Sync;

/// How a name becomes addresses and an address a connection: the system's way, or a test's.
#[derive(Clone)]
pub(crate) struct Dialer {
    pub(crate) resolve: Arc<Resolve>,
    pub(crate) connect: Arc<Connect>,
    pub(crate) cap: Duration,
}

impl Dialer {
    pub(crate) fn system() -> Dialer {
        Dialer {
            resolve: Arc::new(|hp| hp.to_socket_addrs().map(Iterator::collect)),
            connect: Arc::new(TcpStream::connect_timeout),
            cap: DIAL_CAP,
        }
    }
}

/// What a dial's helper threads tell the waiting caller.
enum Dialled {
    /// the name's addresses of the other family than the first one's, each with its place in the resolver's order
    Fallbacks(Vec<(usize, SocketAddr)>),
    Connected(TcpStream),
    /// a list of addresses is through, none connected: the place and the error of the last one tried
    Failed(Option<(usize, String)>),
    Lookup(String),
}

/// One family's addresses, one after the other, each with its share of the time left (Go's `dialSerial`): a silent
/// address costs its share, not the whole wait, and the next one is still tried.
fn dial_list(addrs: &[(usize, SocketAddr)], by: Instant, d: &Dialer, tx: &std::sync::mpsc::Sender<Dialled>) {
    let mut last = None;
    for (n, (place, a)) in addrs.iter().enumerate() {
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let mut share = left / (addrs.len() - n) as u32;
        if share < DIAL_SHARE_MIN {
            share = left.min(DIAL_SHARE_MIN);
        }
        match (d.connect)(a, share) {
            Ok(s) => {
                let _ = tx.send(Dialled::Connected(s));
                return;
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                last = Some((*place, format!("dial tcp {a}: i/o timeout")));
            }
            Err(e) => last = Some((*place, format!("dial tcp {a}: connect: {}", crate::goerr::text(&e)))),
        }
    }
    let _ = tx.send(Dialled::Failed(last));
}

/// The TCP connection, as Go's dialer makes it: the name looked up and its addresses tried in helper threads, so a
/// cancel or the deadline ends the wait at once; a connection made after that is dropped. The addresses of the first
/// one's family are tried in order, each with its share of the time; the other family's are tried beside them once the
/// first family has not connected in 300 ms or has failed, and the first connection wins. No dial waits longer than 30 s:
/// past that it is a failed connection ("i/o timeout"), not the request's timeout. When no address connects, the error is
/// the one of the last address in the resolver's order.
fn dial_tcp(host_port: &str, ctx: &Ctx, deadline: &Deadline) -> Result<TcpStream, Fail> {
    dial_with(host_port, ctx, deadline, &Dialer::system())
}

pub(crate) fn dial_with(host_port: &str, ctx: &Ctx, deadline: &Deadline, d: &Dialer) -> Result<TcpStream, Fail> {
    let (tx, rx) = std::sync::mpsc::channel();
    let hp = host_port.to_string();
    let mut request_by = deadline.get();
    if let Some(cd) = ctx.deadline() {
        request_by = request_by.min(cd);
    }
    let started = Instant::now();
    let cap_by = started.checked_add(d.cap).unwrap_or(request_by);
    let by = request_by.min(cap_by);
    {
        let (tx, d) = (tx.clone(), d.clone());
        std::thread::spawn(move || {
            let addrs = match (d.resolve)(&hp) {
                Ok(a) => a,
                Err(e) => {
                    let _ = tx.send(Dialled::Lookup(format!("dial tcp: lookup {hp}: {e}")));
                    return;
                }
            };
            // Go dials an IPv4-mapped IPv6 address as the IPv4 address it holds (and names it so in an error)
            let addrs: Vec<(usize, SocketAddr)> = addrs
                .into_iter()
                .map(|a| match a {
                    SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
                        Some(v4) => SocketAddr::new(v4.into(), v6.port()),
                        None => a,
                    },
                    _ => a,
                })
                .enumerate()
                .collect();
            let v4_first = addrs.first().is_some_and(|(_, a)| a.is_ipv4());
            let (primaries, fallbacks): (Vec<_>, Vec<_>) = addrs.into_iter().partition(|(_, a)| a.is_ipv4() == v4_first);
            let _ = tx.send(Dialled::Fallbacks(fallbacks));
            dial_list(&primaries, by, &d, &tx);
        });
    }
    // the other family's addresses, until their thread is started; how many lists are still being tried; the last
    // address's error
    let mut fallbacks: Option<Vec<(usize, SocketAddr)>> = None;
    let mut resolved_at = None;
    let mut running = 1;
    let mut last: Option<(usize, String)> = None;
    let start_fallbacks = |fallbacks: &mut Option<Vec<(usize, SocketAddr)>>, running: &mut i32| {
        if let Some(list) = fallbacks.take().filter(|l| !l.is_empty()) {
            let (tx, d) = (tx.clone(), d.clone());
            *running += 1;
            std::thread::spawn(move || dial_list(&list, by, &d, &tx));
        }
    };
    loop {
        if ctx.err().is_some() {
            return Err(Fail::Ctx);
        }
        let now = Instant::now();
        if now >= by {
            // the request's own time is up, or only the dialer's: then it is a connection that failed
            return Err(if now >= request_by { Fail::Deadline } else { Fail::Other(format!("dial tcp {host_port}: i/o timeout")) });
        }
        if resolved_at.is_some_and(|t: Instant| now.duration_since(t) >= DIAL_FALLBACK_DELAY) {
            start_fallbacks(&mut fallbacks, &mut running);
        }
        match rx.recv_timeout((by - now).min(Duration::from_millis(20))) {
            Ok(Dialled::Connected(s)) => return Ok(s),
            Ok(Dialled::Lookup(e)) => return Err(Fail::Other(e)),
            Ok(Dialled::Fallbacks(list)) => {
                fallbacks = Some(list);
                resolved_at = Some(Instant::now());
            }
            Ok(Dialled::Failed(e)) => {
                running -= 1;
                if let Some(e) = e {
                    if last.as_ref().is_none_or(|l| e.0 >= l.0) {
                        last = Some(e);
                    }
                }
                start_fallbacks(&mut fallbacks, &mut running);
                if running == 0 {
                    // a list cut short by the time being up says nothing: the loop's own check words that
                    if Instant::now() >= by {
                        continue;
                    }
                    return Err(Fail::Other(last.map_or_else(|| "dial tcp: no address".into(), |l| l.1)));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err(Fail::Other("dial tcp: failed".into())),
        }
    }
}

fn io_fail(e: &std::io::Error, ctx: &Ctx, host: &str, handshake: bool) -> Fail {
    if ctx.err().is_some() {
        return Fail::Ctx;
    }
    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
        return Fail::Deadline;
    }
    if let Some(t) = e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) {
        return Fail::Other(tls_text(t, host));
    }
    if handshake && matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset) {
        return Fail::Other("EOF".into());
    }
    Fail::Other(crate::goerr::text(e))
}

/// Where the head ends: the end of its text and the start of the body (after the empty line).
fn head_end(raw: &[u8]) -> Option<(usize, usize)> {
    let mut at = 0;
    while let Some(i) = raw[at..].iter().position(|&c| c == b'\n') {
        let line = &raw[at..at + i];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() && at > 0 {
            return Some((at, at + i + 1));
        }
        at += i + 1;
    }
    None
}

#[derive(Clone, Copy)]
enum Framing {
    /// bytes still to come
    Length(usize),
    /// until the connection closes
    Close,
    Chunked(Chunk),
}

/// Where a chunked body stands (Go's `chunkedReader`): `left` bytes of the current chunk to come, its CRLF still to
/// check, the overhead counted against the data, the last chunk seen.
#[derive(Clone, Copy, Default)]
struct Chunk {
    left: u64,
    check_end: bool,
    excess: i64,
    done: bool,
}

/// A response body read as it comes. Its errors carry Go's words: "unexpected EOF" (`ErrorKind::UnexpectedEof`), the
/// deadline (`TimedOut`), "context canceled", "invalid byte in chunk length", or the socket's own error.
pub struct Body {
    conn: Conn,
    _watch: Option<goctx::Watch>,
    ctx: Ctx,
    deadline: Deadline,
    pending: Vec<u8>,
    at: usize,
    framing: Framing,
    /// the error the body ended with, returned by every later read (Go's readers keep theirs)
    failed: Option<(std::io::ErrorKind, String)>,
    /// an error that came with bytes: those are returned first, the error by the next read
    stashed: Option<std::io::Error>,
}

impl Body {
    /// More bytes into `pending`; false at the end of the connection.
    fn fill(&mut self) -> std::io::Result<bool> {
        if self.at > 0 && self.at == self.pending.len() {
            self.pending.clear();
            self.at = 0;
        }
        let ctx_err = |c: &Ctx| std::io::Error::other(c.err().unwrap_or(goctx::CANCELED));
        if self.ctx.err().is_some() {
            return Err(ctx_err(&self.ctx));
        }
        let mut by = self.deadline.get();
        if let Some(d) = self.ctx.deadline() {
            by = by.min(d);
        }
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, BODY_DEADLINE));
        }
        self.conn.timeouts(left);
        let mut buf = [0u8; 16384];
        match self.conn.read(&mut buf) {
            Ok(0) if self.ctx.err().is_some() => Err(ctx_err(&self.ctx)),
            Ok(0) => Ok(false),
            Ok(n) => {
                self.pending.extend_from_slice(&buf[..n]);
                Ok(true)
            }
            Err(_) if self.ctx.err().is_some() => Err(ctx_err(&self.ctx)),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, BODY_DEADLINE))
            }
            Err(e) => Err(std::io::Error::other(crate::goerr::text(&e))),
        }
    }

    fn avail(&self) -> usize {
        self.pending.len() - self.at
    }

    /// Up to `max` bytes of what is pending into `out`.
    fn take(&mut self, out: &mut [u8], max: usize) -> usize {
        let k = out.len().min(max).min(self.avail());
        out[..k].copy_from_slice(&self.pending[self.at..self.at + k]);
        self.at += k;
        k
    }

    fn unexpected_eof() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "unexpected EOF")
    }

    fn read_inner(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            match self.framing {
                Framing::Length(0) => return Ok(0),
                Framing::Length(n) => {
                    if self.avail() > 0 {
                        let k = self.take(out, n);
                        self.framing = Framing::Length(n - k);
                        return Ok(k);
                    }
                    if !self.fill()? {
                        return Err(Self::unexpected_eof());
                    }
                }
                Framing::Close => {
                    if self.avail() > 0 {
                        return Ok(self.take(out, usize::MAX));
                    }
                    if !self.fill()? {
                        return Ok(0);
                    }
                }
                Framing::Chunked(c) if c.done => return Ok(0),
                Framing::Chunked(c) => {
                    let (n, err) = self.chunked(out, c);
                    return match err {
                        None => Ok(n),
                        Some(e) if n == 0 => Err(e),
                        Some(e) => {
                            self.stashed = Some(e);
                            Ok(n)
                        }
                    };
                }
            }
        }
    }

    /// Go's `chunkedReader.Read` (and the transport's trailer read at its end): as much as is there, crossing chunks
    /// while their heads are already read, never waiting for more once it has bytes; the bytes and the error they ended
    /// with.
    fn chunked(&mut self, out: &mut [u8], mut c: Chunk) -> (usize, Option<std::io::Error>) {
        let other = |s: &str| std::io::Error::other(s.to_string());
        let mut n = 0;
        let err = loop {
            if c.check_end {
                if n > 0 && self.avail() < 2 {
                    break None;
                }
                let mut fill_err = None;
                while self.avail() < 2 {
                    match self.fill() {
                        Ok(true) => {}
                        Ok(false) => {
                            fill_err = Some(Self::unexpected_eof());
                            break;
                        }
                        Err(e) => {
                            fill_err = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = fill_err {
                    break Some(e);
                }
                if &self.pending[self.at..self.at + 2] != b"\r\n" {
                    break Some(other("malformed chunked encoding"));
                }
                self.at += 2;
                c.check_end = false;
            }
            if c.left == 0 {
                if n > 0 && !self.pending[self.at..].contains(&b'\n') {
                    break None;
                }
                // the size line: CRLF-ended, at most 4096 bytes (the transport's buffer)
                let line_end = loop {
                    if let Some(i) = self.pending[self.at..].iter().position(|&b| b == b'\n') {
                        break Ok(self.at + i);
                    }
                    if self.avail() >= 4096 {
                        break Err(other("header line too long"));
                    }
                    match self.fill() {
                        Ok(true) => {}
                        Ok(false) => break Err(Self::unexpected_eof()),
                        Err(e) => break Err(e),
                    }
                };
                let line_end = match line_end {
                    Ok(i) => i,
                    Err(e) => break Some(e),
                };
                let raw = self.pending[self.at..=line_end].to_vec();
                self.at = line_end + 1;
                match raw.iter().position(|&b| b == b'\r') {
                    None => break Some(other("chunked line ends with bare LF")),
                    Some(i) if i != raw.len() - 2 => break Some(other("invalid CR in chunked line")),
                    _ => {}
                }
                let mut line = &raw[..raw.len() - 2];
                if line.len() >= 4096 {
                    break Some(other("header line too long"));
                }
                c.excess += line.len() as i64 + 2;
                while let Some((&last, rest)) = line.split_last() {
                    if last != b' ' && last != b'\t' {
                        break;
                    }
                    line = rest;
                }
                if let Some(i) = line.iter().position(|&b| b == b';') {
                    line = &line[..i];
                }
                if line.is_empty() {
                    break Some(other("empty hex number for chunk length"));
                }
                let mut size: u64 = 0;
                let mut bad = None;
                for (i, &b) in line.iter().enumerate() {
                    let d = match b {
                        b'0'..=b'9' => b - b'0',
                        b'a'..=b'f' => b - b'a' + 10,
                        b'A'..=b'F' => b - b'A' + 10,
                        _ => {
                            bad = Some("invalid byte in chunk length");
                            break;
                        }
                    };
                    if i == 16 {
                        bad = Some("http chunk length too large");
                        break;
                    }
                    size = (size << 4) | u64::from(d);
                }
                if let Some(b) = bad {
                    break Some(other(b));
                }
                c.left = size;
                c.excess = (c.excess - 16 - (2 * size.min(i64::MAX as u64 / 4) as i64)).max(0);
                if c.excess > 16 * 1024 {
                    break Some(other("chunked encoding contains too much non-data"));
                }
                if size == 0 {
                    c.done = true;
                    self.framing = Framing::Chunked(c);
                    return (n, self.trailer().err());
                }
                continue;
            }
            if n == out.len() {
                break None;
            }
            if self.avail() == 0 {
                match self.fill() {
                    Ok(true) => {}
                    Ok(false) => break Some(Self::unexpected_eof()),
                    Err(e) => break Some(e),
                }
            }
            let max = usize::try_from(c.left).unwrap_or(usize::MAX);
            let k = {
                let (_, rest) = out.split_at_mut(n);
                self.take(rest, max)
            };
            n += k;
            c.left -= k as u64;
            if c.left == 0 {
                c.check_end = true;
            }
        };
        self.framing = Framing::Chunked(c);
        (n, err)
    }

    /// The transport's trailer read after the last chunk: an empty line, or header lines ending in an empty line within
    /// 4096 bytes.
    fn trailer(&mut self) -> std::io::Result<()> {
        let eof = || std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "http: unexpected EOF reading trailer");
        while self.avail() < 2 {
            if !self.fill()? {
                return Err(eof());
            }
        }
        if &self.pending[self.at..self.at + 2] == b"\r\n" {
            self.at += 2;
            return Ok(());
        }
        loop {
            let window = &self.pending[self.at..self.pending.len().min(self.at + 4096)];
            if let Some(i) = window.windows(4).position(|w| w == b"\r\n\r\n") {
                self.at += i + 4;
                return Ok(());
            }
            if self.avail() >= 4096 {
                return Err(std::io::Error::other("http: suspiciously long trailer after chunked body"));
            }
            if !self.fill()? {
                return Err(eof());
            }
        }
    }
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if let Some((k, s)) = &self.failed {
            return Err(std::io::Error::new(*k, s.clone()));
        }
        if let Some(e) = self.stashed.take() {
            self.failed = Some((e.kind(), e.to_string()));
            return Err(e);
        }
        match self.read_inner(out) {
            Err(e) => {
                self.failed = Some((e.kind(), e.to_string()));
                Err(e)
            }
            r => r,
        }
    }
}

/// Go's `http.Client{Timeout}.Post(url, contentType, body)`, reading at most `limit` bytes of the body. Err is Go's
/// `*url.Error` text.
pub fn post(url: &str, content_type: &str, body: &[u8], timeout: Duration, limit: usize) -> Result<Reply, String> {
    request(&Dial::Tcp, "POST", url, Some((content_type, body)), timeout, limit)
}

/// One request (`method` in capitals; a body with its Content-Type, or none) over `dial`, as Go's client sends it with
/// keep-alives off; at most `limit` bytes of the answer's body read; one deadline over all of it (`http.Client.Timeout`).
pub fn request(
    dial: &Dial,
    method: &str,
    url: &str,
    body: Option<(&str, &[u8])>,
    timeout: Duration,
    limit: usize,
) -> Result<Reply, String> {
    request_ctx(&Ctx::background(), dial, method, url, body, timeout, limit)
}

/// [`request`] under a context (Go's `NewRequestWithContext`): a cancel shuts the connection, so a request that waits
/// for its answer ends at once, with the context's error in Go's words.
pub fn request_ctx(
    ctx: &Ctx,
    dial: &Dial,
    method: &str,
    url: &str,
    body: Option<(&str, &[u8])>,
    timeout: Duration,
    limit: usize,
) -> Result<Reply, String> {
    let headers: Vec<(&str, &str)> = body.iter().map(|(ct, _)| ("Content-Type", *ct)).collect();
    let dial = match dial {
        Dial::Tcp => Dial::Tcp,
        Dial::Unix(p) => Dial::Unix(p),
    };
    let o = Opts { dial, method, url, headers: &headers, body: body.map(|(_, b)| b), tls: None };
    let deadline: Deadline = Rc::new(Cell::new(Instant::now() + timeout));
    let mut resp = open(&o, ctx, &deadline).map_err(|f| {
        url_error(
            method,
            url,
            &match (f, ctx.err()) {
                (Fail::Other(s), None) => s,
                (_, Some(ended)) => ended.into(),
                (Fail::Deadline | Fail::Ctx, None) => "context deadline exceeded (Client.Timeout exceeded while awaiting headers)".into(),
            },
        )
    })?;
    let mut reply = Reply { status: resp.status, status_text: resp.status_text.clone(), ..Reply::default() };
    let mut buf = [0u8; 16384];
    while reply.body.len() < limit {
        let want = (limit - reply.body.len()).min(buf.len());
        match resp.body.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => reply.body.extend_from_slice(&buf[..n]),
            Err(e) => {
                reply.body_err = Some(e.to_string());
                break;
            }
        }
    }
    if resp.encoded {
        reply.body.clear();
        reply.body_err = Some("the answer is compressed (Content-Encoding), which this client does not read".into());
    }
    Ok(reply)
}

/// Go's `url.Error` text for `method` on `url` (`Post "URL": what`).
pub fn go_url_error(method: &str, url: &str, what: &str) -> String {
    url_error(method, url, what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A dialer whose names are `addrs` and whose connections to `silent` addresses never answer (the wait takes the
    /// whole share, as a dropped SYN does); every other address is dialled for real.
    fn dialer(addrs: Vec<SocketAddr>, silent: Vec<SocketAddr>, cap: Duration) -> Dialer {
        Dialer {
            resolve: Arc::new(move |_| Ok(addrs.clone())),
            connect: Arc::new(move |a, share| {
                if silent.contains(a) {
                    std::thread::sleep(share);
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out"));
                }
                TcpStream::connect_timeout(a, share)
            }),
            cap,
        }
    }

    fn deadline(after: Duration) -> Deadline {
        Rc::new(Cell::new(Instant::now() + after))
    }

    fn text(f: Fail) -> String {
        match f {
            Fail::Deadline => "deadline".into(),
            Fail::Ctx => "ctx".into(),
            Fail::Other(s) => s,
        }
    }

    #[test]
    fn a_silent_address_of_one_family_does_not_keep_the_other_family_waiting() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let here = ln.local_addr().unwrap();
        // a documentation address: never dialled for real (the dialer above answers for it)
        let silent: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
        let d = dialer(vec![silent, here], vec![silent], DIAL_CAP);
        let start = Instant::now();
        // the health check's two seconds
        let s = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(2)), &d).map_err(text).unwrap();
        let took = start.elapsed();
        assert_eq!(s.peer_addr().unwrap(), here);
        assert!(took >= DIAL_FALLBACK_DELAY && took < Duration::from_millis(1500), "connected after {took:?}");
    }

    #[test]
    fn a_silent_address_costs_its_share_and_the_next_is_tried() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let here = ln.local_addr().unwrap();
        let silent: SocketAddr = "192.0.2.1:443".parse().unwrap();
        let d = dialer(vec![silent, here], vec![silent], DIAL_CAP);
        let start = Instant::now();
        // two addresses of one family and four seconds: two each
        let s = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(4)), &d).map_err(text).unwrap();
        let took = start.elapsed();
        assert_eq!(s.peer_addr().unwrap(), here);
        assert!(took >= Duration::from_millis(1900) && took < Duration::from_millis(3500), "connected after {took:?}");
    }

    #[test]
    fn the_deadline_the_cap_and_a_cancel_end_the_wait() {
        let silent: SocketAddr = "192.0.2.1:443".parse().unwrap();
        // the request's own time is up: its timeout
        let d = dialer(vec![silent], vec![silent], DIAL_CAP);
        let start = Instant::now();
        let e = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_millis(300)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "deadline");
        assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
        // only the dialer's time is up: a connection that failed, long before the request's timeout
        let d = dialer(vec![silent], vec![silent], Duration::from_millis(300));
        let start = Instant::now();
        let e = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(20)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "dial tcp made-up.example:443: i/o timeout");
        assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
        // a cancel
        let d = dialer(vec![silent], vec![silent], DIAL_CAP);
        let ctx = Ctx::background();
        let c2 = ctx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c2.cancel();
        });
        let start = Instant::now();
        let e = dial_with("made-up.example:443", &ctx, &deadline(Duration::from_secs(20)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "ctx");
        assert!(start.elapsed() < Duration::from_millis(1000), "{:?}", start.elapsed());
    }

    #[test]
    fn when_no_address_connects_the_last_ones_error_is_the_answer() {
        // two ports nothing listens on (held, then let go), one of each family
        let free = |ip: &str| {
            let ln = TcpListener::bind(format!("{ip}:0")).unwrap();
            ln.local_addr().unwrap()
        };
        let (v4, v4b) = (free("127.0.0.1"), free("127.0.0.1"));
        let v6: SocketAddr = format!("[::1]:{}", v4.port()).parse().unwrap();
        for addrs in [vec![v6, v4], vec![v4, v6], vec![v4, v4b]] {
            let d = dialer(addrs.clone(), Vec::new(), DIAL_CAP);
            let e = dial_with("made-up.example:1", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap_err();
            let last = addrs[addrs.len() - 1];
            assert!(e.starts_with(&format!("dial tcp {last}: connect: ")), "{addrs:?}: {e}");
        }
        // a name with no address, and a name that does not resolve
        let d = dialer(Vec::new(), Vec::new(), DIAL_CAP);
        let e = dial_with("made-up.example:1", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "dial tcp: no address");
        let mut d = dialer(Vec::new(), Vec::new(), DIAL_CAP);
        d.resolve = Arc::new(|_| Err(std::io::Error::other("no such host")));
        let e = dial_with("made-up.example:1", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "dial tcp: lookup made-up.example:1: no such host");
    }

    #[test]
    fn an_address_is_not_given_less_than_two_seconds_while_that_much_is_left() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let here = ln.local_addr().unwrap();
        let silent: SocketAddr = "192.0.2.1:443".parse().unwrap();
        // 3 s for two addresses: half would be 1.5 s; the first is given 2 s and the second what is left
        let d = dialer(vec![silent, here], vec![silent], DIAL_CAP);
        let start = Instant::now();
        let s = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(3)), &d).map_err(text).unwrap();
        let took = start.elapsed();
        assert_eq!(s.peer_addr().unwrap(), here);
        assert!(took >= Duration::from_millis(1900) && took < Duration::from_millis(2900), "connected after {took:?}");
        // less than 2 s in all: the first address has all of it, as in Go, and then the request's time is up
        let d = dialer(vec![silent, here], vec![silent], DIAL_CAP);
        let e = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_millis(600)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "deadline");
    }

    /// A dialer whose addresses are made up: `fate` says how each one ends (after a wait, refused or connected to
    /// `target`).
    fn fated(addrs: Vec<SocketAddr>, fate: impl Fn(&SocketAddr) -> (Duration, Option<SocketAddr>) + Send + Sync + 'static) -> Dialer {
        Dialer {
            resolve: Arc::new(move |_| Ok(addrs.clone())),
            connect: Arc::new(move |a, share| {
                let (wait, target) = fate(a);
                std::thread::sleep(wait.min(share));
                match target {
                    Some(t) if wait <= share => TcpStream::connect_timeout(&t, share),
                    Some(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out")),
                    None => Err(std::io::Error::from_raw_os_error(libc::ECONNREFUSED)),
                }
            }),
            cap: DIAL_CAP,
        }
    }

    #[test]
    fn the_error_is_the_last_addresses_whichever_family_ends_first() {
        // the first family's one address takes 700 ms to refuse; the other family's, started beside it after 300 ms,
        // refuses at once and so ends first: the answer is still the error of the last address in the resolver's order
        let v6: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
        let v4: SocketAddr = "192.0.2.1:443".parse().unwrap();
        let slow = |first: SocketAddr| move |a: &SocketAddr| (if *a == first { Duration::from_millis(700) } else { Duration::ZERO }, None);
        for addrs in [vec![v6, v4], vec![v4, v6]] {
            let d = fated(addrs.clone(), slow(addrs[0]));
            let start = Instant::now();
            let e = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap_err();
            assert_eq!(e, format!("dial tcp {}: connect: connection refused", addrs[1]), "{addrs:?}");
            // not before both families are through
            assert!(start.elapsed() >= Duration::from_millis(650), "{:?}", start.elapsed());
        }
    }

    #[test]
    fn fifty_addresses_and_only_one_family() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let here = ln.local_addr().unwrap();
        // forty-nine addresses of one family that refuse, then one that listens: all tried in order, in one thread
        for v6 in [false, true] {
            let made_up = |n: u16| -> SocketAddr {
                if v6 { format!("[2001:db8::{:x}]:443", n + 1) } else { format!("192.0.2.{}:443", n + 1) }.parse().unwrap()
            };
            let mut addrs: Vec<SocketAddr> = (0..49).map(made_up).collect();
            addrs.push(made_up(49));
            let last = addrs[49];
            let tried = Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = tried.clone();
            let d = fated(addrs.clone(), move |a| {
                seen.lock().unwrap().push(*a);
                (Duration::ZERO, (*a == last).then_some(here))
            });
            let start = Instant::now();
            let s = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap();
            assert_eq!(s.peer_addr().unwrap(), here);
            assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
            assert_eq!(*tried.lock().unwrap(), addrs);
        }
        // fifty that stay silent: each has its 2 s while the time lasts, and the request's time ends the wait
        let addrs: Vec<SocketAddr> = (0..50).map(|n| format!("192.0.2.{}:443", n + 1).parse().unwrap()).collect();
        let tried = Arc::new(std::sync::Mutex::new(0));
        let seen = tried.clone();
        let d = fated(addrs, move |_| {
            *seen.lock().unwrap() += 1;
            (Duration::from_secs(3600), Some("192.0.2.99:1".parse().unwrap()))
        });
        let start = Instant::now();
        let e = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_millis(2500)), &d).map_err(text).unwrap_err();
        assert_eq!(e, "deadline");
        assert!(start.elapsed() < Duration::from_millis(3500), "{:?}", start.elapsed());
        assert_eq!(*tried.lock().unwrap(), 2);
    }

    #[test]
    fn a_connection_made_after_another_won_is_closed() {
        use std::io::Read;
        let won = TcpListener::bind("127.0.0.1:0").unwrap();
        let late = TcpListener::bind("127.0.0.1:0").unwrap();
        let (won_at, late_at) = (won.local_addr().unwrap(), late.local_addr().unwrap());
        // the first family's address connects, but only after the other family's, started beside it, has won
        let slow: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
        let quick: SocketAddr = "192.0.2.1:443".parse().unwrap();
        let d =
            fated(
                vec![slow, quick],
                move |a| if *a == slow { (Duration::from_millis(700), Some(late_at)) } else { (Duration::ZERO, Some(won_at)) },
            );
        let s = dial_with("made-up.example:443", &Ctx::background(), &deadline(Duration::from_secs(5)), &d).map_err(text).unwrap();
        assert_eq!(s.peer_addr().unwrap(), won_at);
        // the late connection was made and dropped: its far end reads the end, no socket is left open behind the caller
        let (mut far, _) = late.accept().unwrap();
        far.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert_eq!(far.read(&mut [0u8; 1]).unwrap(), 0);
    }
}
