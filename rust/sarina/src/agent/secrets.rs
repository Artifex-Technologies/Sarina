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

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::source_text::{is_source, names_source, Source};
use crate::goany::Any;
use crate::gojson;
use crate::goregexp;
use crate::gotext::{equal_fold, trim_space};
use crate::session::{Message, Session};
use crate::tiers::guard::{redact_any, redact_json, redact_kept};
use crate::tools::registry::ToolResult;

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

/// Whether the name is an address's and the value a plain one: no sign-in, no query, no part that may be a key.
fn is_address(name: &str, value: &str) -> bool {
    let named = words(name).last().is_some_and(|(_, w)| matches!(w.as_str(), "uri" | "url" | "endpoint"));
    let plain = |rest: &str| {
        !rest.contains(['@', '?', '#', '[', '\\'])
            && rest.split(['/', ':', '.', '-', '_']).all(|part| part.len() < 20 && !is_scrambled(part))
    };
    named && value.strip_prefix("https://").or_else(|| value.strip_prefix("http://")).is_some_and(plain)
}

/// How many ordinary names in front of a setting are read through (`author: note: password=...`).
const NESTED: usize = 4;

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
/// - it is the shell's working directory (`PWD=/home/user`);
/// - it is the address one signs in at (`token_uri: https://...`), with nothing in it that looks like a key.
///
/// A name this does not know is a credential's: only what is listed as ordinary is let through.
pub fn secret_name(name: &str, value: &str) -> bool {
    if is_address(name, value) {
        return false;
    }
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

// ---- a test's result line ---------------------------------------------------------------------------------------------

static RESULT_LINE: LazyLock<Regex> =
    LazyLock::new(|| goregexp::compile(r"^[ \t]*(?:-+ )?(PASS|FAIL|WARN|SKIP|XFAIL|XPASS): ").expect("result line pattern"));

static COUNT: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"^(?:[0-9]{1,5}|[0-9]+/[0-9]+|[0-9]{1,3}%)$").expect("count pattern"));

/// What a test's name is told by: a path, a module's path, `Test...` or `test_...`, a script's ending.
static TEST_NAME: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(r"^(?:Test|test)[A-Z_\-]|[A-Za-z0-9\])]/[A-Za-z0-9\[(.]|::|\.(?:sh|t|bats)$").expect("test name pattern")
});

/// Whether a word looks random: small letters, capitals and digits that take turns (`Tr0ub4dor`). A name has its capitals
/// where its words begin and its digits together.
fn is_scrambled(word: &str) -> bool {
    let kind = |c: u8| (c.is_ascii_digit(), c.is_ascii_uppercase());
    let turns =
        word.as_bytes().windows(2).filter(|w| kind(w[0]) != kind(w[1]) && !(w[0].is_ascii_uppercase() && w[1].is_ascii_lowercase()));
    word.len() >= 5 && turns.count() * 3 >= word.len()
}

/// Whether the setting `name` with this `value` in `text` is a test's result line (`PASS: tests/parser`) and no password.
/// `PASS: ` alone does not say so, since a list of sign-ins writes the same; the value does where it is a count or a
/// test's name, and a plain word does beside another result line: one that says FAIL, WARN or SKIP, or any where the word
/// begins a sentence. Everything else may be a password and counts as one (`PASS: hunter2-like-value`).
pub fn is_test_result(text: &str, name: Range<usize>, value: Range<usize>) -> bool {
    let between = &text[name.end..value.start];
    if &text[name.clone()] != "PASS" || !between.starts_with(": ") || !between[1..].bytes().all(|b| b == b' ') {
        return false;
    }
    // (a line break may be written as an escape)
    let found = text[value.clone()].split('\\').next().unwrap_or("").trim_end_matches(['.', ':']);
    let words = || found.split(|c: char| !c.is_ascii_alphanumeric());
    if COUNT.is_match(found) {
        return true;
    }
    if !found.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-./:[]()+@".contains(&b))
        || words().any(is_scrambled)
        || is_scrambled(&words().collect::<String>())
    {
        return false;
    }
    if TEST_NAME.is_match(found) || is_source(found) {
        return true;
    }
    if found.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    // (a word further on in a line is none, and a line full of them is not read again for each)
    let start = text[..name.start].trim_end_matches([' ', '\t', '-']).len();
    if start > 0 && !text[..start].ends_with('\n') {
        return false;
    }
    let end = text[value.end..].find('\n').map_or(text.len(), |n| value.end + n);
    let sentence = text[value.end..end].split_whitespace().count() >= 2;
    let before = text[..start].strip_suffix('\n').and_then(|t| t.rsplit('\n').next());
    let after = text[end..].strip_prefix('\n').and_then(|t| t.split('\n').next());
    let result = |line: &str| RESULT_LINE.captures(line).is_some_and(|c| sentence || &c[1] != "PASS");
    before.is_some_and(result) || after.is_some_and(result)
}

// ---- the values -------------------------------------------------------------------------------------------------------

/// What stands where a secret value was in an answer.
pub const HIDDEN: &str = "[hidden]";

/// The same in everything else a session keeps. Not [`HIDDEN`], which is an ordinary selector in a style sheet: a text
/// with this one in it is never written to a file (`tools/marks.rs`).
pub const KEPT_MARK: &str = "[REDACTED:secret]";

/// Go's `secretValues`: the values of secret-looking settings in tool output, longest first. Go's sort is not stable; for up
/// to twelve values it is an insertion sort, which is, so values of the same length keep their order as here.
///
/// Not in Go: a name that is no credential's does not shield a setting written after it on the line (`author:
/// password=...` gave Go the value `password=...`, which no answer repeats in that form), and the value of a sign-in
/// header is what follows the scheme's word (Go took `Bearer` from `Authorization: Bearer ...` and left the token).
pub fn secret_values(texts: &[String]) -> Vec<String> {
    values_in(texts, &SECRET_ASSIGN_RE, |_| Source::none())
}

/// `settings`: where a setting may begin.
fn values_in(texts: &[String], settings: &Regex, source: impl Fn(&str) -> Source) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut take = |v: &str| {
        if seen.insert(v.to_owned()) {
            out.push(v.to_owned());
        }
    };
    for text in texts {
        let source = source(text);
        for first in settings.captures_iter(text) {
            // the setting at the line's start, then, while the name is no credential's, the next one on the line; at
            // most a few times, since every reading can take the rest of the line for the value
            let (mut c, mut rest, mut at) = (first, text.as_str(), 0);
            for _ in 0..=NESTED {
                let (Some(named), scheme, Some(value)) = (c.get(1), c.get(2), c.get(3)) else { break };
                let (name, v) = (named.as_str(), value.as_str());
                if v.starts_with("[REDACTED")
                    || v.starts_with(HIDDEN)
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
                let placed = |r: Range<usize>| at + r.start..at + r.end;
                let ordinary = is_test_result(text, placed(named.range()), placed(value.range()))
                    || source.is_code(text, at + named.start(), at + value.start(), v);
                if !ordinary && secret_name(name, word.map_or(v, |s| s.as_str())) {
                    if let Some(s) = word {
                        take(s.as_str());
                    }
                    take(v);
                    break;
                }
                let from = scheme.unwrap_or(value).start();
                (rest, at) = (&rest[from..], at + from);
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
fn session_secrets(msgs: &[Message]) -> Vec<String> {
    secret_values(&tool_output_texts(msgs))
}

/// `text` with every one of `secrets` blanked wherever it appears, and whether any was.
pub fn hide(text: &str, secrets: &[String]) -> (String, bool) {
    blank(text, secrets, HIDDEN)
}

fn blank(text: &str, secrets: &[String], mark: &str) -> (String, bool) {
    let mut text = text.to_owned();
    let mut changed = false;
    for v in secrets {
        if text.contains(v.as_str()) {
            text = text.replace(v.as_str(), mark);
            changed = true;
        }
    }
    (text, changed)
}

/// Whether a value is blanked wherever it stands in what a session keeps. A plain word, a type or a call may be one
/// ("password: String" in a listing), and so may a short number: blanked everywhere they would take the word out of every
/// later text. So would a date, a version, an address in numbers and a path, which work goes on with. They are hidden
/// only where a credential's name stands before them, and in answers.
fn spreads(v: &str) -> bool {
    static ORDINARY: LazyLock<Regex> = LazyLock::new(|| {
        goregexp::compile(r"^(?:v?[0-9]+(?:[.:/][0-9]+)+|[0-9]{4}-[0-9]{2}-[0-9]{2}(?:T.*)?|(?:~|\.\.?)?/.*)$")
            .expect("ordinary value pattern")
    });
    if ORDINARY.is_match(v) || is_source(v) {
        return false;
    }
    if v.bytes().all(|b| b.is_ascii_digit()) {
        return v.len() >= 6;
    }
    v.bytes().any(|b| b.is_ascii_digit()) || !v.bytes().all(|b| b.is_ascii_alphabetic() || b"_.:()[]<>{}&?*".contains(&b))
}

fn text_key(text: &str) -> u64 {
    key_of(&Message { content: text.to_owned(), ..Message::default() })
}

fn key_of(m: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (&m.role, &m.content).hash(&mut h);
    m.tool_calls.iter().for_each(|c| c.function.arguments.hash(&mut h));
    h.finish()
}

/// What hides secrets in the session of one conversation, and the values its tools' results held. A value is hidden where
/// the message that holds it is kept ([`Known::keep`]), so the session's file, the next request, the notes and a summary
/// have the same text, and none of them the value. Not in Go, which hid nothing but tokens there and looked for the
/// values again each time it needed them. Here each message is read once, as long as its text stays the same; the values
/// live in memory only, and for as long as the conversation does.
#[derive(Debug, Default)]
pub struct Known {
    /// the session they belong to
    session: String,
    /// what tools' results held, longest first
    values: Vec<String>,
    /// what is hidden wherever it stands ([`spreads`]), longest first: of those, and of what the person typed and the
    /// calls held. An answer may say these last, since the person wrote or asked for them; what is kept of it may not.
    spread: Vec<String>,
    /// those of both not looked for yet in what was kept before they were read
    fresh: Vec<String>,
    /// the messages that are hidden
    hidden: HashSet<u64>,
    /// how many entries of the session's record of changes are
    history: usize,
    passes: usize,
}

impl Known {
    /// What is known for the session `id`: nothing of another one's. Values that belong to no session yet become its own.
    pub fn for_session(self, id: &str) -> Known {
        if self.session == id || self.session.is_empty() {
            return Known { session: id.to_owned(), ..self };
        }
        Known { session: id.to_owned(), ..Known::default() }
    }

    /// The same values for a helper's session, which has no id yet.
    pub fn for_helper(&self) -> Known {
        Known { values: self.values.clone(), spread: self.spread.clone(), ..Known::default() }
    }

    /// The values read so far, longest first: what [`hide`] blanks in an answer.
    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// How many messages the patterns have been run over.
    pub fn passes(&self) -> usize {
        self.passes
    }

    /// The values of a tool's result.
    fn learn(&mut self, texts: &[String], file: bool) {
        let found = values_in(texts, &SECRET_ASSIGN_RE, |text| Source::of(text, file));
        self.spread(found.iter().filter(|v| spreads(v)).cloned().collect());
        self.fresh.extend(add(&mut self.values, found));
    }

    /// The values of what the person typed or a call held, where a setting stands anywhere in a line. A sentence has such
    /// words too (`about auth: sign-in fails`), so only one with a digit counts.
    fn learn_said(&mut self, texts: &[String], file: bool) {
        let found = values_in(texts, &SETTING_WITHIN_RE, |text| Source::of(text, file));
        self.spread(found.into_iter().filter(|v| spreads(v) && v.bytes().any(|b| b.is_ascii_digit())).collect());
    }

    fn spread(&mut self, found: Vec<String>) {
        self.fresh.extend(add(&mut self.spread, found));
    }

    fn text(&self, text: &str, file: bool, mark: &str) -> (String, usize) {
        let (text, n) = redact_kept(text, file);
        let (text, blanked) = blank(&text, &self.spread, mark);
        // in an answer a plain word too, as in the one the person was given
        let (text, more) = if mark == HIDDEN { hide(&text, &self.values) } else { (text, false) };
        (text, n + usize::from(blanked || more))
    }

    /// A text of the session's (notes, a plan, a summary) without its secrets.
    pub fn clean(&self, text: &str) -> String {
        self.text(text, false, KEPT_MARK).0
    }

    /// A tool's result without its secrets, whose values are known from here on. `file`: it shows a source file.
    pub fn clean_result(&mut self, res: &mut ToolResult, file: bool) {
        self.learn(&tool_texts(&res.content), file);
        let hide = |text: &str, file: bool| self.text(text, file, KEPT_MARK);
        res.content = hide(&res.content, file).0;
        let mut metadata = Any::Object(std::mem::take(&mut res.metadata));
        redact_any(&mut metadata, file, &hide);
        res.metadata = metadata.into_object().unwrap_or_default();
    }

    /// Hides what the session keeps: the one place for it, before each request and before the file is written. A message
    /// whose text is the one that was hidden before is not read again.
    pub fn keep(&mut self, s: &mut Session) {
        let new: Vec<bool> = s.messages.iter().map(|m| !self.hidden.contains(&key_of(m))).collect();
        let results = || (0..new.len()).filter(|&i| new[i] && s.messages[i].role == "tool");
        // whether the call a result answers named a source file
        let mut files: HashMap<String, bool> = HashMap::new();
        if new.contains(&true) {
            let asked: HashSet<&str> = results().map(|i| s.messages[i].tool_call_id.as_str()).collect();
            let calls = s.messages.iter().zip(&new).flat_map(|(m, new)| m.tool_calls.iter().map(move |c| (c, *new)));
            for (c, _) in calls.filter(|(c, new)| *new || asked.contains(c.id.as_str())) {
                let args = gojson::unmarshal_any(c.function.arguments.as_bytes()).0.into_object();
                files.insert(c.id.clone(), args.is_ok_and(|a| names_source(&a)));
            }
        }
        let file = |m: &Message| files.get(&m.tool_call_id).copied().unwrap_or(false);
        for i in results() {
            self.learn(&tool_texts(&s.messages[i].content), file(&s.messages[i]));
        }
        for (m, _) in s.messages.iter().zip(&new).filter(|(_, new)| **new) {
            if m.role == "user" && m.kind().is_empty() {
                self.learn_said(std::slice::from_ref(&m.content), false);
            }
            for c in &m.tool_calls {
                let source = files.get(&c.id).copied().unwrap_or(false);
                self.learn_said(&tool_texts(&c.function.arguments), source);
            }
        }
        let mut all = std::mem::take(&mut self.fresh);
        all.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let fresh: Vec<String> = all.iter().filter(|v| spreads(v)).cloned().collect();
        for (m, new) in s.messages.iter_mut().zip(new) {
            let mark = if m.role == "assistant" { HIDDEN } else { KEPT_MARK };
            if new {
                self.passes += 1;
                let file = file(m);
                hide_in_message(m, file, &|t, file, mark| self.text(t, file, mark), mark);
            } else if all.is_empty() {
                continue;
            } else {
                hide_in_message(m, false, &|t, _, mark| blank_counted(t, if mark == HIDDEN { &all } else { &fresh }, mark), mark);
            }
            self.hidden.insert(key_of(m));
        }
        let context = s.user_context.0.iter_mut().chain(&mut s.system_context.0).map(|(_, text)| text);
        for text in s.system_prompt_parts.iter_mut().chain(context) {
            if !self.hidden.contains(&text_key(text)) {
                *text = self.clean(text);
                self.hidden.insert(text_key(text));
            } else if !fresh.is_empty() {
                *text = blank(text, &fresh, KEPT_MARK).0;
                self.hidden.insert(text_key(text));
            }
        }
        if s.file_history.len() < self.history {
            self.history = 0;
        }
        for (i, entry) in s.file_history.iter_mut().enumerate() {
            let hide: &dyn Fn(&str, bool) -> (String, usize) = match i >= self.history {
                true => &|t, file| self.text(t, file, KEPT_MARK),
                false if fresh.is_empty() => continue,
                false => &|t, _| blank_counted(t, &fresh, KEPT_MARK),
            };
            let mut e = Any::Object(std::mem::take(entry));
            redact_any(&mut e, false, hide);
            *entry = e.into_object().unwrap_or_default();
        }
        self.history = s.file_history.len();
    }
}

/// Adds those of `found` that `values` does not have, the longest first again; returns them.
fn add(values: &mut Vec<String>, found: Vec<String>) -> Vec<String> {
    let new: Vec<String> = {
        let known: HashSet<&String> = values.iter().collect();
        found.into_iter().filter(|v| !known.contains(v)).collect()
    };
    if !new.is_empty() {
        values.extend(new.iter().cloned());
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    }
    new
}

fn blank_counted(text: &str, values: &[String], mark: &str) -> (String, usize) {
    let (text, changed) = blank(text, values, mark);
    (text, usize::from(changed))
}

/// `hide` (text, whether a source file's, mark) over a message's text, its calls' arguments and its metadata.
fn hide_in_message(m: &mut Message, file: bool, hide: &dyn Fn(&str, bool, &str) -> (String, usize), mark: &str) {
    let inside = |text: &str, file: bool| hide(text, file, KEPT_MARK);
    m.content = if m.role == "tool" { redact_json(&m.content, file, &inside).0 } else { hide(&m.content, file, mark).0 };
    for c in &mut m.tool_calls {
        c.function.arguments = redact_json(&c.function.arguments, false, &inside).0;
    }
    if !m.metadata.is_empty() {
        let mut metadata = Any::Object(std::mem::take(&mut m.metadata));
        redact_any(&mut metadata, file, &inside);
        m.metadata = metadata.into_object().unwrap_or_default();
    }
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
        StreamRedactor::of(session_secrets(msgs))
    }

    /// The same for values already found, longest first.
    pub fn of(secrets: Vec<String>) -> Option<StreamRedactor> {
        let hold = secrets.first()?.len() - 1;
        Some(StreamRedactor { secrets, hold, pending: String::new() })
    }

    pub fn push(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        for v in &self.secrets {
            self.pending = self.pending.replace(v.as_str(), HIDDEN);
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
            out = out.replace(v.as_str(), HIDDEN);
        }
        out
    }
}
