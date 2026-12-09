//! What counts as a secret, from both directions: the settings whose value an answer may not repeat
//! (`agent/secrets.rs`). A table of what must be hidden and one of what must not be, because both mistakes cost: a
//! password that passes, or an author's name, a token count and the word "enabled" blanked in every answer. The Go
//! build's fixture (`claims.json`) holds neither table: its rule was one pattern.

use sarina::agent::secrets::{hide_secrets_read, secret_values};
use sarina::session::Message as Stored;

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
