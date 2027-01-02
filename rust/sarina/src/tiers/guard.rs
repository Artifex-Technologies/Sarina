//! Go: `tiers/guard.go`: what a tier's allow_data lets leave the machine. Secrets are redacted (the session redactor's rules,
//! broader ones for text the model or operator wrote, and every literal secret this process holds); a capture dump refuses
//! the tier, because it cannot be reliably cut out of free text. The caller's request is never changed.

use super::config::{AllowData, CLASS_NO_CAPTURES, CLASS_NO_SECRETS};
use crate::agent::secrets::{auth_name, is_test_result, secret_name, tool_texts};
use crate::agent::source_text::{names_source, Source};
use crate::goany::Any;
use crate::gojson;
use crate::goregexp;
use crate::llm::openai::Request;
use crate::llm::types::Message;
use crate::session::redact::{redact_counted, REST, START};
use regex::Regex;
use std::sync::OnceLock;

/// Key and token shapes the session redactor does not know, in Go's order. The assignment rule ([`assignment`]) is
/// applied after the first of them, where Go's list had it.
const EXTRA_RULES: &[(&str, &str)] = &[
    (r"(?i:Bearer)\s+[A-Za-z0-9._~+/=\-]{16,}", "Bearer [REDACTED:token]"),
    (r"gh[opsur]_[A-Za-z0-9]{30,}", "[REDACTED:github]"),
    (r"glpat-[A-Za-z0-9_\-]{16,}", "[REDACTED:gitlab]"),
    (r"sk-[A-Za-z0-9_\-]{20,}", "[REDACTED:key]"),
    (r"hf_[A-Za-z0-9]{30,}", "[REDACTED:huggingface]"),
];

fn extra_rules() -> &'static [(Regex, String)] {
    static R: OnceLock<Vec<(Regex, String)>> = OnceLock::new();
    let compile =
        |(p, mark): &(&str, &str)| (goregexp::compile(&format!("{START}{p}{REST}")).expect("secret rule"), format!("${{1}}{mark}"));
    R.get_or_init(|| EXTRA_RULES.iter().map(compile).collect())
}

/// The names the assignment rule knows: a credential keyword with whatever a name puts around it (`DB_PASSWORD`,
/// `client_secret`, `AWS_SECRET_ACCESS_KEY`, `x-api-key`). Go's rule wanted the keyword at a word's start and the
/// separator right after it, so every such name passed; and it did not know the short keywords the answers' rule
/// has (`DB_PASS`, `PGPASS`, `pwd`, the `auth` of a registry's settings, an `Authorization` header).
const NAME: &str =
    r"[A-Za-z0-9_.-]*(?:api[_-]?key|secret|token|pass(?:word|wd|phrase)?|pwd|private[_-]?key|credential|auth)[A-Za-z0-9_.-]*";

/// A string's type between the name and its value, as source code has it (`TOKEN: &str = "..."`).
const TYPED: &str = r#":\s*(?:&\s*(?:'[a-z]+\s+)?)?(?:str|string|bytes|Optional\[str\])\s*=\s*[bru]?\\*["']"#;

/// What stands for a value the assignment rule took out.
const ASSIGNED: &str = "[REDACTED:assignment]";

/// A credential's name (1), the separator with its quotes (2), a scheme's word before the value where there is one
/// (3, `Authorization: Basic ...`) and the first letters of the value (4), which goes on to the next [`ends_value`]. A
/// quote may be an escaped one, as in text that is JSON inside a JSON string (`{\"password\": \"...\"}`,
/// `--password=\"...\"`), and so may a line break before the name.
fn assignment() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        goregexp::compile(&format!(
            r#"(?i)(?:\\[nrt]|\b)({NAME})({TYPED}|\\*["']?\s*[:=]\s*\\*["']?)((?:bearer|basic|digest|negotiate|ntlm|token)\s+)?([^\s"',;]{{4}})"#
        ))
        .expect("assignment rule")
    })
}

fn ends_value(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ' | '"' | '\'' | ',' | ';')
}

/// Whether nothing is left of a value but what stands for a secret (up to a line break written as an escape). A value
/// that only holds such a mark was cut in two by a token's rule, and its rest is a piece of the password.
fn is_taken(value: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| goregexp::compile(r"^(?:[^A-Za-z0-9\\]*\[REDACTED:[a-z]+\])+[^A-Za-z0-9\\]*(?:$|\\)").expect("mark pattern"))
        .is_match(value)
}

fn credential_key() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| goregexp::compile(&format!("(?i)^{NAME}$")).expect("credential name"))
}

/// Whether a JSON member's name is a credential's, for the value it holds.
fn is_credential_key(key: &str, value: &str) -> bool {
    credential_key().is_match(key) && secret_name(key, value)
}

/// A value that says nothing: JSON's literals, also with the brackets that close the JSON around them (the value
/// class runs up to white space, a quote, a comma or a semicolon).
fn is_literal(value: &str) -> bool {
    let v = value.trim_end_matches(['}', ']', ')']);
    ["true", "false", "null", "none"].iter().any(|l| v.eq_ignore_ascii_case(l))
}

/// The assignment rule over `text`, and how many values it took out. The name decides as it does for what an answer
/// may repeat ([`secret_name`]): `tokenizer: cl100k_base`, `token_count: 12345678` and `max_tokens: 100000` stay.
fn redact_assignments(text: &str, source: &Source) -> (String, usize) {
    let mut n = 0;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // where the value ends: looked for once, however many settings stand in it
    let mut end = 0;
    while let Some(c) = assignment().captures_at(text, at) {
        let (Some(named), Some(found)) = (c.get(1), c.get(4)) else { break };
        let (name, sep) = (named.as_str(), &c[2]);
        if found.start() >= end {
            end = text[found.start()..].find(ends_value).map_or(text.len(), |n| found.start() + n);
        }
        // a sign-in header's value is what follows the scheme's word; under any other name the word is part of the
        // value, as it was for Go, and goes with it
        let first = c.get(3).filter(|_| !auth_name(name));
        let from = first.map_or(found.start(), |scheme| scheme.start());
        out.push_str(&text[at..from]);
        // the closing escaped quote's backslashes are no part of the value: taking them would leave the quote bare
        let escaped = sep.trim_end_matches(['"', '\'']).ends_with('\\');
        let value = &text[found.start()..end];
        let value = if escaped { value.trim_end_matches('\\') } else { value };
        // on an indented line behind the name stands its value alone, or the next setting (`token:\n  required: true`) or
        // a line of code (`if password:\n    ...`)
        let below = sep.trim_end_matches(['"', '\'', '\\']);
        let rest = text[end..].trim_start_matches(['"', '\'', ' ', '\t']);
        let goes_on = below.contains('\n')
            && below.ends_with([' ', '\t'])
            && (value.ends_with(':') || !(rest.is_empty() || rest.starts_with(['\n', '\r', '#'])));
        if is_taken(value)
            || is_literal(value)
            || goes_on
            || (c.get(3).is_none() && is_test_result(text, named.range(), found.start()..end))
            || source.is_code(text, named.start(), from, value)
            || !secret_name(name, first.map_or(value, |scheme| scheme.as_str().trim_end()).trim_end_matches(['}', ']', ')']))
        {
            // already redacted (not counted twice), or no credential: the value is read on, it may hold a setting
            // of its own (`token_type: password=...`)
            at = from;
            continue;
        }
        n += 1;
        out.push_str(ASSIGNED);
        at = found.start() + value.len();
    }
    out.push_str(&text[at..]);
    (out, n)
}

/// Go's `RedactSecrets`: credential-shaped material and every literal in `known` (8 bytes or longer) replaced with
/// `[REDACTED:<kind>]`, and how many replacements were made.
pub fn redact_secrets(text: &str, known: &[String]) -> (String, usize) {
    redact_text(text, known, |_| Source::none())
}

/// [`redact_secrets`] for a text that stays on this computer (a session's file, what the local model is sent again):
/// source code stays readable ([`Source`]). `file`: the text is a source file's.
pub fn redact_kept(text: &str, file: bool) -> (String, usize) {
    redact_text(text, &[], |text| Source::of(text, file))
}

/// `source` is asked about the text as the rules before the settings' left it.
fn redact_text(text: &str, known: &[String], source: impl Fn(&str) -> Source) -> (String, usize) {
    let mut text = text.to_string();
    let mut count = 0;
    for k in known {
        if k.len() >= 8 && text.contains(k.as_str()) {
            count += text.matches(k.as_str()).count();
            text = text.replace(k.as_str(), "[REDACTED:key]");
        }
    }
    let (t, n) = redact_counted(&text);
    text = t;
    count += n;
    for (at, (re, mark)) in extra_rules().iter().enumerate() {
        count += re.find_iter(&text).count();
        text = re.replace_all(&text, mark).into_owned();
        if at == 0 {
            let (t, n) = redact_assignments(&text, &source(&text));
            text = t;
            count += n;
        }
    }
    (text, count)
}

/// A tool call's arguments, or a tool's result, with their secrets taken out, and how many were. Both are JSON, so the
/// text rules alone miss a value behind an escaped quote (`"mysql --password=\"...\""`) and everything they look for at
/// the start of a line, and can cut the JSON open (`{"secret": false}` lost its closing brace, and the next tier got
/// arguments that do not read). So the document is read: every string in it goes through `hide`, a member
/// named like a credential has its string or number replaced (a list's strings and numbers too, and those of an object
/// under that name), and the document is written again. An untouched one stays as it was, byte for byte, and what is
/// written always reads as JSON. What is not JSON gets the text rules.
pub fn redact_json(text: &str, file: bool, hide: &dyn Fn(&str, bool) -> (String, usize)) -> (String, usize) {
    let Ok(doc) = gojson::parse(text.as_bytes()) else { return hide(text, file) };
    let twice = repeats_a_key(&doc);
    let mut doc = gojson::to_any_use_number(&doc);
    let count = redact_any(&mut doc, file, hide);
    if count == 0 && !twice {
        return (text.to_owned(), 0);
    }
    let mut out = String::new();
    match gojson::write_any(&mut out, &doc, false) {
        Ok(()) => (out, count),
        Err(_) => hide(text, file),
    }
}

/// [`redact_json`] for a value that is read already; how many were taken out. `hide` is told whether a string belongs to
/// a source file: `file`, or its object names one (`{"path": "a.py", "content": "..."}`).
pub fn redact_any(doc: &mut Any, file: bool, hide: &dyn Fn(&str, bool) -> (String, usize)) -> usize {
    let mut count = 0;
    // without recursion (a document may nest as deep as JSON allows); with each value the name it stands under (a
    // list's values under the list's name) and the nearest credential's name above that (`{"secret": {"value":
    // "..."}}`: what an object named like a credential holds is the credential)
    let mut todo: Vec<(&mut Any, &str, &str, bool)> = vec![(doc, "", "", file)];
    while let Some((v, name, above, file)) = todo.pop() {
        let named = |text: &str| is_credential_key(name, text) || is_credential_key(above, text);
        match v {
            Any::String(text) if !text.is_empty() && !is_literal(text) && !is_taken(text) && named(text) => {
                *v = Any::String(ASSIGNED.into());
                count += 1;
            }
            Any::Num(text) if named(text) => {
                *v = Any::String(ASSIGNED.into());
                count += 1;
            }
            Any::String(text) => {
                let (clean, n) = hide(text, file);
                *text = clean;
                count += n;
            }
            Any::Array(items) => todo.extend(items.iter_mut().map(|it| (it, name, above, file))),
            Any::Object(members) => {
                let file = file || names_source(members);
                let above = if credential_key().is_match(name) { name } else { above };
                todo.extend(members.iter_mut().map(|(key, member)| (member, key.as_str(), above, file)));
            }
            _ => {}
        }
    }
    count
}

/// Whether an object of the document names a member twice. Reading keeps the last one only, so the earlier one's
/// value would pass unseen if the text were sent on as it came; written again it holds what was read.
fn repeats_a_key(doc: &gojson::Value) -> bool {
    let mut todo = vec![doc];
    while let Some(v) = todo.pop() {
        match v {
            gojson::Value::Array(items) => todo.extend(items),
            gojson::Value::Object(members) => {
                let mut seen = std::collections::HashSet::new();
                if members.iter().any(|(k, _)| !seen.insert(k.as_str())) {
                    return true;
                }
                todo.extend(members.iter().map(|(_, v)| v));
            }
            _ => {}
        }
    }
    false
}

/// How a line of a capture begins.
const CAPTURE_RULES: &[&str] = &[
    r"Filetype:\s*Flipper\b",
    r"(?i:RAW_Data):\s*-?\d",
    r"(?:ATQA|SAK):\s*[0-9A-Fa-f]{2}",
    r"UID:\s*(?:[0-9A-Fa-f]{2}\s){3,}",
    r"Block\s+\d+:\s*(?:[0-9A-Fa-f]{2}\s){8,}",
];

fn capture_rules() -> &'static [Regex] {
    static R: OnceLock<Vec<Regex>> = OnceLock::new();
    // the tools write a line's number before it (`12: `, `file:12:`, `cat -n`)
    let compile = |p: &&str| goregexp::compile(&format!(r"(?m)(?:^|\d[:\-\t] ?){p}")).expect("capture rule");
    R.get_or_init(|| CAPTURE_RULES.iter().map(compile).collect())
}

/// Go's `LooksLikeCapture`: the text holds an RF/NFC capture dump. Not in Go: so does one inside JSON, as a tool's result
/// and a call's arguments are, where no line begins after a line break.
pub fn looks_like_capture(text: &str) -> bool {
    tool_texts(text).iter().any(|t| capture_rules().iter().any(|re| re.is_match(t)))
}

/// The refusal when allow_data forbids the request (Go's `RefusedError`); nothing was sent.
pub const CAPTURE_REFUSAL: &str = "the conversation contains capture data (RF/NFC dump) and allow_data has no_captures";

/// Go's `Sanitize`: a copy of `req` that may go to a tier with the given allow_data, and the number of redactions; Err is
/// the refusal.
pub fn sanitize(req: &Request, allow: &AllowData, known: &[String]) -> Result<(Request, usize), String> {
    if allow.all {
        return Ok((req.clone(), 0));
    }
    if allow.has(CLASS_NO_CAPTURES) {
        for m in &req.messages {
            if looks_like_capture(&m.content) || m.tool_calls.iter().any(|tc| looks_like_capture(&tc.function.arguments)) {
                return Err(CAPTURE_REFUSAL.into());
            }
        }
    }
    if !allow.has(CLASS_NO_SECRETS) {
        return Ok((req.clone(), 0));
    }
    let mut out = req.clone();
    let mut reds = 0;
    let hide = |text: &str, _: bool| redact_secrets(text, known);
    out.messages = req
        .messages
        .iter()
        .map(|m| {
            let (c, n) = if m.role == "tool" { redact_json(&m.content, false, &hide) } else { redact_secrets(&m.content, known) };
            reds += n;
            let mut m: Message = m.clone();
            m.content = c;
            for tc in &mut m.tool_calls {
                let (a, n) = redact_json(&tc.function.arguments, false, &hide);
                reds += n;
                tc.function.arguments = a;
            }
            m
        })
        .collect();
    Ok((out, reds))
}

/// Go's `describeGuard`.
pub fn describe_guard(redactions: usize) -> String {
    if redactions == 0 {
        String::new()
    } else {
        format!("{redactions} secret-shaped value(s) redacted before sending")
    }
}
