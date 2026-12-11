//! The hiding rules against the Go build's, over generated settings. The Go rules were one pattern each (they are
//! written out below as they were); the rules that replaced them read the name. A security rule may only get more
//! accurate, so every generated line whose value the Go pattern hid must still be hidden, unless it falls into one of
//! the classes of ordinary settings the new rule lets through on purpose, and each of those is counted: a name that
//! is an ordinary word that merely holds a keyword (`author`, `tokenizer`, `bypass`) with no word beside it for
//! something kept secret, a name that describes the credential with a scheme's word as its value (`auth_method:
//! basic`, `authentication: enabled`), and a number under a name that counts (`max_tokens: 4096`). The tables of what
//! must and must not be hidden are in `hiding.rs`.

mod common;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use sarina::agent::secrets::{hide, secret_values};
use sarina::goregexp;
use sarina::tiers::guard::redact_secrets;

/// Go's `secretAssignRE` (agent/secrets.go) and what `secretValues` skipped.
fn go_secret_values(text: &str) -> Vec<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        goregexp::compile(
            r#"(?im)^[ \t]*(?:export[ \t]+)?["']?[\w.-]*(?:pass(?:word|wd|phrase)?|secret|token|api[_-]?key|private[_-]?key|credential|auth)[\w.-]*["']?[ \t]*[=:][ \t]*["']?([^\s"'#,;]{4,})"#,
        )
        .expect("go pattern")
    });
    RE.captures_iter(text)
        .map(|c| c[1].to_owned())
        .filter(|v| {
            !v.starts_with("[REDACTED") && !v.starts_with('$') && !["true", "false", "null"].iter().any(|l| v.eq_ignore_ascii_case(l))
        })
        .collect()
}

/// Go's assignment rule of `RedactSecrets` (tiers/guard.go).
fn go_redact(re: &Regex, text: &str) -> String {
    re.replace_all(
        text,
        |c: &regex::Captures| {
            if c[0].contains("[REDACTED:") {
                c[0].to_owned()
            } else {
                format!("{}{}[REDACTED:assignment]", &c[1], &c[2])
            }
        },
    )
    .into_owned()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[(self.next() % of.len() as u64) as usize]
    }
}

const CORES: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pass",
    "secret",
    "token",
    "tokens",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "privatekey",
    "credential",
    "credentials",
    "auth",
    "authorization",
    "oauth",
];
/// The keywords that are also parts of ordinary names: only under these may a describing or counting name pass.
const SHORT: &[&str] = &["pass", "token", "tokens", "auth", "authorization", "oauth"];
const PREFIXES: &[&str] = &[
    "",
    "",
    "max-",
    "total.",
    "db_",
    "DB_",
    "my",
    "x-",
    "app.",
    "AWS_",
    "client_",
    "user",
    "root",
    "smtp.",
    "PG",
    "ssh",
    "author_",
    "passenger_",
    "bypass-",
    "tokenizer_",
    "compass.",
    "authentication_",
    "max_",
    "total_",
    "num_",
];
const COUNTING_PREFIXES: &[&str] = &["max_", "total_", "num_", "max-", "total."];
/// Prefixes after which the Go rule for what leaves still saw the keyword at a word's start.
const WORD_START_PREFIXES: &[&str] = &["", "x-", "app.", "smtp.", "bypass-", "compass.", "max-", "total."];
const SUFFIXES: &[&str] = &[
    "",
    "",
    "",
    "_1",
    "2",
    "_file",
    "_id",
    "_key",
    "_base",
    "Value",
    ".prod",
    "-old",
    "_author",
    "_passes",
    "_string",
    "_hash",
    "_type",
    "_method",
    "_mode",
    "_scheme",
    "_enabled",
    "_required",
    "_provider",
    "_backend",
    "_count",
    "_limit",
    "_ttl",
    "_size",
    "_timeout",
];
const DESCRIBING_SUFFIXES: &[&str] = &["_type", "_method", "_mode", "_scheme", "_enabled", "_required", "_provider", "_backend"];
const COUNTING_SUFFIXES: &[&str] = &["_count", "_limit", "_ttl", "_size", "_timeout"];
const VALUES: &[&str] = &[
    "hunter22xyz",
    "S3cr3t!Pw0rd",
    "Zm9vOmJhcg==",
    "0123456789abcdef0123456789abcdef01234567",
    "550e8400-e29b-41d4-a716-446655440000",
    "/run/keys/api",
    "ldap-bind",
    "north-west",
    "Jane",
    "wJalrXUtnFEMI/K7MDENG+bPxRfiCY",
    "p@ss:w0rd/x",
    "abc}def]1x",
    "correct-horse",
    "123456",
    "12345678",
    "4096",
    "1234.5",
    "bearer",
    "Bearer",
    "basic",
    "enabled",
    "password",
    "github",
];
const SCHEME_VALUES: &[&str] = &["bearer", "basic", "enabled", "password", "github"];

/// Ordinary words that hold a keyword, what may stand around them, and the endings that keep the name a credential's.
const ORDINARY: &[&str] = &[
    "author",
    "authors",
    "authority",
    "authored",
    "tokenizer",
    "tokenize",
    "tokenization",
    "bypass",
    "compass",
    "passes",
    "passed",
    "passing",
    "passage",
    "passenger",
    "passive",
    "passthrough",
    "surpass",
];
/// Words about signing in: free only with a scheme's word under them.
const SIGNING_IN: &[&str] = &["authentication", "authenticated", "unauthenticated", "authn", "authz"];
const PLAIN_PREFIXES: &[&str] = &["", "", "db_", "my_", "x-", "app."];
const PLAIN_SUFFIXES: &[&str] = &["", "", "_email", "_name", "Date", "_id", "_string", "_key", "_code", "_pin", "_hash", "Key"];
const KEPT_SUFFIXES: &[&str] = &["_key", "_code", "_pin", "_hash", "Key"];

struct Case {
    name: String,
    value: &'static str,
    /// the class of ordinary setting it is, when the new rule may let it through
    may_pass: Option<&'static str>,
}

/// A name around a credential keyword with a value; `bare` makes half of the names ones the Go rule for what leaves
/// could see (the keyword at a word's start, the separator right after it or its `s`).
fn case(rng: &mut Rng, bare: bool) -> Case {
    let value = rng.pick(VALUES);
    let scheme = SCHEME_VALUES.iter().any(|s| value.eq_ignore_ascii_case(s));
    if rng.below(5) == 0 {
        // a name with no credential's word in it
        let (prefix, suffix) = (rng.pick(PLAIN_PREFIXES), rng.pick(PLAIN_SUFFIXES));
        let (name, may_pass) = if rng.below(3) == 0 {
            let name = format!("{prefix}{}{suffix}", rng.pick(SIGNING_IN));
            (name, scheme.then_some("a describing name with a scheme's word"))
        } else {
            let name = format!("{prefix}{}{suffix}", rng.pick(ORDINARY));
            (name, (!KEPT_SUFFIXES.contains(&suffix)).then_some("an ordinary word that holds a keyword"))
        };
        return Case { name, value, may_pass };
    }
    let (mut prefix, core, mut suffix) = (rng.pick(PREFIXES), rng.pick(CORES), rng.pick(SUFFIXES));
    if bare && rng.below(2) == 0 {
        (prefix, suffix) = (rng.pick(WORD_START_PREFIXES), rng.pick(&["", "", "s"]));
    }
    let name = format!("{prefix}{core}{suffix}");
    let name = match rng.below(4) {
        0 => name.to_ascii_uppercase(),
        1 => name.to_ascii_lowercase(),
        2 => {
            let mut c = name.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        }
        _ => name,
    };
    let number = value.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let short = SHORT.contains(&core);
    // `tokens` as the name's last word, a number after it or not (`tokens2`, `tokens_1`)
    let last_tokens = name.to_ascii_lowercase().trim_end_matches(|c: char| c.is_ascii_digit() || c == '_').ends_with("tokens");
    let counting = COUNTING_SUFFIXES.contains(&suffix) || COUNTING_PREFIXES.contains(&prefix) || last_tokens;
    let may_pass = if !short {
        None
    } else if number && counting {
        Some("a number under a counting name")
    } else if DESCRIBING_SUFFIXES.contains(&suffix) && scheme {
        Some("a describing name with a scheme's word")
    } else {
        None
    };
    Case { name, value, may_pass }
}

fn shaped(rng: &mut Rng, name: &str, v: &str, shapes: u64) -> String {
    match rng.below(shapes) {
        0 => format!("{name}={v}"),
        1 => format!("{name}: {v}"),
        2 => format!("{name} = \"{v}\""),
        3 => format!("  \"{name}\": \"{v}\","),
        4 => format!("export {name}='{v}'"),
        5 => format!("\t{name}:{v}"),
        6 => format!("{name} : {v} # note"),
        7 => format!("# settings\nhost = example.invalid\n{name}={v}\nport = 8080\n"),
        8 => format!("run it with {name}={v} now"),
        9 => format!("curl -H \"{name}: {v}\" https://example.invalid"),
        10 => format!("{{\\\"{name}\\\": \\\"{v}\\\"}}"),
        _ => format!("cfg: {{\"{name}\":\"{v}\",\"n\":1}}"),
    }
}

const ROUNDS: usize = 40_000;

/// What an answer may not repeat: the value is hidden in an answer that says it, whenever Go's pattern hid it.
#[test]
fn no_value_the_go_pattern_hid_in_an_answer_is_shown_now() {
    let mut rng = Rng(0x5a17_1a5e_c2e7_0001);
    let (mut hidden_by_go, mut hidden_now, mut only_now) = (0, 0, 0);
    let mut passed: BTreeMap<&str, (usize, String)> = BTreeMap::new();
    for _ in 0..ROUNDS {
        let c = case(&mut rng, false);
        let line = shaped(&mut rng, &c.name, c.value, 8);
        let said = format!("It is set to {} there.", c.value);
        let go = hide(&said, &go_secret_values(&line)).1;
        let now = hide(&said, &secret_values(std::slice::from_ref(&line))).1;
        hidden_by_go += go as usize;
        hidden_now += now as usize;
        only_now += (now && !go) as usize;
        if go && !now {
            let Some(class) = c.may_pass else { panic!("Go hid {:?} and it is shown now: {line:?}", c.value) };
            let e = passed.entry(class).or_insert((0, line.clone()));
            e.0 += 1;
        }
    }
    println!("answers: {ROUNDS} lines, Go hid {hidden_by_go}, hidden now {hidden_now} ({only_now} of them not by Go)");
    for (class, (n, example)) in &passed {
        println!("  let through, {class}: {n} (as {example:?})");
    }
    assert!(hidden_by_go > ROUNDS / 2, "the generator makes lines the Go pattern hid");
}

/// What may leave for another tier: the value is gone from the text, whenever Go's rule took it out.
#[test]
fn no_value_the_go_rule_redacted_leaves_now() {
    let go_rule = goregexp::compile(r#"(?i)\b(api[_-]?key|secret|token|passwd|password|credential)s?(["']?\s*[:=]\s*["']?)[^\s"',;]{6,}"#)
        .expect("go rule");
    let mut rng = Rng(0x5a17_1a5e_c2e7_0002);
    let (mut gone_by_go, mut gone_now, mut only_now) = (0, 0, 0);
    let mut passed: BTreeMap<&str, (usize, String)> = BTreeMap::new();
    for _ in 0..ROUNDS {
        let c = case(&mut rng, true);
        let text = shaped(&mut rng, &c.name, c.value, 12);
        let go = !go_redact(&go_rule, &text).contains(c.value);
        let now = !redact_secrets(&text, &[]).0.contains(c.value);
        gone_by_go += go as usize;
        gone_now += now as usize;
        only_now += (now && !go) as usize;
        if go && !now {
            let Some(class) = c.may_pass else { panic!("Go redacted {:?} and it leaves now: {text:?}", c.value) };
            let e = passed.entry(class).or_insert((0, text.clone()));
            e.0 += 1;
        }
    }
    println!("sanitize: {ROUNDS} texts, Go redacted {gone_by_go}, redacted now {gone_now} ({only_now} of them not by Go)");
    for (class, (n, example)) in &passed {
        println!("  let through, {class}: {n} (as {example:?})");
    }
    assert!(gone_by_go > ROUNDS / 20, "the generator makes texts the Go rule redacted");
}
