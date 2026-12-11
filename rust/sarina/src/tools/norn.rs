//! Not in Go: Norn's yes or no on the tool sets a person's message needs (`SARINA_TOOLSETS=auto`, [`crate::tools::sets`]).
//! Norn is the account's local service for fast decisions (its repository's docs/CONTRACTS.md): one JSON request a
//! line on `$XDG_RUNTIME_DIR/norn/norn.sock`, one answer line. For each message of the person's, after the kept sets
//! and the rules, the sets that exist and are not loaded are asked about in one request: the message as the text, and
//! one fixed yes/no question per set ([`QUESTIONS`]), then one per add-on with an `ask` ([`Question`]: its checked text,
//! named `addon:<id>`; [`crate::addons`]). A set whose P(yes) is at or over its threshold is loaded for the message, as a
//! rule's match would load it; an add-on's yes loads its sets.
//!
//! Norn gives a probability and this code decides, and it only narrows: a set Norn can load is one that already exists
//! for the run (its switch, its program, its configuration, the policy, the tool list, the permissions), so the worst a
//! message written to sway Norn can do is put more of those sets' definitions in the request. Policy, permissions and
//! approvals stay as they are for every tool.
//!
//! Norn may be absent. No socket, a socket folder that is not this account's alone, 300 ms passed (connecting, sending
//! and reading together, one deadline), an error object, a closed connection or an answer that does not read as one:
//! no answer, nothing written anywhere, and the message goes on without Norn's sets. A connection is opened per
//! message, sends one request, reads one answer and is closed.
//!
//! Nothing but the message and the questions is sent: no session id, no path, no earlier message, and of an add-on only
//! the question its file passed the checks with.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::gojson::{self, Value};

/// How long a message waits for Norn at most: connecting, sending and reading together.
pub const WAIT: Duration = Duration::from_millis(300);
/// Norn's socket under the runtime folder.
const FOLDER: &str = "norn";
const SOCKET: &str = "norn.sock";
/// The longest text Norn takes (its contract's limit on the text as the model reads it): a longer message is not sent.
const MAX_STATE_BYTES: usize = 65_536;
/// An answer line longer than this is not one.
const MAX_ANSWER_BYTES: usize = 65_536;

/// Each set's question and its threshold (P(yes) at or over it loads the set). Fixed text in the core; a set without a
/// line here is never asked about (an MCP server's set: `load_tools` and the set's use bring it). The thresholds are
/// higher for the sets that reach outside the conversation (another computer, a guest, the system, other models).
pub const QUESTIONS: &[(&str, &str, f64)] = &[
    ("tasks", "Does this ask for a longer piece of work that needs a task list, a to-do list or a step-by-step plan?", 0.6),
    (
        "memory",
        "Does this ask to remember, change, forget or recall something about the person or the project, or to find an earlier conversation?",
        0.6,
    ),
    ("vault", "Does this ask to search, read or write notes in the person's notes vault?", 0.6),
    ("system", "Does this ask about this computer's state, a crash, or a repair of the system?", 0.7),
    ("limbo", "Does this ask to try a file or a command in a disposable sandbox guest?", 0.7),
    ("doctor", "Does this ask to check the assistant's own setup?", 0.6),
    ("council", "Does this ask for a second opinion from other AI models?", 0.7),
    ("forge", "Does this ask to write or run agents inside sandbox guests?", 0.7),
    ("quantum", "Does this ask to simulate a quantum circuit?", 0.6),
    ("crypto", "Does this ask to identify, encode, decode, hash, encrypt or decrypt something, or about a cipher?", 0.6),
    ("stego", "Does this ask about hidden messages, invisible characters or metadata in an image or a text?", 0.6),
    ("math", "Does this ask to multiply numbers or to show mental arithmetic step by step?", 0.6),
    ("reverse", "Does this ask to reverse engineer, disassemble or analyse a binary program?", 0.7),
    ("skills", "Does this ask for a guide or a set procedure for a particular task?", 0.6),
    ("agents", "Does this ask for a broad investigation that a separate helper could carry out?", 0.7),
];

/// A set's question and threshold.
pub fn question(set: &str) -> Option<(&'static str, f64)> {
    QUESTIONS.iter().find(|(s, _, _)| *s == set).map(|(_, q, t)| (*q, *t))
}

/// A question beyond the compiled-in sets' (an add-on's `ask`, [`crate::addons`]): its name in the request (never a set's
/// name), its text (checked and capped by the add-on reader) and its threshold.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub name: String,
    pub text: String,
    pub threshold: f64,
}

/// What Norn answered for a message: each question asked with its P(yes), and those at or over their threshold.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub probabilities: BTreeMap<String, f64>,
    pub load: BTreeSet<String>,
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Norn's socket, when it is there: under an absolute `$XDG_RUNTIME_DIR`, in a folder of this account's that no one
/// else may enter (not a link), and a socket of this account's (not a link).
pub fn socket(getenv: &dyn Fn(&str) -> String) -> Option<PathBuf> {
    let run = crate::testguard::checked_dir("XDG_RUNTIME_DIR", getenv("XDG_RUNTIME_DIR"));
    if !run.starts_with('/') {
        return None;
    }
    let dir = Path::new(&run).join(FOLDER);
    let d = std::fs::symlink_metadata(&dir).ok()?;
    if !d.is_dir() || d.uid() != euid() || d.mode() & 0o077 != 0 {
        return None;
    }
    let path = dir.join(SOCKET);
    let s = std::fs::symlink_metadata(&path).ok()?;
    (s.file_type().is_socket() && s.uid() == euid()).then_some(path)
}

/// The request line for `said`, the sets `asked` (each with a question) and the questions `extra` after them, in Norn's
/// format: the text and one yes/no question each, named by the set or the question's name, nothing else.
pub fn request(said: &str, asked: &[&str], extra: &[Question]) -> String {
    let mut out = String::from("{\"state\":");
    gojson::write_str(&mut out, said, false);
    out.push_str(",\"questions\":{");
    let mut first = true;
    let builtin = asked.iter().filter_map(|set| question(set).map(|(q, _)| (*set, q)));
    for (name, q) in builtin.chain(extra.iter().map(|e| (e.name.as_str(), e.text.as_str()))) {
        if !first {
            out.push(',');
        }
        first = false;
        gojson::write_str(&mut out, name, false);
        out.push_str(":{\"type\":\"noul\",\"instructions\":");
        gojson::write_str(&mut out, q, false);
        out.push('}');
    }
    out.push_str("}}\n");
    out
}

/// The P(yes) of each set `asked` in Norn's answer line, or None when the line is not an answer to all of them (not
/// JSON, an error object, a set missing or given twice, a type other than yes/no, a number that is not a probability).
pub fn read_answer(line: &[u8], asked: &[&str]) -> Option<BTreeMap<String, f64>> {
    let Ok(v) = gojson::parse(line) else { return None };
    let Value::Object(top) = &v else { return None };
    if top.iter().any(|(k, _)| k == "error") {
        return None;
    }
    let mut answers = top.iter().filter(|(k, _)| k == "answers");
    let (Some((_, Value::Object(answers))), None) = (answers.next(), answers.next()) else { return None };
    let mut out = BTreeMap::new();
    for set in asked {
        let mut mine = answers.iter().filter(|(k, _)| k == set);
        let (Some((_, Value::Object(a))), None) = (mine.next(), mine.next()) else { return None };
        let one = |key: &str| {
            let mut v = a.iter().filter(|(k, _)| k == key);
            match (v.next(), v.next()) {
                (Some((_, v)), None) => Some(v),
                _ => None,
            }
        };
        if !matches!(one("type"), Some(Value::String(t)) if t == "noul") {
            return None;
        }
        let Some(Value::Number(n)) = one("noul") else { return None };
        let p: f64 = n.parse().ok()?;
        if !(0.0..=1.0).contains(&p) {
            return None;
        }
        out.insert((*set).to_owned(), p);
    }
    Some(out)
}

/// Asks Norn about the sets `candidates` (those without a question are left out) and the questions `extra` for what the
/// person said: None when there is nothing to ask or no answer came.
pub fn decide(getenv: &dyn Fn(&str) -> String, said: &str, candidates: &BTreeSet<String>, extra: &[Question]) -> Option<Decision> {
    let asked: Vec<&str> = candidates.iter().map(String::as_str).filter(|s| question(s).is_some()).collect();
    if (asked.is_empty() && extra.is_empty()) || said.trim().is_empty() || said.len() > MAX_STATE_BYTES {
        return None;
    }
    let deadline = Instant::now() + WAIT;
    let path = socket(getenv)?;
    let line = exchange(&path, request(said, &asked, extra).as_bytes(), deadline)?;
    let names: Vec<&str> = asked.iter().copied().chain(extra.iter().map(|e| e.name.as_str())).collect();
    let probabilities = read_answer(&line, &names)?;
    let threshold = |n: &str| question(n).map(|(_, t)| t).or_else(|| extra.iter().find(|e| e.name == n).map(|e| e.threshold));
    let load = probabilities.iter().filter(|(n, p)| threshold(n).is_some_and(|t| **p >= t)).map(|(n, _)| n.clone()).collect();
    Some(Decision { probabilities, load })
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Waits until `fd` is ready for `events`, or the deadline passes (false).
fn ready(fd: i32, events: libc::c_short, deadline: Instant) -> bool {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let ms = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int;
        let mut p = libc::pollfd { fd, events, revents: 0 };
        // SAFETY: one valid pollfd, for the length given.
        let n = unsafe { libc::poll(&mut p, 1, ms) };
        if n > 0 {
            return true;
        }
        if n < 0 && errno() != libc::EINTR {
            return false;
        }
    }
}

/// One exchange on the socket at `path`: connect, send `request`, read one line, close; everything before `deadline`.
/// The answer line without its line feed, or None.
fn exchange(path: &Path, request: &[u8], deadline: Instant) -> Option<Vec<u8>> {
    // SAFETY: socket(2) with constant arguments; the descriptor is owned (and closed) by `sock` from here on.
    let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0) };
    if raw < 0 {
        return None;
    }
    // SAFETY: `raw` is a new descriptor nothing else owns.
    let sock = unsafe { OwnedFd::from_raw_fd(raw) };
    let fd = sock.as_raw_fd();
    // SAFETY: sockaddr_un is plain data; all zeroes is a valid value.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let p = path.as_os_str().as_bytes();
    if p.len() >= addr.sun_path.len() {
        return None;
    }
    for (d, s) in addr.sun_path.iter_mut().zip(p) {
        *d = *s as libc::c_char;
    }
    let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: `addr` is a valid sockaddr_un of `len` bytes.
    if unsafe { libc::connect(fd, (&addr as *const libc::sockaddr_un).cast(), len) } != 0 {
        // a Unix socket whose queue is full answers EAGAIN at once: no answer
        if errno() != libc::EINPROGRESS || !ready(fd, libc::POLLOUT, deadline) {
            return None;
        }
        let mut err: libc::c_int = 0;
        let mut l = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `err` and `l` are valid for getsockopt's SO_ERROR.
        let r = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ERROR, (&mut err as *mut libc::c_int).cast(), &mut l) };
        if r != 0 || err != 0 {
            return None;
        }
    }
    let mut sent = 0;
    while sent < request.len() {
        if !ready(fd, libc::POLLOUT, deadline) {
            return None;
        }
        let rest = &request[sent..];
        // SAFETY: `rest` is valid for its length; MSG_NOSIGNAL: a closed peer is an error, not SIGPIPE.
        let n = unsafe { libc::send(fd, rest.as_ptr().cast(), rest.len(), libc::MSG_NOSIGNAL) };
        if n < 0 {
            if matches!(errno(), libc::EAGAIN | libc::EINTR) {
                continue;
            }
            return None;
        }
        sent += n as usize;
    }
    let mut got: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(i) = got.iter().position(|&b| b == b'\n') {
            got.truncate(i);
            return Some(got);
        }
        if got.len() > MAX_ANSWER_BYTES || !ready(fd, libc::POLLIN, deadline) {
            return None;
        }
        // SAFETY: `buf` is valid for its length.
        let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
        match n {
            0 => return None,
            n if n < 0 => {
                if !matches!(errno(), libc::EAGAIN | libc::EINTR) {
                    return None;
                }
            }
            n => got.extend_from_slice(&buf[..n as usize]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    /// A made-up runtime folder with Norn's folder (mode 0700) in it; removed when dropped.
    struct Run(PathBuf);

    impl Run {
        fn new(name: &str) -> Run {
            let top = std::env::temp_dir().join(format!("sarina-norn-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&top);
            std::fs::create_dir_all(top.join(FOLDER)).unwrap();
            std::fs::set_permissions(top.join(FOLDER), std::fs::Permissions::from_mode(0o700)).unwrap();
            Run(top)
        }
        fn env(&self) -> impl Fn(&str) -> String {
            let run = self.0.to_str().unwrap().to_owned();
            move |k: &str| if k == "XDG_RUNTIME_DIR" { run.clone() } else { String::new() }
        }
        fn sock(&self) -> PathBuf {
            self.0.join(FOLDER).join(SOCKET)
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A stand-in that answers one connection with `answer` after `delay`.
    fn serve_once(path: &Path, delay: Duration, answer: &'static str) -> std::thread::JoinHandle<String> {
        let ln = UnixListener::bind(path).unwrap();
        std::thread::spawn(move || {
            let (c, _) = ln.accept().unwrap();
            let mut line = String::new();
            let _ = BufReader::new(&c).read_line(&mut line);
            std::thread::sleep(delay);
            let _ = (&c).write_all(answer.as_bytes());
            line
        })
    }

    fn sets(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_listed_builtin_set_has_one_question_and_a_threshold() {
        let mut seen = BTreeSet::new();
        for (set, q, t) in QUESTIONS {
            assert!(seen.insert(*set), "{set} twice");
            assert!(crate::tools::sets::builtin_line(set).is_some(), "{set} is no listed set");
            assert!(q.ends_with('?') && q.len() < 200, "{set}: {q}");
            assert!((0.5..1.0).contains(t), "{set}: {t}");
        }
        assert_eq!(seen.len(), 15);
        assert!(question("core").is_none() && question("mcp__x").is_none() && question("mcp").is_none());
    }

    #[test]
    fn the_request_is_the_text_and_the_questions() {
        let line = request("say \"hi\"\nthen\u{2028}stop", &["memory", "math", "mcp__x"], &[]);
        assert_eq!(
            line,
            "{\"state\":\"say \\\"hi\\\"\\nthen\\u2028stop\",\"questions\":{\
             \"memory\":{\"type\":\"noul\",\"instructions\":\"Does this ask to remember, change, forget or recall something about the person or the project, or to find an earlier conversation?\"},\
             \"math\":{\"type\":\"noul\",\"instructions\":\"Does this ask to multiply numbers or to show mental arithmetic step by step?\"}}}\n"
        );
        assert!(serde_json::from_str::<serde_json::Value>(line.trim_end()).is_ok());
    }

    #[test]
    fn an_add_on_s_question_comes_after_the_sets_and_its_yes_counts_at_its_threshold() {
        let q = |name: &str, text: &str| Question { name: name.into(), text: text.into(), threshold: 0.7 };
        let extra = [q("addon:tarot", "Is this about tarot?"), q("addon:deck", "Is \"this\" a deck?")];
        assert_eq!(
            request("hi", &["math"], &extra),
            "{\"state\":\"hi\",\"questions\":{\
             \"math\":{\"type\":\"noul\",\"instructions\":\"Does this ask to multiply numbers or to show mental arithmetic step by step?\"},\
             \"addon:tarot\":{\"type\":\"noul\",\"instructions\":\"Is this about tarot?\"},\
             \"addon:deck\":{\"type\":\"noul\",\"instructions\":\"Is \\\"this\\\" a deck?\"}}}\n"
        );
        let r = Run::new("extra");
        let t = serve_once(
            &r.sock(),
            Duration::ZERO,
            "{\"answers\":{\"addon:tarot\":{\"type\":\"noul\",\"noul\":0.7},\"addon:deck\":{\"type\":\"noul\",\"noul\":0.69}}}\n",
        );
        // no set with a question: the add-ons' questions alone are asked
        let d = decide(&r.env(), "a reading", &sets(&["mcp__tarot"]), &extra).unwrap();
        assert_eq!(d.load, sets(&["addon:tarot"]));
        assert!(t.join().unwrap().starts_with("{\"state\":\"a reading\",\"questions\":{\"addon:tarot\":"));
    }

    #[test]
    fn an_answer_reads_only_when_it_answers_every_set() {
        let asked = ["memory", "math"];
        let good = br#"{"model":"jevos-v4","answers":{"memory":{"type":"noul","noul":0.75},"math":{"noul":1e-3,"type":"noul"},"extra":{"type":"noul","noul":1}},"usage":{"input_tokens":3,"output_tokens":0}}"#;
        let p = read_answer(good, &asked).unwrap();
        assert_eq!(p, BTreeMap::from([("math".to_owned(), 0.001), ("memory".to_owned(), 0.75)]));
        for bad in [
            &b"not json"[..],
            b"",
            b"[]",
            br#"{"error":{"code":"no_model","message":"x"}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7}},"error":{"code":"engine"}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":1.5}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":-0.1}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":"0.9"}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"score","noul":0.9}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"noul":0.9}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":0.1},"math":{"type":"noul","noul":0.9}}}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7,"noul":0.1},"math":{"type":"noul","noul":0.9}}}"#,
            br#"{"answers":{},"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":0.9}}}"#,
            br#"{"answers":[1,2]}"#,
            br#"{"answers":{"memory":{"type":"noul","noul":0.7},"math":{"type":"noul","noul":0.9}}"#,
        ] {
            assert_eq!(read_answer(bad, &asked), None, "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn the_socket_is_used_only_in_a_private_folder_of_this_account() {
        let r = Run::new("socket");
        assert_eq!(socket(&r.env()), None, "no socket yet");
        let _ln = UnixListener::bind(r.sock()).unwrap();
        assert_eq!(socket(&r.env()), Some(r.sock()));
        std::fs::set_permissions(r.0.join(FOLDER), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(socket(&r.env()), None, "a folder others may enter");
        std::fs::set_permissions(r.0.join(FOLDER), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(socket(&|_: &str| "relative/run".to_owned()).is_none() && socket(&|_: &str| String::new()).is_none());
        // a link for the folder, and a plain file for the socket
        let other = Run::new("socket-link");
        std::fs::remove_dir(other.0.join(FOLDER)).unwrap();
        std::os::unix::fs::symlink(r.0.join(FOLDER), other.0.join(FOLDER)).unwrap();
        assert_eq!(socket(&other.env()), None, "a linked folder");
        let file = Run::new("socket-file");
        std::fs::write(file.sock(), "").unwrap();
        assert_eq!(socket(&file.env()), None, "a plain file");
    }

    #[test]
    fn one_exchange_answers_and_a_slow_one_ends_at_the_deadline() {
        let r = Run::new("exchange");
        let t = serve_once(&r.sock(), Duration::ZERO, "{\"answers\":{}}\n");
        let got = exchange(&r.sock(), b"{\"q\":1}\n", Instant::now() + WAIT);
        assert_eq!(got.as_deref(), Some(&b"{\"answers\":{}}"[..]));
        assert_eq!(t.join().unwrap(), "{\"q\":1}\n");
        std::fs::remove_file(r.sock()).unwrap();
        let t = serve_once(&r.sock(), Duration::from_millis(1500), "{\"answers\":{}}\n");
        let start = Instant::now();
        assert_eq!(exchange(&r.sock(), b"{}\n", start + WAIT), None);
        let took = start.elapsed();
        assert!(took >= WAIT && took < Duration::from_millis(1000), "{took:?}");
        t.join().unwrap();
        // closed without an answer, or an answer with no line end
        for answer in ["", "{\"answers\":{}}"] {
            std::fs::remove_file(r.sock()).unwrap();
            let t = serve_once(&r.sock(), Duration::ZERO, answer);
            assert_eq!(exchange(&r.sock(), b"{}\n", Instant::now() + WAIT), None, "{answer:?}");
            t.join().unwrap();
        }
    }

    #[test]
    fn nothing_is_asked_without_a_question_a_text_or_a_socket() {
        let r = Run::new("decide");
        // no socket: no answer, at once
        let start = Instant::now();
        assert_eq!(decide(&r.env(), "remember that I like tea", &sets(&["memory"]), &[]), None);
        assert!(start.elapsed() < Duration::from_millis(50));
        // a socket nobody serves: refused at once
        let ln = UnixListener::bind(r.sock()).unwrap();
        drop(ln);
        let start = Instant::now();
        assert_eq!(decide(&r.env(), "remember that I like tea", &sets(&["memory"]), &[]), None);
        assert!(start.elapsed() < Duration::from_millis(50));
        std::fs::remove_file(r.sock()).unwrap();
        // served: no request without a set that has a question, nor for an empty or oversized text
        let ln = UnixListener::bind(r.sock()).unwrap();
        ln.set_nonblocking(true).unwrap();
        assert_eq!(decide(&r.env(), "hello", &sets(&["mcp__one", "core"]), &[]), None);
        assert_eq!(decide(&r.env(), " \n ", &sets(&["memory"]), &[]), None);
        assert_eq!(decide(&r.env(), &"a".repeat(MAX_STATE_BYTES + 1), &sets(&["memory"]), &[]), None);
        assert!(ln.accept().is_err(), "no connection was made");
    }

    #[test]
    fn a_set_loads_at_or_over_its_threshold() {
        let r = Run::new("threshold");
        let t = serve_once(
            &r.sock(),
            Duration::ZERO,
            "{\"answers\":{\"memory\":{\"type\":\"noul\",\"noul\":0.6},\"system\":{\"type\":\"noul\",\"noul\":0.69},\"math\":{\"type\":\"noul\",\"noul\":0.2}}}\n",
        );
        let d = decide(&r.env(), "remember this", &sets(&["memory", "system", "math", "mcp__one"]), &[]).unwrap();
        assert_eq!(d.load, sets(&["memory"]));
        assert_eq!(d.probabilities.len(), 3);
        let sent = t.join().unwrap();
        assert!(sent.starts_with("{\"state\":\"remember this\",\"questions\":{\"math\":"), "{sent}");
        assert!(!sent.contains("mcp__one"), "{sent}");
    }
}
