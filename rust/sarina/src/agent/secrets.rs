//! Go: `go/agent/secrets.go`. Secrets she read never come back out in an answer: values assigned to password-, secret-,
//! token- and key-like names in this session's tool output are blanked in every later answer of the session and in a reply
//! as it streams.
//!
//! Two departures from the Go code, both on purpose. Go looked only at the tool output of the prompt being answered, so
//! a follow-up prompt could have a value repeated in clear; here the whole session's tool output counts. And Go took
//! every name that holds `pass`, `token` or `auth` anywhere for a credential, so `Author: Jane`, `"max_tokens": 4096`
//! and `authentication: enabled` had "Jane", "4096" and "enabled" blanked wherever an answer used them; here the name
//! decides ([`secret_name`]): an ordinary word that merely holds one of the short keywords is no credential, and
//! everything else still is.

use std::sync::LazyLock;

use regex::Regex;

use crate::goany::Any;
use crate::gojson;
use crate::goregexp;
use crate::gotext::{equal_fold, trim_space};
use crate::session::Message;

/// A setting whose name holds a credential keyword: the name (1) and the value (2). The pattern is the broad first
/// pass; [`secret_name`] decides.
static SECRET_ASSIGN_RE: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(
        r#"(?im)^[ \t]*(?:export[ \t]+)?["']?([\w.-]*(?:pass(?:word|wd|phrase)?|secret|token|api[_-]?key|private[_-]?key|credential|auth)[\w.-]*)["']?[ \t]*[=:][ \t]*["']?([^\s"'#,;]{4,})"#,
    )
    .expect("secret pattern")
});

/// Keywords that make a name a credential's wherever they stand in it (`PGPASSWORD`, `clientSecret`, `rootpassword`),
/// compared with the name in lower case and without its separators.
const ALWAYS: &[&str] = &["password", "passwd", "passphrase", "secret", "apikey", "privatekey", "credential"];

/// Ordinary words that hold `pass`.
const PASS_WORDS: &[&str] = &[
    "bypass",
    "bypassed",
    "bypasses",
    "compass",
    "encompass",
    "surpass",
    "trespass",
    "overpass",
    "underpass",
    "passes",
    "passed",
    "passing",
    "passage",
    "passenger",
    "passengers",
    "passive",
    "passthrough",
];

/// A last word that says the setting describes the credential and does not hold it (`token_type: bearer`,
/// `auth_method: basic`).
const DESCRIBES: &[&str] = &["type", "types", "method", "methods", "mode", "scheme", "enabled", "required", "provider", "backend"];

/// Words that make a number a count or a limit, not a credential (`token_count: 1234`, `max_token: 4096`).
const MEASURES: &[&str] = &[
    "count", "counts", "limit", "limits", "max", "min", "total", "num", "budget", "usage", "used", "size", "length", "len", "window",
    "ttl", "expiry", "expires", "timeout",
];

/// What one word of a name says about it.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Word {
    /// no keyword in it, or an ordinary word that holds one (`author`, `tokenizer`, `bypass`)
    Plain,
    /// `tokens`: a credential unless the value is a number (`max_tokens: 4096`, but `API_TOKENS=abc123`)
    Counted,
    Credential,
}

fn word(w: &str) -> Word {
    let mut out = Word::Plain;
    if w.contains("token") && !w.contains("tokeniz") && !w.contains("tokenis") {
        out = if w.ends_with("tokens") { Word::Counted } else { Word::Credential };
    }
    let author = w.contains("author") && !w.contains("authorization") && !w.contains("authorisation");
    if w.contains("auth") && !author && !w.contains("authentic") && w != "authn" && w != "authz" {
        out = Word::Credential;
    }
    if w.contains("pass") && !PASS_WORDS.contains(&w) {
        out = Word::Credential;
    }
    out
}

/// The words of a name in lower case: split at `_`, `.`, `-` and where a capital follows a small letter, a number at a
/// word's end taken off (`accessToken2` is access, token).
fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut small = false;
    for c in name.chars() {
        if matches!(c, '_' | '.' | '-') || (small && c.is_ascii_uppercase()) {
            out.push(std::mem::take(&mut cur));
        }
        small = c.is_ascii_lowercase();
        if !matches!(c, '_' | '.' | '-') {
            cur.push(c.to_ascii_lowercase());
        }
    }
    out.push(cur);
    out.iter().map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned()).filter(|w| !w.is_empty()).collect()
}

fn is_number(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.') && v.bytes().filter(|b| *b == b'.').count() <= 1
}

/// Whether a setting's name is a credential's, given the value it holds. A name with one of the long keywords always
/// is. One of the short ones (`pass`, `token`, `auth`) makes it one unless it stands in an ordinary word (author,
/// authentication, tokenizer, compass), the name's last word says it describes the credential (`token_type`), or the
/// value is a number and the name counts or limits (`max_tokens`, `token_count`). A name this does not know is a
/// credential's: only what is listed as ordinary is let through.
pub fn secret_name(name: &str, value: &str) -> bool {
    let flat: String = name.chars().filter(|c| !matches!(c, '_' | '.' | '-')).map(|c| c.to_ascii_lowercase()).collect();
    if ALWAYS.iter().any(|k| flat.contains(k)) {
        return true;
    }
    let words = words(name);
    let kinds: Vec<Word> = words.iter().map(|w| word(w)).collect();
    let number = is_number(value);
    if !kinds.contains(&Word::Credential) {
        return kinds.contains(&Word::Counted) && !number;
    }
    if words.last().is_some_and(|w| DESCRIBES.contains(&w.as_str())) {
        return false;
    }
    !(number && words.iter().any(|w| MEASURES.contains(&w.as_str())))
}

/// Go's `secretValues`: the values of secret-looking settings in tool output, longest first. Go's sort is not stable; for up
/// to twelve values it is an insertion sort, which is, so values of the same length keep their order as here.
pub fn secret_values(texts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for t in texts {
        for c in SECRET_ASSIGN_RE.captures_iter(t) {
            let v = &c[2];
            if seen.contains(v)
                || v.starts_with("[REDACTED")
                || v.starts_with('$')
                || equal_fold(v, "true")
                || equal_fold(v, "false")
                || equal_fold(v, "null")
                || !secret_name(&c[1], v)
            {
                continue;
            }
            seen.insert(v.to_owned());
            out.push(v.to_owned());
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.len()));
    out
}

fn tool_output_texts(msgs: &[Message]) -> Vec<String> {
    msgs.iter().filter(|m| m.role == "tool").flat_map(|m| tool_texts(&m.content)).collect()
}

/// The secret values a session's tool output holds, longest first: what [`hide`] blanks.
pub fn session_secrets(msgs: &[Message]) -> Vec<String> {
    secret_values(&tool_output_texts(msgs))
}

/// `text` with every one of `secrets` blanked wherever it appears, and whether any was.
pub fn hide(text: &str, secrets: &[String]) -> (String, bool) {
    let mut text = text.to_owned();
    let mut changed = false;
    for v in secrets {
        if text.contains(v.as_str()) {
            text = text.replace(v.as_str(), "[hidden]");
            changed = true;
        }
    }
    (text, changed)
}

/// Go's `hideSecretsRead`: secret values from the tool output in `msgs` blanked wherever they appear in the answer, and
/// whether any was. The run passes the whole session, Go passed the messages of the prompt being answered.
pub fn hide_secrets_read(answer: &str, msgs: &[Message]) -> (String, bool) {
    hide(answer, &session_secrets(msgs))
}

/// Go's `toolTexts`: a tool result as the patterns can read it: the text itself, then, when it is JSON, every string inside
/// it (Go walks an object in random order; here in key order).
pub fn tool_texts(content: &str) -> Vec<String> {
    let mut out = vec![content.to_owned()];
    let t = trim_space(content);
    if !(t.starts_with('{') || t.starts_with('[')) {
        return out;
    }
    let (v, err) = gojson::unmarshal_any(t.as_bytes());
    if err.is_some() {
        return out;
    }
    // without recursion: a result may nest as deep as JSON allows
    let mut stack: Vec<&Any> = vec![&v];
    while let Some(x) = stack.pop() {
        match x {
            Any::String(s) => out.push(s.clone()),
            Any::Object(m) => stack.extend(m.values().rev()),
            Any::Array(a) => stack.extend(a.iter().rev()),
            _ => {}
        }
    }
    out
}

/// Go's `streamRedactor`: a streamed reply with secret values hidden as it goes, the last len(longest)-1 bytes held back so
/// a secret is always whole when it is replaced.
#[derive(Debug)]
pub struct StreamRedactor {
    secrets: Vec<String>,
    hold: usize,
    pending: String,
}

impl StreamRedactor {
    /// None when the session's tool output holds no secret values.
    pub fn new(msgs: &[Message]) -> Option<StreamRedactor> {
        let vals = session_secrets(msgs);
        let hold = vals.first()?.len() - 1;
        Some(StreamRedactor { secrets: vals, hold, pending: String::new() })
    }

    pub fn push(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        for v in &self.secrets {
            self.pending = self.pending.replace(v.as_str(), "[hidden]");
        }
        if self.pending.len() <= self.hold {
            return String::new();
        }
        let mut cut = self.pending.len() - self.hold;
        while cut > 0 && !self.pending.is_char_boundary(cut) {
            cut -= 1;
        }
        let rest = self.pending.split_off(cut);
        std::mem::replace(&mut self.pending, rest)
    }

    pub fn flush(&mut self) -> String {
        let mut out = std::mem::take(&mut self.pending);
        for v in &self.secrets {
            out = out.replace(v.as_str(), "[hidden]");
        }
        out
    }
}
