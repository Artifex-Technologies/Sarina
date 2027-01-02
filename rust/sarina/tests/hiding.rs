//! What counts as a secret, from both directions: the settings whose value an answer may not repeat
//! (`agent/secrets.rs`) and what is taken out of a request before it leaves for another tier (`tiers/guard.rs`,
//! Sanitize). Each has a table of what must be hidden and one of what must not be, because both mistakes cost: a
//! password that passes, or an author's name, a token count and the word "enabled" blanked in every answer. The Go
//! build's fixtures (`claims.json`, `tiers.json`) hold neither table: its rules were one pattern each.

mod common;

use sarina::agent::secrets::{hide_secrets_read, secret_values, Known};
use sarina::llm::openai::Request;
use sarina::llm::types::{FunctionCall, Message, WireToolCall};
use sarina::session::{Message as Stored, Session};
use sarina::tiers::config::{AllowData, CLASS_NO_SECRETS};
use sarina::tiers::guard::{redact_kept, redact_secrets, sanitize};

// ---- what an answer may not repeat ----------------------------------------------------------------------------------

/// A line of tool output, and the value it gives away.
const SETTINGS_TO_HIDE: &[(&str, &str)] = &[
    ("db_password = hunter22xyz", "hunter22xyz"),
    ("auth_token: abcd1234", "abcd1234"),
    ("DB_PASSWORD=S3cr3tPassw0rd!", "S3cr3tPassw0rd!"),
    ("api-key: zzzz9999yyyy", "zzzz9999yyyy"),
    ("PGPASSWORD=pgpw12345", "pgpw12345"),
    ("clientSecret: \"cs-abcdef\"", "cs-abcdef"),
    ("accessToken: 'at-12345678'", "at-12345678"),
    ("password=123456", "123456"),
    ("export GITHUB_TOKEN=tok_live_1", "tok_live_1"),
    ("auth = \"basic-cred-1\"", "basic-cred-1"),
    ("Authorization: Zm9vOmJhcg==", "Zm9vOmJhcg=="),
    ("PGPASS=pgpass99", "pgpass99"),
    ("sshpass: sshpw123", "sshpw123"),
    ("DB_PASS=dbpass77", "dbpass77"),
    ("  \"apiKey\": \"ak-777777\",", "ak-777777"),
    ("private_key = pk-material-1", "pk-material-1"),
    ("credentials: cred-xyz-1", "cred-xyz-1"),
    ("token_url: https://example.invalid/?k=abc", "https://example.invalid/?k=abc"),
    ("auth_url: https://me:pw@example.invalid/", "https://me:pw@example.invalid/"),
    ("auth_url: https://example.invalid/T0Ab1Cd2Ef", "https://example.invalid/T0Ab1Cd2Ef"),
    ("token: https://example.invalid/", "https://example.invalid/"),
    ("AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI", "wJalrXUtnFEMI"),
    ("smtp.auth = smtp-auth-pw", "smtp-auth-pw"),
    ("authToken=atok-555", "atok-555"),
    ("rootpassword: rootpw-1", "rootpw-1"),
    ("csrftoken=csrf-abc123", "csrf-abc123"),
    ("refresh_token: rt-0001", "rt-0001"),
    ("TOKEN=tok-plain-1", "tok-plain-1"),
    ("pass: pw-plain-1", "pw-plain-1"),
    // a number is a password too, unless the name says it counts
    ("token: 987654", "987654"),
    ("API_TOKENS=tok-a1b2c3", "tok-a1b2c3"),
    // an ordinary word beside the keyword does not clear the name
    ("author_token = at-author-1", "at-author-1"),
    ("bypass_token: bt-000111", "bt-000111"),
    // names the rule does not know stay credentials
    ("passcode = 4711-open", "4711-open"),
    ("tokenid: tid-12345", "tid-12345"),
    ("authkey=ak-zzzz-1", "ak-zzzz-1"),
    ("OAuthToken: oat-2222", "oat-2222"),
    ("token_file: /run/keys/api", "/run/keys/api"),
    // a name that describes the credential holds a scheme's word; anything else under it is hidden
    ("token_type: tok-live-123456", "tok-live-123456"),
    ("auth_method=hunter22xyz", "hunter22xyz"),
    ("auth_mode = ldap-bind-pw", "ldap-bind-pw"),
    ("authentication_string: *81F5E21E35407D88", "*81F5E21E35407D88"),
    // an ordinary word beside a word for something kept secret
    ("author_key: ak-author-77", "ak-author-77"),
    ("bypass_code = 4711-0815", "4711-0815"),
    ("passenger_pin: 271828", "271828"),
    // a keyword written across the name's own words
    ("toKen: tk-odd-case", "tk-odd-case"),
    ("authorToKen = tk-odd-two", "tk-odd-two"),
    // a name that is no credential's does not shield a setting written as its value
    ("author: password=abcdef", "abcdef"),
    ("tokenizer: note: db_pass = \"nested-pw-1\"", "nested-pw-1"),
    // a sign-in header: the value is what follows the scheme's word
    ("Authorization: Bearer abcd.efgh.ijkl", "abcd.efgh.ijkl"),
    ("  \"Proxy-Authorization\": \"Basic dXNlcjpwYXNz\",", "dXNlcjpwYXNz"),
    ("auth: token tok-drf-0001", "tok-drf-0001"),
    ("DB_PWD=pwd-value-1", "pwd-value-1"),
    ("pwd: hunter22xyz", "hunter22xyz"),
];

/// Lines of tool output that give no credential away: the Go pattern took a value from every one of these.
const SETTINGS_TO_LEAVE: &[&str] = &[
    "Author: Jane Doe <jane@example.invalid>",
    "  \"author\": \"Jane Doe\",",
    "author = \"Someone Name\"",
    "authors: Jane, John",
    "AuthorDate: 2026-12-01",
    "author_email = jane@example.invalid",
    "authority: example.invalid",
    "authorized_keys: ssh-ed25519",
    "authentication: enabled",
    "unauthenticated: allowed",
    "  \"max_tokens\": 4096",
    "  \"prompt_tokens\": 1234,",
    "total_tokens: 12345",
    "completion_tokens = 2048",
    "tokens: 5120",
    "token_count: 12345",
    "max_token: 8192",
    "token_limit=100000",
    "token_type: bearer",
    "auth_method: basic",
    "auth_mode = ldap",
    "auth_provider: github",
    "PWD=/home/user/project",
    "OLDPWD=/home/user",
    "tokenizer: bert-base-uncased",
    "tokenize: whitespace",
    "compass: north-west",
    "bypass: allowed",
    "passes=1000",
    "passed: 1234 tests",
    "passenger: Jane",
    "passthrough: enabled",
    // what the Go rule already let through
    "password: true",
    "token: null",
    "secret = $SECRET_FROM_ENV",
    "api_key: [REDACTED:key]",
    "password: abc",
    "token_uri: https://oauth.example.invalid/token",
    "secret_url = http://127.0.0.1:8200/v1/secret",
];

#[test]
fn the_secret_pattern_hides_credentials() {
    assert!(SETTINGS_TO_HIDE.len() >= 15);
    for (line, value) in SETTINGS_TO_HIDE {
        assert_eq!(secret_values(&[line.to_string()]), [value.to_string()], "{line}");
        // and among other lines, as a file has them
        let file = format!("# settings\nname = example\n{line}\nport = 8080\n");
        assert_eq!(secret_values(&[file]), [value.to_string()], "{line}");
    }
}

#[test]
fn the_secret_pattern_leaves_ordinary_settings() {
    assert!(SETTINGS_TO_LEAVE.len() >= 15);
    for line in SETTINGS_TO_LEAVE {
        assert_eq!(secret_values(&[line.to_string()]), Vec::<String>::new(), "{line}");
    }
    assert_eq!(secret_values(&[SETTINGS_TO_LEAVE.join("\n")]), Vec::<String>::new());
}

/// Every word the rule lists as ordinary is here with the reason it is: an ordinary word that holds `pass`, a last
/// word that says the setting describes the credential, a word that makes a number a count. The same names with
/// what the list does not cover stay hidden: a count's name with a value that is no number, a describing word that
/// is not the last.
#[test]
fn every_ordinary_word_the_rule_knows_is_one() {
    let none = Vec::<String>::new();
    let found = |line: String| secret_values(&[line]);
    for word in [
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
    ] {
        assert_eq!(found(format!("{word}: north-west")), none, "{word}");
        assert_eq!(found(format!("{word}_token: north-west")), ["north-west"], "{word}_token");
        assert_eq!(found(format!("{word}_key: north-west")), ["north-west"], "{word}_key");
    }
    for word in ["type", "types", "method", "methods", "mode", "scheme", "enabled", "required", "provider", "backend"] {
        assert_eq!(found(format!("auth_{word}: basic")), none, "auth_{word}");
        assert_eq!(found(format!("auth_{word}: ldap-bind")), ["ldap-bind"], "auth_{word} with a value that is no scheme's word");
        assert_eq!(found(format!("{word}_token: ldap-bind")), ["ldap-bind"], "{word}_token");
        assert_eq!(found(format!("password_{word}: ldap-bind")), ["ldap-bind"], "password_{word}");
    }
    for word in [
        "count", "counts", "limit", "limits", "max", "min", "total", "num", "budget", "usage", "used", "size", "length", "len", "window",
        "ttl", "expiry", "expires", "timeout",
    ] {
        assert_eq!(found(format!("token_{word}: 12345")), none, "token_{word}");
        assert_eq!(found(format!("{word}_tokens = 1234.5")), none, "{word}_tokens");
        assert_eq!(found(format!("token_{word}: tok-12345")), ["tok-12345"], "token_{word} with a value that is no number");
        assert_eq!(found(format!("password_{word}: 12345")), ["12345"], "password_{word}");
    }
    for name in ["tokenizers", "tokenization", "tokenised", "coauthor", "unauthorized"] {
        assert_eq!(found(format!("{name}: north-west")), none, "{name}");
        assert_eq!(found(format!("{name}_key: north-west")), ["north-west"], "{name}_key");
    }
    for name in ["authn", "authz", "authentic", "authentication", "unauthenticated"] {
        assert_eq!(found(format!("{name}: required")), none, "{name}");
        assert_eq!(found(format!("{name}: north-west")), ["north-west"], "{name} with a value that is no scheme's word");
    }
    for name in ["authorization", "Authorisation", "oauth", "oauth2", "xauth", "basicauth", "passwort", "tokens"] {
        assert_eq!(found(format!("{name}: north-west")), ["north-west"], "{name}");
    }
}

fn tool(content: &str) -> Stored {
    Stored { role: "tool".into(), content: content.into(), ..Stored::default() }
}

/// What the over-broad pattern did to answers: after a `git log` the author's first name was blanked, after a model's
/// settings its token limit, after any `authentication: enabled` the word "enabled".
#[test]
fn an_answer_keeps_its_ordinary_words() {
    let msgs = [
        tool("commit 1a2b3c4\nAuthor: Jane Doe <jane@example.invalid>\nDate:   Tue Dec 1 2026\n\n    Fix the parser\n"),
        tool("{\n  \"model\": \"made-up-model\",\n  \"max_tokens\": 4096\n}\n"),
        tool("authentication: enabled\ndb_password = hunter22xyz\n"),
    ];
    let said = "The last commit was by Jane Doe; the limit is 4096 tokens and authentication is enabled.";
    assert_eq!(hide_secrets_read(said, &msgs), (said.to_owned(), false));
    let (out, changed) = hide_secrets_read("Jane Doe set the password hunter22xyz.", &msgs);
    assert_eq!((out.as_str(), changed), ("Jane Doe set the password [hidden].", true));
}

// ---- what may leave for another tier --------------------------------------------------------------------------------

/// Text of a conversation, and the value in it that may not leave. The first block is what the Go rule missed: it
/// wanted the keyword at a word's start (so nothing after `_` or a letter) and knew no escaped quote.
const TEXT_TO_REDACT: &[(&str, &str)] = &[
    ("DB_PASSWORD=S3cr3tPassw0rd!", "S3cr3tPassw0rd!"),
    ("MYSQL_ROOT_PASSWORD=hunter2hunter2", "hunter2hunter2"),
    ("client_secret: \"abcdefgh12345678\"", "abcdefgh12345678"),
    ("\"access_token\": \"ya29.a0AfH6SMBx\"", "ya29.a0AfH6SMBx"),
    ("AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENG", "wJalrXUtnFEMIK7MDENG"),
    ("export GITHUB_TOKEN=tok_live_abcdef", "tok_live_abcdef"),
    ("SECRET_KEY=django-insecure-1", "django-insecure-1"),
    ("SECRET_KEY_BASE=0123456789abcdef", "0123456789abcdef"),
    ("dbPassword=camelCasePw1", "camelCasePw1"),
    ("curl -H \"x-api-key: abcd1234efgh\" https://example.invalid", "abcd1234efgh"),
    ("X-Api-Key: abcd1234efgh", "abcd1234efgh"),
    ("my_token=abcdefghijk", "abcdefghijk"),
    ("refresh_token=rt-000111222", "rt-000111222"),
    ("DB_PASSWORD=12345678", "12345678"),
    ("passphrase: correct-horse-battery", "correct-horse-battery"),
    ("ssh_private_key = pk-material-123", "pk-material-123"),
    ("API_TOKENS=tok-a1b2c3", "tok-a1b2c3"),
    // a quote that is escaped: JSON inside a JSON string, a command inside one
    ("{\\\"password\\\": \\\"hunter2hunter2\\\"}", "hunter2hunter2"),
    ("mysql --password=\\\"hunter2hunter2\\\" -e 'show tables'", "hunter2hunter2"),
    ("{\\\"db\\\": {\\\"client_secret\\\":\\\"abcdefgh12345678\\\"}}", "abcdefgh12345678"),
    // a name that is no credential's does not shield the setting written as its value
    ("tokenizer: password=hunter2222", "hunter2222"),
    // the short keywords, which the Go rule did not have
    ("DB_PASS=dbpass7777", "dbpass7777"),
    ("PGPASS=pgpass999", "pgpass999"),
    ("sshpass: sshpw12345", "sshpw12345"),
    ("{\"auths\":{\"registry.example.invalid\":{\"auth\":\"dXNlcjpwYXNz\"}}}", "dXNlcjpwYXNz"),
    ("curl -H \"Authorization: Basic dXNlcjpwYXNz\" https://example.invalid", "dXNlcjpwYXNz"),
    ("Authorization: Bearer short.tok", "short.tok"),
    ("Proxy-Authorization: Digest abcdef123456", "abcdef123456"),
    ("DB_PWD=pwd-value-1", "pwd-value-1"),
    ("PASS=hunter2222", "hunter2222"),
    ("pass: hunter2222", "hunter2222"),
    ("auth_method: hunter2222", "hunter2222"),
    ("token_type: tok-live-123456", "tok-live-123456"),
    ("author_key: ak-author-77", "ak-author-77"),
    ("author: tokenizer: db_pass=nested-pw-1", "nested-pw-1"),
    // what the Go rule already took out
    ("password=hunter22", "hunter22"),
    ("secret:123456", "123456"),
    ("token = \"abcdefgh\", next", "abcdefgh"),
    ("api-key:xxxxxx;", "xxxxxx"),
    ("Secret = value-with-dash", "value-with-dash"),
    ("password = abc}def]123", "abc}def]123"),
];

/// Text that holds no credential and leaves as it is.
const TEXT_TO_LEAVE: &[&str] = &[
    "token_count: 12345678",
    "max_tokens: 100000",
    "\"prompt_tokens\": 1234567,",
    "total_tokens: 1234567",
    "completion_tokens=2048000",
    "tokens: 12345678",
    "tokenizer: cl100k_base",
    "tokenize: whitespace-split",
    "token_type: bearer",
    "token_limit = 1000000",
    "the password policy is documented",
    "Author: Jane Doe-Example",
    "\"author\": \"Jane Doe-Example\"",
    "authentication: required for every request",
    "authors = [\"Jane Doe-Example\"]",
    "auth_method: password",
    "auth_provider = github",
    "compass: north-west",
    "bypass: allowed-everywhere",
    "passes: 123456789",
    "PWD=/home/user/project",
    "PASS: tests/parser_basic",
    "--- PASS: TestParserBasic (0.00s)",
    "{\"secret\": false}",
    "{\"password\": null}}",
    "secret: None)",
    "password=abc",
    "token=abc",
    "credential=\"a b c d e f\"",
    "apikey: [REDACTED:key]",
    "secret:123",
];

#[test]
fn sanitize_takes_credentials_out_of_text() {
    assert!(TEXT_TO_REDACT.len() >= 15);
    for (text, value) in TEXT_TO_REDACT {
        let (out, n) = redact_secrets(text, &[]);
        assert!(!out.contains(value) && n == 1, "{text}: {out} ({n})");
        assert_eq!(out, text.replace(value, "[REDACTED:assignment]"), "only the value goes: the name and the quotes stay");
    }
}

#[test]
fn sanitize_leaves_ordinary_text() {
    assert!(TEXT_TO_LEAVE.len() >= 15);
    for text in TEXT_TO_LEAVE {
        assert_eq!(redact_secrets(text, &[]), (text.to_string(), 0), "{text}");
    }
}

/// One assistant message that calls a tool with these arguments, sanitized for a tier that takes no secrets: the
/// arguments as they would leave, and the number of redactions.
fn sent(arguments: &str) -> (String, usize) {
    let call =
        WireToolCall { id: "c1".into(), kind: "function".into(), function: FunctionCall { name: "x".into(), arguments: arguments.into() } };
    let req = Request {
        messages: vec![Message { role: "assistant".into(), tool_calls: vec![call], ..Message::default() }],
        ..Request::default()
    };
    let (out, n) = sanitize(&req, &AllowData::of(&[CLASS_NO_SECRETS]), &[]).unwrap();
    (out.messages[0].tool_calls[0].function.arguments.clone(), n)
}

/// A tool call's arguments, and the value in them that may not leave. Go ran the text rule over the JSON: a value
/// behind an escaped quote passed, and a value that was no string took the closing brace with it.
const ARGUMENTS_TO_REDACT: &[(&str, &str)] = &[
    (r#"{"command":"mysql --password=\"hunter2hunter2\" -e 'show tables'"}"#, "hunter2hunter2"),
    (r#"{"command": "export DB_PASSWORD='S3cr3tPassw0rd!' && ./run"}"#, "S3cr3tPassw0rd!"),
    (r#"{"content": "client_secret: \"abcdefgh12345678\"\nport: 8080\n"}"#, "abcdefgh12345678"),
    (r#"{"secret": 1234567}"#, "1234567"),
    (r#"{"password": 12345678, "user": "example"}"#, "12345678"),
    (r#"{"password": "abc"}"#, "abc"),
    (r#"{"env": {"DB_PASSWORD": "S3cr3t!"}}"#, "S3cr3t!"),
    (r#"{"headers": {"x-api-key": "abcd1234efgh"}}"#, "abcd1234efgh"),
    (r#"{"passwords": ["first-one", 87654321]}"#, "first-one"),
    (r#"{"passwords": ["first-one", 87654321]}"#, "87654321"),
    (r#"{"accessToken": "ya29.a0AfH6SMBx"}"#, "ya29.a0AfH6SMBx"),
    (r#"{"token": 987654}"#, "987654"),
    (r#"{"api_tokens": [["tok-a1"], "tok-b2"]}"#, "tok-a1"),
    (r#"[{"args": ["--token", "x"], "API_TOKEN": "tok-1"}]"#, "tok-1"),
    (r#"{"note":"key sk-ant-api03-ABCDEFGHIJKLMNOP here"}"#, "sk-ant-api03-ABCDEFGHIJKLMNOP"),
    (r#"{"command":"curl -H 'Authorization: Bearer abcdefghijklmnop1234'"}"#, "abcdefghijklmnop1234"),
    // the short keywords
    (r#"{"env": {"DB_PASS": "dbpass7", "PGPASS": "x"}}"#, "dbpass7"),
    (r#"{"auths": {"registry.example.invalid": {"auth": "dXNlcjpwYXNz"}}}"#, "dXNlcjpwYXNz"),
    (r#"{"headers": {"Authorization": "Basic dXNlcjpwYXNz"}}"#, "dXNlcjpwYXNz"),
    (r#"{"command": "curl -H 'Authorization: Basic dXNlcjpwYXNz' https://example.invalid"}"#, "dXNlcjpwYXNz"),
    (r#"{"pwd": "hunter22"}"#, "hunter22"),
    (r#"{"token_type": "tok-live-123456"}"#, "tok-live-123456"),
    // what an object named like a credential holds
    (r#"{"secret": {"value": "hunter2hunter2", "version": 3}}"#, "hunter2hunter2"),
    (r#"{"credentials": [{"user": "example", "pw": "hunter2"}]}"#, "hunter2"),
];

/// Arguments that leave byte for byte as they came.
const ARGUMENTS_TO_LEAVE: &[&str] = &[
    r#"{"path": "a.txt"}"#,
    r#"{ "command" : "ls -la" , "timeout" : 5 }"#,
    r#"{"secret": false}"#,
    r#"{"password": null}"#,
    r#"{"password": ""}"#,
    r#"{"max_tokens": 100000}"#,
    r#"{"token_count":12345678}"#,
    r#"{"tokens":[1234567,2]}"#,
    r#"{"author": "Jane Doe-Example"}"#,
    r#"{"authentication": "enabled"}"#,
    r#"{"cwd": "/home/user", "pwd": "/home/user/project"}"#,
    r#"{"passes": 3, "bypass": "allowed-everywhere"}"#,
    r#"{"tokenizer": "cl100k_base"}"#,
    r#"{"token_type": "bearer"}"#,
    r#"{"n": 12345678901234567890, "x": 1.50}"#,
    r#"{"content": "the password policy is documented\n"}"#,
    r#"{"query": "how do I rotate an api key?"}"#,
    "{}",
];

#[test]
fn sanitize_takes_credentials_out_of_tool_call_arguments() {
    assert!(ARGUMENTS_TO_REDACT.len() >= 15);
    for (arguments, value) in ARGUMENTS_TO_REDACT {
        let (out, n) = sent(arguments);
        assert!(!out.contains(value) && n >= 1, "{arguments}: {out} ({n})");
        assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok(), "what leaves is not JSON: {out}");
    }
    // the rest of the document is kept: other members, and numbers as they were written
    let (out, n) = sent(r#"{"password": 12345678, "user": "example", "n": 12345678901234567890}"#);
    assert_eq!((out.as_str(), n), (r#"{"n":12345678901234567890,"password":"[REDACTED:assignment]","user":"example"}"#, 1));
    // a member named twice: only the last is read, so the first does not leave (it is not counted: nothing in what
    // was read needed hiding)
    assert_eq!(sent(r#"{"command":"mysql --password=\"hunter2hunter2\"","command":"ls"}"#), (r#"{"command":"ls"}"#.to_owned(), 0));
    let (out, _) = sent(r#"{"command":"mysql --password=\"hunter2hunter2\" -e 'show tables'"}"#);
    assert_eq!(out, r#"{"command":"mysql --password=\"[REDACTED:assignment]\" -e 'show tables'"}"#);
}

#[test]
fn sanitize_leaves_ordinary_tool_call_arguments() {
    assert!(ARGUMENTS_TO_LEAVE.len() >= 15);
    for arguments in ARGUMENTS_TO_LEAVE {
        assert_eq!(sent(arguments), (arguments.to_string(), 0), "{arguments}");
    }
}

/// Arguments that are not JSON get the text rules, and arguments nested as deep as JSON may be are read without the
/// stack growing with them.
#[test]
fn sanitize_reads_arguments_that_are_cut_or_deep() {
    let (out, n) = sent(r#"{"command": "export DB_PASSWORD=S3cr3tPassw0rd!"#);
    assert_eq!((out.as_str(), n), (r#"{"command": "export DB_PASSWORD=[REDACTED:assignment]"#, 1));
    let deep = format!("{}{{\"password\":\"hunter2hunter2\"}}{}", "[".repeat(5000), "]".repeat(5000));
    let (out, n) = sent(&deep);
    assert_eq!((out, n), (deep.replace("hunter2hunter2", "[REDACTED:assignment]"), 1));
    // deeper than a JSON reader goes: not JSON to it, so the text rules
    let deeper = format!("{}{{\"password\":\"hunter2hunter2\"}}", "[".repeat(20_000));
    let (out, n) = sent(&deeper);
    assert!(!out.contains("hunter2hunter2") && n == 1);
}

/// What is written again after a redaction is the document that was read: numbers as they were written, an escape
/// that names no character as JSON's readers read it, and always JSON.
#[test]
fn sanitized_arguments_are_the_document_that_was_read() {
    let (out, n) = sent(
        r#"{"password": "hunter2hunter2", "big": 1e30, "zero": -0, "exact": 1.50, "long": 12345678901234567890, "half": "\ud800", "pair": "😀", "nul": "\u0000"}"#,
    );
    assert_eq!(n, 1);
    for kept in
        [r#""big":1e30"#, r#""zero":-0"#, r#""exact":1.50"#, r#""long":12345678901234567890"#, r#""password":"[REDACTED:assignment]""#]
    {
        assert!(out.contains(kept), "{kept} is not in {out}");
    }
    let read: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("what leaves is not JSON ({e}): {out}"));
    assert_eq!((read["half"].as_str(), read["pair"].as_str(), read["nul"].as_str()), (Some("\u{fffd}"), Some("\u{1f600}"), Some("\0")));
    // a member named three times, a credential among the ones that are not read
    let (out, _) = sent(r#"{"a": {"password": "first-pw-1", "password": "second-pw-2", "password": false}}"#);
    assert_eq!(out, r#"{"a":{"password":false}}"#);
}

/// The cost of the rules grows with the text, not with its square: a value is one run without white space, and a
/// name that is no credential's has its value read on for a setting inside it, so a run of `tokenizer:` after
/// `tokenizer:` was read once for each of them. As deep as a JSON reader goes, nothing is read by recursion.
#[test]
fn hostile_text_and_arguments_are_read_in_bounded_time_and_stack() {
    let started = std::time::Instant::now();
    for shield in ["tokenizer:", "author=", "bypass:\\\""] {
        let run = shield.repeat((1 << 15) / shield.len());
        let text = format!("{run}db_password=hunter2hunter2 {run}");
        let (out, n) = redact_secrets(&text, &[]);
        assert!(out.len() >= 2 * run.len() && n <= 1, "{shield}");
        assert_eq!(secret_values(&[text]).len(), 0, "{shield}: more ordinary names in front than are read through");
        let (_, n) = sent(&format!("{{\"command\": \"{}\"}}", run.replace('"', "'").replace('\\', "")));
        assert_eq!(n, 0, "{shield}");
    }
    // few enough ordinary names in front are read through
    assert_eq!(secret_values(&["author: tokenizer: bypass: compass: db_password=hunter2hunter2".to_owned()]), ["hunter2hunter2"]);
    let (out, n) = redact_secrets("author:tokenizer:bypass:compass:db_password=hunter2hunter2", &[]);
    assert_eq!((out.as_str(), n), ("author:tokenizer:bypass:compass:db_password=[REDACTED:assignment]", 1));

    for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
        let deep = format!("{}{{\"password\":\"hunter2hunter2\"}}{}", open.repeat(9_990), close.repeat(9_990));
        let (out, n) = sent(&deep);
        assert_eq!((out, n), (deep.replace("hunter2hunter2", "[REDACTED:assignment]"), 1));
        let deeper = format!("{}{{\"password\":\"hunter2hunter2\"}}{}", open.repeat(20_000), close.repeat(20_000));
        let (out, n) = sent(&deeper);
        assert!(!out.contains("hunter2hunter2") && n == 1);
    }
    // one long line of results, and one of code
    for (piece, hidden) in [("PASS: abcd ", true), ("token=a.b(c);", false)] {
        let (_, n) = redact_kept(&piece.repeat((1 << 17) / piece.len()), !hidden);
        assert!(n > 5_000, "{piece}: {n}");
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(30), "took {:?}", started.elapsed());
}

// ---- what a session keeps -------------------------------------------------------------------------------------------

fn session(messages: Vec<Stored>) -> Session {
    Session { id: "s1".into(), messages, ..Session::default() }
}

fn texts(s: &Session) -> Vec<&str> {
    s.messages.iter().map(|m| m.content.as_str()).collect()
}

/// A message is read once, however often the session is looked at, and read again when its text is another one. A value
/// is hidden where it stood before it was known for one too, and after the result that named it was cleared.
#[test]
fn each_message_is_read_once() {
    let said = |role: &str, text: &str| Stored { role: role.into(), content: text.into(), ..Stored::default() };
    let mut s = session(vec![said("user", "is it hunter22xyz?"), tool("db_password=hunter22xyz"), said("assistant", "It is hunter22xyz.")]);
    let mut known = Known::default().for_session("s1");
    for _ in 0..4 {
        known.keep(&mut s);
        assert_eq!(texts(&s), ["is it [REDACTED:secret]?", "db_password=[REDACTED:assignment]", "It is [hidden]."]);
    }
    assert_eq!((known.passes(), known.values()), (3, &["hunter22xyz".to_owned()][..]));

    s.messages.push(tool("api_key=abcdefgh123, and abcdefgh123 once more"));
    s.messages[1].content = "[Output cleared]".into();
    s.messages.push(tool("login hunter22xyz"));
    for _ in 0..4 {
        known.keep(&mut s);
    }
    assert_eq!(texts(&s)[3..], ["api_key=[REDACTED:assignment], and [REDACTED:secret] once more", "login [REDACTED:secret]"]);
    assert_eq!(known.passes(), 6);

    // another conversation knows nothing of it
    let helper = known.for_helper().for_session("s3");
    assert_eq!((helper.values(), helper.passes()), (known.values(), 0));
    assert!(known.for_session("s2").values().is_empty());
}

/// Everything else the file holds goes the same way: the context, the record of changes, a message's metadata.
#[test]
fn the_rest_of_a_session_is_hidden_too() {
    use sarina::goany::Any;
    let text = |t: &str| Any::String(t.into());
    let mut s = session(vec![tool("db_password=hunter22xyz")]);
    s.messages[0].metadata.insert("command".into(), text("mysql --password=hunter22xyz"));
    s.system_prompt_parts = vec!["Sign in with api_key=abcdefgh123.".into()];
    s.user_context.set("claudeMd", "DB_PASS=dbpass7777");
    s.file_history = vec![[("command".to_owned(), text("login hunter22xyz"))].into()];
    Known::default().keep(&mut s);
    let file = s.marshal().unwrap();
    for value in ["hunter22xyz", "abcdefgh123", "dbpass7777"] {
        assert!(!file.contains(value), "{value}: {file}");
    }
    assert!(file.contains("login [REDACTED:secret]") && file.contains("mysql --password=[REDACTED:assignment]"), "{file}");
}

/// In JSON only strings are changed, so a value that is a number elsewhere leaves a call's arguments readable, and
/// one that JSON writes with an escape is found.
#[test]
fn a_calls_arguments_stay_json_when_a_value_is_blanked() {
    let mut m = Stored { role: "assistant".into(), content: "409612 it is".into(), ..Stored::default() };
    m.tool_calls = vec![Default::default(); 4];
    m.tool_calls[0].function.arguments = r#"{"timeout":409612,"command":"login 409612 pa\u0026sw0rd"}"#.into();
    m.tool_calls[1].function.arguments = r#"{ "timeout": 409612 }"#.into();
    m.tool_calls[2].function.arguments = r#"{"command": "login 409612"#.into(); // not JSON: cut off
    m.tool_calls[3].function.arguments = r#"{"plan":"1. export DB_PASSWORD=Made-up-1\n2. Done"}"#.into();
    let mut s = session(vec![m, tool("password = pa&sw0rd"), tool("token: 409612")]);
    Known::default().keep(&mut s);
    let args: Vec<&str> = s.messages[0].tool_calls.iter().map(|c| c.function.arguments.as_str()).collect();
    assert_eq!(
        args,
        [
            r#"{"command":"login [REDACTED:secret] [REDACTED:secret]","timeout":409612}"#,
            r#"{ "timeout": 409612 }"#,
            r#"{"command": "login [REDACTED:secret]"#,
            r#"{"plan":"1. export DB_PASSWORD=[REDACTED:assignment]\n2. Done"}"#,
        ]
    );
    assert_eq!(s.messages[0].content, "[hidden] it is");
}

/// A word that stands under a credential's name is not taken out of every other text: a listing with `password: String`
/// in it would leave none of the code after it readable.
#[test]
fn a_plain_word_is_hidden_only_behind_its_name() {
    let mut s = session(vec![tool("password: String\nname: String\npin_token: 1234\nport: 1234\n")]);
    Known::default().keep(&mut s);
    assert_eq!(texts(&s), ["password: [REDACTED:assignment]\nname: String\npin_token: [REDACTED:assignment]\nport: 1234\n"]);
}

/// A date, a version, an address in numbers and a path are what work goes on with: hidden behind a credential's name, and
/// nowhere else. Nor does a word after `auth:` in what the person wrote go from every other text.
#[test]
fn what_work_needs_is_hidden_only_behind_a_credentials_name() {
    let values = ["2027-01-02", "2.11", "127.0.0.1:5432", "src/token.rs", "./tools/sign-in", "~/.config/x1", "/run/x1/db"];
    for value in values {
        let mut s = session(vec![tool(&format!("last_auth: {value}\n")), tool(&format!("seen: {value}\n"))]);
        Known::default().keep(&mut s);
        assert_eq!(texts(&s), ["last_auth: [REDACTED:assignment]\n", &format!("seen: {value}\n")]);
    }
    let asked = Stored { role: "user".into(), content: "It is about auth: sign-in fails.".into(), ..Stored::default() };
    let mut s = session(vec![asked, tool("the sign-in page")]);
    Known::default().keep(&mut s);
    assert_eq!(texts(&s)[1], "the sign-in page");
}

/// Source code, as read_file shows it: an expression or a type behind a name is none of the secrets, a text in quotes, a
/// number and what a comment or a text in quotes sets is one.
#[test]
fn source_code_stays_readable() {
    for line in [
        "token = parser.next_token()",
        "    let token = lexer.advance(true)?;",
        "pub password: String,",
        "    auth: Option<AuthConfig>,",
        "self.api_key = args.api_key",
        "url = f\"https://example.invalid/?token={token}\"",
        "password = tokens[1]",
        "fn ask(text: &str, max_tokens: i64) -> Reply {",
    ] {
        assert_eq!(redact_kept(line, true), (line.to_owned(), 0));
        assert!(redact_kept(line, false).1 > 0, "{line}: what is not known for code is hidden");
        for shown in [
            format!("src/a.py:12:{line}"),
            format!("12 | {line}"),
            format!("See:\n```python\n{line}\n```\n"),
            format!("diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n+{line}\n"),
        ] {
            assert_eq!(redact_kept(&shown, false), (shown.clone(), 0));
        }
        // what leaves the computer is hidden as before
        assert!(redact_secrets(line, &[]).1 > 0, "{line}");
    }
    for line in [
        "password = \"made-up-pw\"",
        "const TOKEN: &str = \"made-up-pw\";",
        "password = 12345678",
        "# password: made-up-pw",
        "connect(\"db\") // password: made-up-pw",
        "run(\"mysql --password=made-up-pw -e x\")",
        "DB_PASSWORD=hunter2hunter",
        "# password:i64hunter2",
    ] {
        let (out, n) = redact_kept(line, true);
        assert!(n == 1 && !out.contains("made-up-pw") && !out.contains("12345678") && !out.contains("hunter2"), "{line}: {out}");
    }
    // a path in code is no setting, wherever it is written
    let shown = "  12: sarina::agent::secrets::Known::keep\nerror: no `Known` in `crate::secrets::Names`";
    assert_eq!(redact_kept(shown, false), (shown.to_owned(), 0));
    assert_eq!(redact_kept("password::hunter2hunter", false).1, 1);
    let shown = "```\npassword: String,\n```\ndiff --git a/a.ini b/a.ini\n+++ b/a.ini\n+password = String\n```sh\nPASSWORD=words\n```";
    assert_eq!(redact_kept(shown, false).1, 3, "no language, a settings file, a shell script");
}

// ---- a test's result line -------------------------------------------------------------------------------------------

/// Lines of a test run, which are no settings.
const RESULTS_TO_LEAVE: &[&str] = &[
    "PASS: tests/parser_basic",
    "PASS: tests/utf8_decode2.sh",
    "PASS: tests/x",
    "PASS: gcc.dg/foo-1.c (test for excess errors)",
    "PASS: crate::parser::handles_empty",
    "PASS: TestParserBasic (0.00s)",
    "PASS: TestHTTPServer2",
    "PASS: test_login",
    "PASS: test-login-2",
    "PASS: parser.test.js",
    "PASS: 1234",
    "PASS: 120/120",
    "FAIL: tests/parser_basic",
    "WARN: parser-is-slow-2",
    "PASS: parser handles empty input\nPASS: unicode is kept",
    "PASS: parser_basic\nFAIL: lexer_basic",
    "SKIP: lexer_basic\nPASS: parser_basic",
];

/// What may be a password, in a line that begins the same way.
const PASSWORDS_TO_HIDE: &[(&str, &str)] = &[
    ("PASS: hunter2-like-value", "hunter2-like-value"),
    ("PASS: hunter2222", "hunter2222"),
    ("PASS: correct-horse-battery", "correct-horse-battery"),
    ("PASS: swordfish", "swordfish"),
    ("USER: admin\nPASS: swordfish", "swordfish"),
    ("PASS: swordfish\nPASS: dragonfly", "swordfish"),
    ("FAIL: lexer_basic\nPASS: hunter2222", "hunter2222"),
    ("PASS: Tr0ub4dor/3", "Tr0ub4dor/3"),
    ("PASS: aGVsbG8/d29ybGQ", "aGVsbG8/d29ybGQ"),
    ("PASS: dGVzdDp0ZXN0/w==", "dGVzdDp0ZXN0/w=="),
    ("PASS: q8Zk/Lm2", "q8Zk/Lm2"),
    ("PASS: 12345678", "12345678"),
    ("PASS: p@ss/w0rd!", "p@ss/w0rd!"),
    ("PASS=tests/x", "tests/x"),
    ("pass: tests/x", "tests/x"),
    ("DB_PASS: tests/x", "tests/x"),
    ("PASSWORD: tests/x", "tests/x"),
];

#[test]
fn a_tests_result_line_stays_readable_and_a_password_does_not() {
    let scrub = sarina::runkit::scrubber(&[]);
    for text in RESULTS_TO_LEAVE {
        assert_eq!(secret_values(&[text.to_string()]), Vec::<String>::new(), "{text}");
        assert_eq!(redact_secrets(text, &[]), (text.to_string(), 0), "{text}");
        assert_eq!(redact_kept(text, false), (text.to_string(), 0), "{text}");
        assert_eq!(scrub(text), *text);
    }
    for (text, value) in PASSWORDS_TO_HIDE {
        assert!(secret_values(&[text.to_string()]).iter().any(|v| v == value), "{text}");
        for out in [redact_secrets(text, &[]).0, redact_kept(text, false).0, scrub(text)] {
            assert!(!out.contains(value), "{text}: {out}");
        }
    }
}
