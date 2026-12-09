//! What counts as a secret, from both directions: the settings whose value an answer may not repeat
//! (`agent/secrets.rs`) and what is taken out of a request before it leaves for another tier (`tiers/guard.rs`,
//! Sanitize). Each has a table of what must be hidden and one of what must not be, because both mistakes cost: a
//! password that passes, or an author's name, a token count and the word "enabled" blanked in every answer. The Go
//! build's fixtures (`claims.json`, `tiers.json`) hold neither table: its rules were one pattern each.

use sarina::agent::secrets::{hide_secrets_read, secret_values};
use sarina::llm::openai::Request;
use sarina::llm::types::{FunctionCall, Message, WireToolCall};
use sarina::session::Message as Stored;
use sarina::tiers::config::{AllowData, CLASS_NO_SECRETS};
use sarina::tiers::guard::{redact_secrets, sanitize};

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
    "auth_mode = ldap-bind",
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
    }
    for word in ["type", "types", "method", "methods", "mode", "scheme", "enabled", "required", "provider", "backend"] {
        assert_eq!(found(format!("auth_{word}: ldap-bind")), none, "auth_{word}");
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
    for name in ["authn", "authz", "tokenizers", "tokenization", "tokenised", "coauthor", "unauthorized", "authentic"] {
        assert_eq!(found(format!("{name}: north-west")), none, "{name}");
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
    ("token_type: password=hunter2222", "hunter2222"),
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
    "{\"secret\": false}",
    "{\"password\": null}}",
    "secret: None)",
    "password=abc",
    "token=abc",
    "credential=\"a b c d e f\"",
    "apikey: [REDACTED:key]",
    "secret:12345",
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
    r#"{"authentication": "enabled-everywhere"}"#,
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
