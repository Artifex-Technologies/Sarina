//! Go: `tiers/guard.go`: what a tier's allow_data lets leave the machine. Secrets are redacted (the session redactor's rules,
//! broader ones for text the model or operator wrote, and every literal secret this process holds); a capture dump refuses
//! the tier, because it cannot be reliably cut out of free text. The caller's request is never changed.

use super::config::{AllowData, CLASS_NO_CAPTURES, CLASS_NO_SECRETS};
use crate::agent::secrets::{auth_name, secret_name, NESTED};
use crate::goany::Any;
use crate::gojson;
use crate::goregexp;
use crate::llm::openai::Request;
use crate::llm::types::Message;
use regex::Regex;
use std::sync::OnceLock;

fn pem_block() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        goregexp::compile(r"(?s)-----BEGIN (?:[A-Z]+ )*PRIVATE KEY-----.*?(?:-----END (?:[A-Z]+ )*PRIVATE KEY-----|$)").expect("pem")
    })
}

/// Key and token shapes the session redactor does not know, in Go's order. The assignment rule ([`assignment`]) is
/// applied after the first of them, where Go's list had it.
const EXTRA_RULES: &[(&str, &str)] = &[
    (r"(?i)\bBearer\s+[A-Za-z0-9._~+/=\-]{16,}", "Bearer [REDACTED:token]"),
    (r"\bgh[opsur]_[A-Za-z0-9]{30,}", "[REDACTED:github]"),
    (r"\bglpat-[A-Za-z0-9_\-]{16,}", "[REDACTED:gitlab]"),
    (r"\bsk-[A-Za-z0-9_\-]{20,}", "[REDACTED:key]"),
    (r"\bhf_[A-Za-z0-9]{30,}", "[REDACTED:huggingface]"),
    (r"\bASIA[A-Z0-9]{16}\b", "[REDACTED:aws]"),
];

fn extra_rules() -> &'static [(Regex, &'static str)] {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| EXTRA_RULES.iter().map(|(p, r)| (goregexp::compile(p).expect("secret rule"), *r)).collect())
}

/// The names the assignment rule knows: a credential keyword with whatever a name puts around it (`DB_PASSWORD`,
/// `client_secret`, `AWS_SECRET_ACCESS_KEY`, `x-api-key`). Go's rule wanted the keyword at a word's start and the
/// separator right after it, so every such name passed; and it did not know the short keywords the answers' rule
/// has (`DB_PASS`, `PGPASS`, `pwd`, the `auth` of a registry's settings, an `Authorization` header).
const NAME: &str =
    r"[A-Za-z0-9_.-]*(?:api[_-]?key|secret|token|pass(?:word|wd|phrase)?|pwd|private[_-]?key|credential|auth)[A-Za-z0-9_.-]*";

/// What stands for a value the assignment rule took out.
const ASSIGNED: &str = "[REDACTED:assignment]";

/// A credential's name (1), the separator with its quotes (2), a scheme's word before the value where there is one
/// (3, `Authorization: Basic ...`) and the value (4). A quote may be an escaped one, as in text that is JSON inside a
/// JSON string (`{\"password\": \"...\"}`, `--password=\"...\"`).
fn assignment() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        goregexp::compile(&format!(
            r#"(?i)\b({NAME})(\\?["']?\s*[:=]\s*\\?["']?)((?:bearer|basic|digest|negotiate|ntlm|token)\s+)?([^\s"',;]{{6,}})"#
        ))
        .expect("assignment rule")
    })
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
fn redact_assignments(text: &str) -> (String, usize) {
    let mut n = 0;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // the end of the value that was read on into, and how many times it was: a value is one run without white space,
    // however long, and each reading of it costs its length
    let (mut read_to, mut readings) = (0, 0);
    while let Some(c) = assignment().captures_at(text, at) {
        let (Some(whole), Some(found)) = (c.get(0), c.get(4)) else { break };
        let (name, sep) = (&c[1], &c[2]);
        // a sign-in header's value is what follows the scheme's word; under any other name the word is part of the
        // value, as it was for Go, and goes with it
        let first = c.get(3).filter(|_| !auth_name(name));
        let from = first.map_or(found.start(), |scheme| scheme.start());
        out.push_str(&text[at..from]);
        // the closing escaped quote's backslash is no part of the value: taking it would leave the quote bare
        let escaped = sep.trim_end_matches(['"', '\'']).ends_with('\\');
        let (value, tail) = match found.as_str().strip_suffix('\\') {
            Some(v) if escaped => (v, "\\"),
            _ => (found.as_str(), ""),
        };
        // a test's result line (`PASS: tests/parser`, `--- PASS: TestParser`) is no setting
        let result_line = name == "PASS" && sep == ": " && c.get(3).is_none();
        if value.contains("[REDACTED:")
            || is_literal(value)
            || result_line
            || !secret_name(name, first.map_or(value, |scheme| scheme.as_str().trim_end()).trim_end_matches(['}', ']', ')']))
        {
            // already redacted (not counted twice), or no credential: the value is read on, it may hold a setting
            // of its own (`token_type: password=...`)
            if from >= read_to {
                readings = 0;
            }
            readings += 1;
            read_to = read_to.max(found.end());
            at = from;
            if readings > NESTED {
                out.push_str(&text[from..read_to]);
                at = read_to;
            }
            continue;
        }
        n += 1;
        out.push_str(ASSIGNED);
        out.push_str(tail);
        at = whole.end();
    }
    out.push_str(&text[at..]);
    (out, n)
}

/// Go's `RedactSecrets`: credential-shaped material and every literal in `known` (8 bytes or longer) replaced with
/// `[REDACTED:<kind>]`, and how many replacements were made.
pub fn redact_secrets(text: &str, known: &[String]) -> (String, usize) {
    let mut text = text.to_string();
    let mut count = 0;
    for k in known {
        if k.len() >= 8 && text.contains(k.as_str()) {
            count += text.matches(k.as_str()).count();
            text = text.replace(k.as_str(), "[REDACTED:key]");
        }
    }
    let mut pems = 0;
    text = pem_block()
        .replace_all(&text, |_: &regex::Captures| {
            pems += 1;
            "[REDACTED:pem]"
        })
        .into_owned();
    count += pems;
    let before = text.matches("[REDACTED:").count();
    text = crate::session::redact::redact(&text);
    count += text.matches("[REDACTED:").count() - before;
    for (at, (re, repl)) in extra_rules().iter().enumerate() {
        let mut n = 0;
        text = re
            .replace_all(&text, |c: &regex::Captures| {
                let m = &c[0];
                if m.contains("[REDACTED:") {
                    return m.to_string(); // already redacted; not counted twice
                }
                n += 1;
                re.replace_all(m, *repl).into_owned()
            })
            .into_owned();
        count += n;
        if at == 0 {
            let (t, n) = redact_assignments(&text);
            text = t;
            count += n;
        }
    }
    (text, count)
}

/// A tool call's arguments with their secrets taken out, and how many were. The arguments are JSON, so the text
/// rules alone miss a value behind an escaped quote (`"mysql --password=\"...\""`) and can cut the JSON open
/// (`{"secret": false}` lost its closing brace, and the next tier got arguments that do not read). So the document is
/// read: every string in it goes through [`redact_secrets`], a member named like a credential has its string or
/// number replaced (a list's strings and numbers too, and those of an object under that name), and the document is
/// written again. Untouched arguments stay as they were, byte for byte, and what is written always reads as JSON.
/// Arguments that are not JSON get the text rules.
fn redact_arguments(arguments: &str, known: &[String]) -> (String, usize) {
    let Ok(doc) = gojson::parse(arguments.as_bytes()) else { return redact_secrets(arguments, known) };
    let twice = repeats_a_key(&doc);
    let mut doc = gojson::to_any_use_number(&doc);
    let mut count = 0;
    // without recursion (a document may nest as deep as JSON allows); with each value the name it stands under (a
    // list's values under the list's name) and the nearest credential's name above that (`{"secret": {"value":
    // "..."}}`: what an object named like a credential holds is the credential)
    let mut todo: Vec<(&mut Any, &str, &str)> = vec![(&mut doc, "", "")];
    while let Some((v, name, above)) = todo.pop() {
        let named = |text: &str| is_credential_key(name, text) || is_credential_key(above, text);
        match v {
            Any::String(text) if !text.is_empty() && !is_literal(text) && named(text) => {
                *v = Any::String(ASSIGNED.into());
                count += 1;
            }
            Any::Num(text) if named(text) => {
                *v = Any::String(ASSIGNED.into());
                count += 1;
            }
            Any::String(text) => {
                let (clean, n) = redact_secrets(text, known);
                *text = clean;
                count += n;
            }
            Any::Array(items) => todo.extend(items.iter_mut().map(|it| (it, name, above))),
            Any::Object(members) => {
                let above = if credential_key().is_match(name) { name } else { above };
                todo.extend(members.iter_mut().map(|(key, member)| (member, key.as_str(), above)));
            }
            _ => {}
        }
    }
    if count == 0 && !twice {
        return (arguments.to_owned(), 0);
    }
    let mut out = String::new();
    match gojson::write_any(&mut out, &doc, false) {
        Ok(()) => (out, count),
        Err(_) => redact_secrets(arguments, known),
    }
}

/// Whether an object of the document names a member twice. Reading keeps the last one only, so the earlier one's
/// value would pass unseen if the arguments were sent on as they came; written again they hold what was read.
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

const CAPTURE_RULES: &[&str] = &[
    r"(?m)^Filetype:\s*Flipper\b",
    r"(?mi)^RAW_Data:\s*-?\d",
    r"(?m)^(?:ATQA|SAK):\s*[0-9A-Fa-f]{2}",
    r"(?m)^UID:\s*(?:[0-9A-Fa-f]{2}\s){3,}",
    r"(?m)^Block\s+\d+:\s*(?:[0-9A-Fa-f]{2}\s){8,}",
];

fn capture_rules() -> &'static [Regex] {
    static R: OnceLock<Vec<Regex>> = OnceLock::new();
    R.get_or_init(|| CAPTURE_RULES.iter().map(|p| goregexp::compile(p).expect("capture rule")).collect())
}

/// Go's `LooksLikeCapture`: the text holds an RF/NFC capture dump.
pub fn looks_like_capture(text: &str) -> bool {
    capture_rules().iter().any(|re| re.is_match(text))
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
    out.messages = req
        .messages
        .iter()
        .map(|m| {
            let (c, n) = redact_secrets(&m.content, known);
            reds += n;
            let mut m: Message = m.clone();
            m.content = c;
            for tc in &mut m.tool_calls {
                let (a, n) = redact_arguments(&tc.function.arguments, known);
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
