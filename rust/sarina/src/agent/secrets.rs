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

/// A setting whose name holds a credential keyword: the name (1), a scheme's word before the value where there is one
/// (2, `Authorization: Bearer ...`) and the value (3). The pattern is the broad first pass; [`secret_name`] decides.
const SETTING: &str = r#"["']?([\w.-]*(?:pass(?:word|wd|phrase)?|pwd|secret|token|api[_-]?key|private[_-]?key|credential|auth)[\w.-]*)["']?[ \t]*[=:][ \t]*["']?(?:(bearer|basic|digest|negotiate|ntlm|token)[ \t]+)?([^\s"'#,;]{4,})"#;

/// A setting at the start of a line, as Go's pattern wanted it.
static SECRET_ASSIGN_RE: LazyLock<Regex> =
    LazyLock::new(|| goregexp::compile(&format!(r"(?im)^[ \t]*(?:export[ \t]+)?{SETTING}")).expect("secret pattern"));

/// A setting further on in a line whose first name was no credential's.
static SETTING_WITHIN_RE: LazyLock<Regex> =
    LazyLock::new(|| goregexp::compile(&format!(r"(?i)\b{SETTING}")).expect("secret pattern within a line"));

/// Keywords that make a name a credential's wherever they stand in it (`PGPASSWORD`, `clientSecret`, `rootpassword`),
/// compared with the name in lower case and without its separators.
const ALWAYS: &[&str] = &["password", "passwd", "passphrase", "secret", "apikey", "privatekey", "credential"];

/// The short keywords, which ordinary words hold too.
const SHORT: &[&str] = &["pass", "token", "auth", "pwd"];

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
/// `auth_method: basic`), when its value is one of [`SCHEMES`].
const DESCRIBES: &[&str] = &["type", "types", "method", "methods", "mode", "scheme", "enabled", "required", "provider", "backend"];

/// What a setting that describes a credential holds: the names of schemes, kinds, sources and states. Any other
/// value under such a name is hidden, since the name alone does not promise that the value is no credential
/// (`token_type: <the token>`, MySQL's `authentication_string`).
const SCHEMES: &[&str] = &[
    "bearer",
    "basic",
    "digest",
    "negotiate",
    "ntlm",
    "kerberos",
    "gssapi",
    "oauth",
    "oauth2",
    "oidc",
    "openid",
    "saml",
    "sso",
    "ldap",
    "pam",
    "radius",
    "jwt",
    "mac",
    "hmac",
    "password",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "key",
    "cert",
    "certificate",
    "x509",
    "mtls",
    "tls",
    "plain",
    "login",
    "md5",
    "scram-sha-256",
    "peer",
    "ident",
    "trust",
    "reject",
    "local",
    "internal",
    "external",
    "native",
    "static",
    "database",
    "file",
    "htpasswd",
    "env",
    "none",
    "off",
    "on",
    "yes",
    "no",
    "enabled",
    "disabled",
    "required",
    "optional",
    "allowed",
    "denied",
    "default",
    "auto",
    "always",
    "never",
    "access",
    "refresh",
    "opaque",
    "session",
    "cookie",
    "header",
    "query",
    "anonymous",
    "public",
    "user",
    "service",
    "client",
    "server",
    "github",
    "gitlab",
    "google",
    "microsoft",
    "azure",
    "okta",
    "keycloak",
];

/// Words that make a number a count or a limit, not a credential (`token_count: 1234`, `max_token: 4096`).
const MEASURES: &[&str] = &[
    "count",
    "counts",
    "limit",
    "limits",
    "max",
    "min",
    "total",
    "num",
    "budget",
    "usage",
    "used",
    "size",
    "length",
    "len",
    "window",
    "ttl",
    "expiry",
    "expires",
    "timeout",
    "per",
    "rate",
    "remaining",
];

/// Words that name something kept secret beside an ordinary word that merely holds a keyword (`author_key`,
/// `bypass_code`): such a name stays a credential's, as it was for Go.
const KEPT: &[&str] =
    &["key", "keys", "code", "codes", "pin", "hash", "salt", "cookie", "jwt", "otp", "cred", "creds", "seed", "signature"];

/// What one word of a name says about it, the weakest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Word {
    /// no keyword in it
    Plain,
    /// an ordinary word that holds a keyword (`author`, `tokenizer`, `bypass`)
    Ordinary,
    /// about signing in, not what one signs in with (`authentication`, `authn`): free only with a scheme's word
    Describing,
    /// `tokens`: a credential unless the value is a number (`max_tokens: 4096`, but `API_TOKENS=abc123`)
    Counted,
    Credential,
}

fn word(w: &str) -> Word {
    let mut out = Word::Plain;
    if w.contains("token") {
        out = if w.contains("tokeniz") || w.contains("tokenis") {
            Word::Ordinary
        } else if w.ends_with("tokens") {
            Word::Counted
        } else {
            Word::Credential
        };
    }
    if w.contains("auth") {
        let author = w.contains("author") && !w.contains("authorization") && !w.contains("authorisation");
        out = out.max(if w.contains("authentic") || w == "authn" || w == "authz" {
            Word::Describing
        } else if author {
            Word::Ordinary
        } else {
            Word::Credential
        });
    }
    if w.contains("pass") {
        out = out.max(if PASS_WORDS.contains(&w) { Word::Ordinary } else { Word::Credential });
    }
    if w.contains("pwd") {
        out = Word::Credential;
    }
    out
}

/// The words of a name in lower case with the place of each in the name: split at `_`, `.`, `-` and where a capital
/// follows a small letter.
fn words(name: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut cur = (0, String::new());
    let mut small = false;
    for (at, c) in name.char_indices() {
        let sep = matches!(c, '_' | '.' | '-');
        if sep || (small && c.is_ascii_uppercase()) {
            out.push(std::mem::replace(&mut cur, (at + sep as usize, String::new())));
        }
        small = c.is_ascii_lowercase();
        if !sep {
            cur.1.push(c.to_ascii_lowercase());
        }
    }
    out.push(cur);
    out.retain(|w| !w.1.is_empty());
    out
}

/// Whether a short keyword stands in the name where no single word holds it (`toKen`, `authorToKen`): a name written
/// like that is not one the lists of ordinary words can speak for.
fn keyword_across_words(name: &str, words: &[(usize, String)]) -> bool {
    let lower = name.to_ascii_lowercase();
    SHORT
        .iter()
        .any(|k| lower.match_indices(k).any(|(at, _)| !words.iter().any(|(start, w)| *start <= at && at + k.len() <= start + w.len())))
}

fn is_number(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.') && v.bytes().filter(|b| *b == b'.').count() <= 1
}

fn is_scheme(v: &str) -> bool {
    SCHEMES.iter().any(|s| v.eq_ignore_ascii_case(s))
}

/// How many ordinary names in front of a setting are read through (`author: note: password=...`).
pub const NESTED: usize = 4;

/// Whether a name is that of a request's sign-in header or setting (`Authorization`, `Proxy-Authorization`, `auth`),
/// whose value may start with the scheme's word (`Bearer ...`, `Basic ...`).
pub fn auth_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("auth")
}

/// Whether a setting's name is a credential's, given the value it holds. A name with one of the long keywords always
/// is. One of the short ones (`pass`, `token`, `auth`, `pwd`) makes it one unless
///
/// - it stands in an ordinary word (author, tokenizer, compass, bypass) and no other word of the name says something
///   is kept secret (`author_key` is a credential's);
/// - the name describes the credential (its last word, as in `token_type` and `auth_method`, or a word about signing
///   in, as in `authentication`) and the value is a scheme's word (`bearer`, `basic`, `enabled`): `token_type` with
///   anything else under it is a credential's;
/// - the value is a number and the name counts or limits (`max_tokens`, `token_count`, `tokens: 5120`,
///   `tokens_per_second`);
/// - it is the shell's working directory (`PWD=/home/user`).
///
/// A name this does not know is a credential's: only what is listed as ordinary is let through.
pub fn secret_name(name: &str, value: &str) -> bool {
    let flat: String = name.chars().filter(|c| !matches!(c, '_' | '.' | '-')).map(|c| c.to_ascii_lowercase()).collect();
    if ALWAYS.iter().any(|k| flat.contains(k)) {
        return true;
    }
    if (flat == "pwd" || flat == "oldpwd") && value.starts_with('/') {
        return false;
    }
    let placed = words(name);
    if keyword_across_words(name, &placed) {
        return true;
    }
    // a number at a word's end says nothing (`accessToken2`, `oauth2`)
    let words: Vec<&str> = placed.iter().map(|(_, w)| w.trim_end_matches(|c: char| c.is_ascii_digit())).filter(|w| !w.is_empty()).collect();
    // a number is a count under a name that says so: a word that measures, or `tokens` as the last word
    let measured = is_number(value) && words.iter().any(|w| MEASURES.contains(w));
    match words.iter().map(|w| word(w)).max() {
        Some(Word::Credential) => {
            if words.last().is_some_and(|w| DESCRIBES.contains(w)) {
                return !is_scheme(value);
            }
            !measured
        }
        Some(Word::Counted) => !(measured || (is_number(value) && words.last().is_some_and(|w| word(w) == Word::Counted))),
        Some(Word::Describing) => !is_scheme(value),
        Some(Word::Ordinary) => flat != "authorizedkeys" && (flat.contains("key") || words.iter().any(|w| KEPT.contains(w))),
        Some(Word::Plain) | None => true,
    }
}

/// Go's `secretValues`: the values of secret-looking settings in tool output, longest first. Go's sort is not stable; for up
/// to twelve values it is an insertion sort, which is, so values of the same length keep their order as here.
///
/// Not in Go: a name that is no credential's does not shield a setting written after it on the line (`author:
/// password=...` gave Go the value `password=...`, which no answer repeats in that form), and the value of a sign-in
/// header is what follows the scheme's word (Go took `Bearer` from `Authorization: Bearer ...` and left the token).
pub fn secret_values(texts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut take = |v: &str| {
        if seen.insert(v.to_owned()) {
            out.push(v.to_owned());
        }
    };
    for text in texts {
        for first in SECRET_ASSIGN_RE.captures_iter(text) {
            // the setting at the line's start, then, while the name is no credential's, the next one on the line; at
            // most a few times, since every reading can take the rest of the line for the value
            let (mut c, mut rest) = (first, text.as_str());
            for _ in 0..=NESTED {
                let (name, scheme) = (&c[1], c.get(2));
                let Some(value) = c.get(3) else { break };
                let v = value.as_str();
                if v.starts_with("[REDACTED")
                    || v.starts_with('$')
                    || equal_fold(v, "true")
                    || equal_fold(v, "false")
                    || equal_fold(v, "null")
                {
                    break;
                }
                // only a sign-in header's value starts after the scheme's word; under any other name the word is the
                // value, as it was for Go, and what follows it is hidden with it
                let word = scheme.filter(|_| !auth_name(name));
                if secret_name(name, word.map_or(v, |s| s.as_str())) {
                    if let Some(s) = word {
                        take(s.as_str());
                    }
                    take(v);
                    break;
                }
                rest = &rest[scheme.unwrap_or(value).start()..];
                rest = rest.split('\n').next().unwrap_or(rest);
                let Some(next) = SETTING_WITHIN_RE.captures(rest) else { break };
                c = next;
            }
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
