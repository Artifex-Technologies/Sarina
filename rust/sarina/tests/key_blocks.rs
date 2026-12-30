//! A private key that stands in a file Sarina reads stays on this computer. The conversation is run as the program runs
//! it: the tools' results through the first filter (`session/redact.rs`, in the agent's loop), the transcript sent on
//! through the second (`tiers/guard.rs`, in the router, for every online kind, and in the digest the claude CLI gets),
//! and neither a request nor the saved conversation holds a piece of the key. The two cancelled each other out before
//! (SAR-251): the first took only the block's first line, which was how the second knew the block. Tokens, AWS keys,
//! settings and capture dumps go the same way. The other direction costs too, so there is a table of texts that only
//! name a key's first line and keep the rest. The keys are made up (random bytes in the right shape) and the models are
//! scripted stand-ins on loopback ports.

mod common;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sarina::agent::run::{Agent, Options, TierTracker};
use sarina::config::{default_runtime, ContextConfig, ModelConfig, RuntimeConfig};
use sarina::goctx::Ctx;
use sarina::gotime::Time;
use sarina::heimdall::Grants;
use sarina::llm::client::Client;
use sarina::llm::openai::Request;
use sarina::llm::types::Message;
use sarina::llm::Completer;
use sarina::session::message::tool_result_body;
use sarina::session::redact::redact;
use sarina::session::Session;
use sarina::tiers::config::{AllowData, CLASS_NO_SECRETS};
use sarina::tiers::guard::{redact_secrets, sanitize};
use sarina::tiers::resource::{Sample, Sampler};
use sarina::tiers::router::{self, Router};
use sarina::tools::registry::{Builder, Tool};
use serde_json::{json, Value};

// ---- made-up keys ---------------------------------------------------------------------------------------------------

/// Numbers that are the same in every run (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 24) as u8).collect()
    }
}

fn lines(text: &str, width: usize) -> Vec<String> {
    text.as_bytes().chunks(width).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect()
}

/// A made-up block: its first line, the lines of its body, its last line.
struct Block {
    label: &'static str,
    /// lines between the first one and the body (an encrypted key's, a PGP block's)
    head: Vec<&'static str>,
    body: Vec<String>,
}

impl Block {
    /// `bytes` random bytes in base64 under `label`, in lines of `width`, beginning as that kind of key begins.
    fn new(rng: &mut Rng, label: &'static str, start: &str, bytes: usize, width: usize) -> Block {
        let body = format!("{start}{}", sarina::trust::std_base64_encode(&rng.bytes(bytes)));
        Block { label, head: vec![], body: lines(&body, width) }
    }

    /// OpenVPN's shared key: 16 lines of 32 hexadecimal digits.
    fn static_key(rng: &mut Rng) -> Block {
        let hex: String = rng.bytes(256).iter().map(|b| format!("{b:02x}")).collect();
        Block { label: "OpenVPN Static key V1", head: vec![], body: lines(&hex, 32) }
    }

    fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("-----BEGIN {}-----", self.label)];
        out.extend(self.head.iter().map(|h| h.to_string()));
        out.extend(self.body.iter().cloned());
        out.push(format!("-----END {}-----", self.label));
        out
    }

    fn text(&self) -> String {
        self.lines().join("\n") + "\n"
    }
}

/// Every piece of the keys' bodies: so many characters in a row, and a last line that is shorter as one piece.
struct Pieces(HashSet<String>, std::ops::RangeInclusive<usize>);

impl Pieces {
    fn of(blocks: &[&Block]) -> Pieces {
        Pieces::sized(blocks, 8..=12)
    }

    /// Pieces of at most `sizes` characters, and none that is smaller.
    fn sized(blocks: &[&Block], sizes: std::ops::RangeInclusive<usize>) -> Pieces {
        let mut all = HashSet::new();
        for line in blocks.iter().flat_map(|b| &b.body) {
            let n = line.len().min(*sizes.end());
            all.extend((0..=line.len() - n).map(|i| line[i..i + n].to_owned()).filter(|p| p.len() >= *sizes.start()));
        }
        Pieces(all, sizes)
    }

    /// The first piece of a key `text` holds.
    fn found<'a>(&'a self, text: &str) -> Option<&'a str> {
        let b = text.as_bytes();
        (0..b.len()).find_map(|i| {
            self.1.clone().rev().filter_map(|n| std::str::from_utf8(b.get(i..i + n)?).ok()).find_map(|p| self.0.get(p)).map(String::as_str)
        })
    }
}

#[track_caller]
fn assert_none(keys: &Pieces, what: &str, text: &str) {
    if let Some(p) = keys.found(text) {
        let at = text.find(p).unwrap();
        let from = (0..=at.saturating_sub(80)).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        let to = (at + p.len()..=text.len()).find(|&i| text.is_char_boundary(i)).unwrap();
        panic!("{what} holds the key ({p}): ...{}", &text[from..to]);
    }
}

/// The files a private key is found in: a name the file tools do not refuse, the text, the keys in it, and lines of it
/// that are no secret and stay.
struct Case {
    file: &'static str,
    text: String,
    keys: Vec<Block>,
    stays: Vec<String>,
}

fn cases() -> Vec<Case> {
    let mut rng = Rng(0x5a41_5241_0251);
    let r = &mut rng;
    let mut out = Vec::new();

    let (ca, key, shared) =
        (Block::new(r, "CERTIFICATE", "MII", 300, 64), Block::new(r, "PRIVATE KEY", "MIIEv", 1218, 64), Block::static_key(r));
    out.push(Case {
        file: "office.ovpn",
        text: format!(
            "client\nremote vpn.example.invalid 1194\n<ca>\n{}</ca>\n<key>\n{}</key>\n<tls-crypt>\n#\n# 2048 bit OpenVPN static key\n#\n{}</tls-crypt>\nverb 3\n",
            ca.text(),
            key.text(),
            shared.text()
        ),
        stays: ca.lines().into_iter().chain(["remote vpn.example.invalid 1194".into(), "verb 3".into()]).collect(),
        keys: vec![key, shared],
    });

    let key = Block::new(r, "PRIVATE KEY", "MIIEv", 1217, 64);
    let doc = json!({"type": "service_account", "project_id": "made-up-project", "private_key": key.text(),
        "client_email": "robot@made-up-project.example.invalid", "token_uri": "https://oauth.example.invalid/token"});
    out.push(Case {
        file: "cloud-account.json",
        text: serde_json::to_string_pretty(&doc).unwrap() + "\n",
        stays: vec!["made-up-project".into(), "robot@made-up-project.example.invalid".into(), "https://oauth.example.invalid/token".into()],
        keys: vec![key],
    });

    let key = Block::new(r, "RSA PRIVATE KEY", "MIIE", 1190, 64);
    out.push(Case {
        file: "values.yaml",
        text: format!(
            "replicas: 2\ntls:\n  key: |\n{}  host: made-up.example.invalid\nport: 8443\n",
            key.lines().iter().map(|l| format!("    {l}\n")).collect::<String>()
        ),
        stays: vec!["replicas: 2".into(), "host: made-up.example.invalid".into(), "port: 8443".into()],
        keys: vec![key],
    });

    let mut key = Block::new(r, "EC PRIVATE KEY", "MHcCAQEEI", 113, 64);
    key.head = vec!["Proc-Type: 4,ENCRYPTED", "DEK-Info: AES-256-CBC,0123456789ABCDEF0123456789ABCDEF", ""];
    out.push(Case {
        file: "stunnel.conf",
        text: format!("; made-up tunnel\naccept = 8443\n{}connect = 127.0.0.1:8080\n", key.text()).replace('\n', "\r\n"),
        stays: vec!["; made-up tunnel".into(), "accept = 8443".into(), "connect = 127.0.0.1:8080".into()],
        keys: vec![key],
    });

    let ssh = Block::new(r, "OPENSSH PRIVATE KEY", "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW", 260, 70);
    let mut pgp = Block::new(r, "PGP PRIVATE KEY BLOCK", "lQOYBG", 700, 64);
    pgp.head = vec!["Version: made-up 1.0", "Comment: https://example.invalid", ""];
    out.push(Case {
        file: "keys-of-the-old-server.txt",
        text: format!(
            "The old server's keys, to be thrown away.\n\n{}\nand its mail key:\n\n{}\nNothing else is left.\n",
            ssh.text(),
            pgp.text()
        ),
        stays: vec!["The old server's keys, to be thrown away.".into(), "and its mail key:".into(), "Nothing else is left.".into()],
        keys: vec![ssh, pgp],
    });
    out
}

// ---- stand-ins ------------------------------------------------------------------------------------------------------

/// A model on a loopback port, an OpenAI-compatible or an Anthropic one by the path it is asked at: each request that
/// carries a conversation is answered with the next of `script` (the last one again when they run out), and its body kept.
struct Model {
    url: String,
    seen: Arc<Mutex<Vec<String>>>,
}

enum Say {
    Text(&'static str),
    Call(&'static str, Value),
}

impl Model {
    fn new(script: Vec<Say>) -> Model {
        use std::io::{BufRead, BufReader, Read, Write};
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut c in ln.incoming().flatten() {
                let _ = c.set_read_timeout(Some(Duration::from_secs(10)));
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut first, mut line, mut n) = (String::new(), String::new(), 0usize);
                while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if first.is_empty() {
                        first.clone_from(&line);
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0u8; n.min(8 << 20)];
                let _ = r.read_exact(&mut body);
                let answer = if first.starts_with("POST ") {
                    let mut log = log.lock().unwrap();
                    let i = log.len();
                    log.push(String::from_utf8_lossy(&body).into_owned());
                    match (&script[i.min(script.len() - 1)], first.contains("/messages")) {
                        (Say::Text(t), true) => json!({"id": "m", "type": "message", "role": "assistant", "model": "made-up",
                            "content": [{"type": "text", "text": t}], "stop_reason": "end_turn",
                            "usage": {"input_tokens": 1, "output_tokens": 1}}),
                        (Say::Call(..), true) => unreachable!("the online models only answer"),
                        (say, false) => {
                            let message = match say {
                                Say::Text(t) => json!({"role": "assistant", "content": t}),
                                Say::Call(name, args) => json!({"role": "assistant", "content": "", "tool_calls": [{"id": format!("c{i}"),
                                    "type": "function", "function": {"name": name, "arguments": args.to_string()}}]}),
                            };
                            json!({"id": "c", "object": "chat.completion", "choices": [{"index": 0, "message": message, "finish_reason": "stop"}],
                                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}})
                        }
                    }
                } else {
                    json!({"data": []})
                };
                let answer = answer.to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Model { url, seen }
    }

    fn asked(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// A machine with nothing to do, so the router looks at no real one.
struct Idle;

impl Sampler for Idle {
    fn sample(&self, _: &Ctx) -> Sample {
        Sample::default()
    }
}

/// A made-up workspace, removed at the end.
struct Bench {
    top: PathBuf,
    ws: String,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

impl Bench {
    fn new(name: &str) -> Bench {
        let top = common::home::top().join(format!("key-blocks-{name}"));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("ws")).unwrap();
        let ws = top.join("ws").to_str().unwrap().to_owned();
        Bench { top, ws }
    }

    fn runtime(&self) -> RuntimeConfig {
        let mut rt = default_runtime(&self.ws);
        rt.disable_claude_md_discovery = true;
        rt.permissions.allow_shell_commands = true;
        rt.session_directory = self.top.join("sessions").to_str().unwrap().to_owned();
        rt.context_management =
            Some(ContextConfig { disable_notes: true, disable_llm_compaction: true, disable_discovery: true, ..Default::default() });
        rt
    }

    /// An agent as the chat builds one: with read_file, grep_search and bash, asking `client`.
    fn agent(&self, client: Arc<dyn Completer>, tiers: Option<Arc<dyn TierTracker>>) -> Agent {
        let mut tools: Vec<Tool> = sarina::tools::files::file_tools();
        tools.extend(sarina::tools::exec::shell_tools());
        tools.retain(|t| ["read_file", "grep_search", "bash"].contains(&t.spec.name.as_str()));
        Agent::new(Options {
            model: base(""),
            runtime: self.runtime(),
            client,
            tools: Builder { extra: tools, ..Builder::default() },
            prompt: Default::default(),
            context_window: 1_000_000,
            now: Arc::new(|| Time::from_unix(1_798_000_000, 0)),
            home: self.ws.clone(),
            on_event: None,
            getenv: Arc::new(|k: &str| if k == "SARINA_LESSONS_FILE" { "off".into() } else { String::new() }),
            discoverer: None,
            scanner: None,
            tiers,
            session_env: BTreeMap::new(),
            parent_link: None,
            approver: None,
            confirm: None,
            procs: None,
            subagents: None,
        })
        .unwrap()
    }

    /// The bytes of the saved conversation.
    fn saved(&self, id: &str) -> String {
        std::fs::read_to_string(sarina::session::path(&self.runtime().session_directory, id)).unwrap()
    }

    /// The answer when the saved conversation is taken up again and only `tier` can answer, or why there is none.
    fn go_on(&self, saved: &str, tier: Value, cli_dir: &str) -> Result<String, String> {
        let r = router(tier, cli_dir);
        let stored: Session = sarina::session::parse(saved.as_bytes()).unwrap();
        let mut a = self.agent(r.clone(), Some(r));
        match a.resume(&Ctx::background(), "Go on.", stored) {
            (Some(res), None) => Ok(res.final_output),
            (_, err) => Err(format!("{err:?}")),
        }
    }

    /// The saved conversation in which this computer's model made one call to look at a file with this text, and what an
    /// online tier is sent when it goes on there (nothing when the conversation is refused).
    fn read_then_go_on(&self, text: &str, call: Say) -> (String, Vec<String>) {
        std::fs::write(format!("{}/{FILE}", self.ws), text).unwrap();
        let local = Model::new(vec![call, Say::Text("I read it.")]);
        let mut a = self.agent(Arc::new(Client::new(base(&local.url))), None);
        let (res, err) = a.run(&Ctx::background(), "Read the file.");
        let saved = self.saved(&res.unwrap_or_else(|| panic!("{text}: {err:?}")).session_id);
        let far = Model::new(vec![Say::Text("Done.")]);
        let tier = json!({"name": "claude", "kind": "claude", "base_url": far.url, "model": "m", "api_key_env": "MADE_UP_KEY"});
        let answer = self.go_on(&saved, tier, "");
        assert_eq!(answer.as_deref() == Ok("Done."), !far.asked().is_empty(), "{text}: {answer:?}");
        (saved, far.asked())
    }
}

/// The file [`Bench::read_then_go_on`] writes.
const FILE: &str = "notes.txt";

fn base(url: &str) -> ModelConfig {
    ModelConfig {
        model: "made-up-model".into(),
        base_url: if url.is_empty() { String::new() } else { format!("{url}/v1") },
        api_key: "not-a-real-key".into(),
        timeout_seconds: 20.0,
        ..Default::default()
    }
}

/// The router the chat puts between the agent and the models, with this computer's own model down, so the conversation
/// goes on to `tier`.
fn router(tier: Value, cli_dir: &str) -> Arc<Router> {
    let doc = json!({"tiers": [{"name": "local", "base_url": format!("http://{}/v1", common::dead_address())}, tier]});
    let opt = router::Options {
        config: sarina::tiers::config::parse(doc.to_string().as_bytes()).unwrap(),
        base: base(""),
        getenv: Box::new(|k| if k == "MADE_UP_KEY" { "made-up-tier-key-0123456789".into() } else { String::new() }),
        sampler: Some(Box::new(Idle)),
        workdir: cli_dir.into(),
        grants: Some(Box::new(Grants::default)),
        ..Default::default()
    };
    // one Router is the agent's transport and its tier tracker, on the agent's thread
    #[allow(clippy::arc_with_non_send_sync)]
    Arc::new(Router::new(opt).unwrap())
}

/// A `claude` that keeps the arguments it is run with beside itself.
fn claude_cli(dir: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let path = format!("{dir}/claude");
    let script = "#!/bin/sh\n[ \"$1\" = --version ] && { echo made-up; exit 0; }\n{ printf '%s\\n' \"$@\"; cat; } >> \"${0%/*}/asked\"\n\
        printf '{\"type\":\"result\",\"is_error\":false,\"num_turns\":1,\"result\":\"Done.\",\"session_id\":\"s\",\"total_cost_usd\":0}'\n";
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

// ---- a whole conversation ---------------------------------------------------------------------------------------------

/// The file read as the tools read it (whole, by its lines' numbers, searched, printed by the shell), the conversation
/// saved, then taken up again with this computer's model down, once for every online kind.
#[test]
fn a_private_key_in_a_file_reaches_no_provider_and_no_saved_conversation() {
    for case in cases() {
        let keys = Pieces::of(&case.keys.iter().collect::<Vec<_>>());
        assert!(keys.found(&case.text).is_some(), "{}: the file holds its key", case.file);
        let b = Bench::new(case.file);
        std::fs::write(format!("{}/{}", b.ws, case.file), &case.text).unwrap();
        let n = case.text.lines().count();
        let local = Model::new(vec![
            Say::Call("read_file", json!({"path": case.file})),
            Say::Call("read_file", json!({"path": case.file, "start_line": 1, "end_line": n})),
            Say::Call("grep_search", json!({"pattern": ".", "path": case.file, "max_matches": 500})),
            Say::Call("bash", json!({"command": format!("cat {}", case.file)})),
            Say::Call("bash", json!({"command": format!("cat -n {0}; grep -n . {0} /dev/null", case.file)})),
            Say::Text("I read it."),
        ]);
        let mut a = b.agent(Arc::new(Client::new(base(&local.url))), None);
        let (res, err) = a.run(&Ctx::background(), "Read the file and tell me what it sets up.");
        let res = res.unwrap_or_else(|| panic!("{}: {err:?}", case.file));
        assert_eq!((res.final_output.as_str(), res.tool_calls), ("I read it.", 5), "{}: {err:?}", case.file);

        // the first filter: what the model is told and what is kept
        for (i, body) in local.asked().iter().enumerate() {
            assert_none(&keys, &format!("{}: request {i} to this computer's model", case.file), body);
        }
        let saved = b.saved(&res.session_id);
        assert_none(&keys, &format!("{}: the saved conversation", case.file), &saved);
        for m in res.transcript.iter().filter(|m| m.role == "tool") {
            let body: Value = serde_json::from_str(&m.content).unwrap_or_else(|e| panic!("{}: {e}: {}", case.file, m.content));
            let text = body["content"].as_str().unwrap();
            assert!(text.contains("[REDACTED:pem]"), "{}: {text}", case.file);
            for line in &case.stays {
                assert!(text.contains(line.as_str()), "{}: {line} is gone from {text}", case.file);
            }
        }

        // both filters: what leaves this computer when the conversation goes on
        let dir = b.top.join("cli").to_str().unwrap().to_owned();
        let far = Model::new(vec![Say::Text("Done.")]);
        let kinds = [
            json!({"name": "far", "kind": "openai_compat", "base_url": format!("{}/v1", far.url), "model": "m"}),
            json!({"name": "claude", "kind": "claude", "base_url": far.url, "model": "m", "api_key_env": "MADE_UP_KEY"}),
            json!({"name": "cli", "kind": "claude_cli", "cli_path": claude_cli(&dir)}),
        ];
        for tier in kinds {
            let kind = tier["kind"].as_str().unwrap().to_owned();
            assert_eq!(b.go_on(&saved, tier, &dir).as_deref(), Ok("Done."), "{}: {kind}", case.file);
            let sent = if kind == "claude_cli" {
                vec![std::fs::read_to_string(format!("{dir}/asked")).unwrap()]
            } else {
                std::mem::take(&mut *far.seen.lock().unwrap())
            };
            assert_eq!(sent.len(), 1, "{}: {kind}", case.file);
            assert_none(&keys, &format!("{}: what {kind} was sent", case.file), &sent[0]);
            // the CLI gets the first letters of each message only
            let begins = case.text.find(&case.keys[0].lines()[0]).unwrap();
            if kind != "claude_cli" || begins < 200 {
                assert!(sent[0].contains("[REDACTED:pem]"), "{}: {kind}: {}", case.file, sent[0]);
            }
        }
        // and a question to a remote member of the council, which passes the same guard
        let said: String = res.transcript.iter().filter(|m| m.role == "tool").map(|m| m.content.clone() + "\n").collect();
        assert_none(&keys, &format!("{}: what the council was asked", case.file), &council(&said));
    }
}

/// The body of the request a remote member of the council gets for `question`.
fn council(question: &str) -> String {
    let far = Model::new(vec![Say::Text("Done.")]);
    let doc = json!({"members": [{"name": "far", "base_url": far.url, "model": "m", "allow_data": ["no_secrets", "no_captures"]}]});
    let opt = sarina::council::Options { config: sarina::council::parse(doc.to_string().as_bytes()).unwrap(), ..Default::default() };
    let res = sarina::council::ask(&Ctx::background(), &opt, question);
    assert_eq!(res.answers[0].text, "Done.", "{:?}", res.answers);
    far.asked().pop().unwrap()
}

/// The second filter alone: a key the owner put in the conversation himself passed no tool.
#[test]
fn a_private_key_in_a_message_reaches_no_provider() {
    for case in cases() {
        let keys = Pieces::of(&case.keys.iter().collect::<Vec<_>>());
        let far = Model::new(vec![Say::Text("Done.")]);
        let r = router(json!({"name": "far", "base_url": format!("{}/v1", far.url), "model": "m"}), "");
        r.begin_turn("s", None);
        let req = Request {
            messages: vec![Message { role: "user".into(), content: case.text.clone(), ..Message::default() }],
            ..Request::default()
        };
        r.complete(&Ctx::background(), &req, None).unwrap();
        let body = far.asked().pop().unwrap();
        assert_none(&keys, case.file, &body);
        assert_none(&keys, case.file, &council(&case.text));
    }
}

// ---- the filter by itself ---------------------------------------------------------------------------------------------

/// How a file's lines come into a conversation: each line as it is written (with its number), and what stands between
/// two.
type Shape = (&'static str, fn(usize, &str) -> String, &'static str);

const SHAPES: &[Shape] = &[
    ("plain", |_, l| l.into(), "\n"),
    ("CRLF", |_, l| l.into(), "\r\n"),
    ("indented", |_, l| format!("    {l}"), "\n"),
    ("read_file's lines", |n, l| format!("{n}: {l}"), "\n"),
    ("cat -n", |n, l| format!("{n:>6}\t{l}"), "\n"),
    ("grep_search", |n, l| format!("conf/Office 2.ovpn:{n}: {l}"), "\n"),
    ("grep -C", |n, l| format!("office-2.ovpn-{n}-{l}"), "\n"),
    ("a JSON string", |_, l| l.into(), "\\n"),
    ("a JSON string, CRLF", |_, l| l.into(), "\\r\\n"),
    ("JSON in JSON", |_, l| l.into(), "\\\\n"),
    ("JSON that escapes more", |_, l| l.replace('/', "\\/").replace('=', ESCAPED_EQUALS).replace('+', ESCAPED_PLUS), "\\n"),
    ("a list of strings", |_, l| format!("\"{l}\","), "\n  "),
    ("source code", |_, l| format!("\"{l}\\n\""), "\n    "),
    ("quoted mail", |_, l| format!("> {l}"), "\n"),
    ("a diff", |_, l| format!("+{l}"), "\n"),
    ("commented out", |_, l| format!("// {l}"), "\n"),
    ("coloured", |_, l| format!("\x1b[38;5;231m{l}\x1b[0m"), "\n"),
    ("one line", |_, l| l.into(), " "),
    ("HTML", |_, l| format!("{l}<br>"), "\n"),
    ("a log", |n, l| format!("Dec 22 10:00:{:02} host app: {l}", n % 60), "\n"),
    ("a container's log", |n, l| format!("2026-12-22T10:00:{:02}.123456789Z {l}", n % 60), "\n"),
];

const ESCAPED_EQUALS: &str = concat!("\\", "u003d");
const ESCAPED_PLUS: &str = concat!("\\", "u002b");

/// Made-up keys in every shape a tool or a file gives them, whole and cut at random places: nothing of the key is left,
/// everything around it is, and the second filter has nothing to add. In the last four shapes, where no line's start
/// tells the rest of a cut line from a word, such a rest of less than 40 letters may stay; and lines that a tool joined are
/// the start of a text only (its previews).
#[test]
fn whatever_the_shape_and_the_cut_nothing_of_the_key_is_left() {
    let mut rng = Rng(0x5a41_5241_0252);
    let r = &mut rng;
    for (name, write, between) in SHAPES {
        for round in 0..24 {
            let mut key = match round % 6 {
                0 => Block::new(r, "PRIVATE KEY", "MIIEv", 1217, 64),
                1 => Block::new(r, "EC PRIVATE KEY", "MHcCAQEEI", 113, 64),
                2 => Block::new(r, "PRIVATE KEY", "MC4CAQAwBQYDK2VwBCIEI", 30, 64),
                3 => Block::new(r, "OPENSSH PRIVATE KEY", "b3BlbnNzaC1rZXktdjEAAAAABG5vbmU", 230, 70),
                4 => Block::new(r, "PGP PRIVATE KEY BLOCK", "lQOYBG", 700, 64),
                _ => Block::static_key(r),
            };
            if round % 6 == 4 {
                key.head = vec!["Version: made-up 1.0", ""];
                // GnuPG's check sum of the block
                key.body.push("=aB3d".into());
            }
            let before = ["client of the office", "remote vpn.example.invalid 1194", "<key>"];
            let after = ["</key>", "verb 3 and nothing else", "port 8443 for the web"];
            let mut lines: Vec<String> = before.iter().map(|l| l.to_string()).collect();
            lines.extend(key.lines());
            lines.extend(after.iter().map(|l| l.to_string()));
            let lines: Vec<String> = lines.iter().enumerate().map(|(i, l)| write(i + 1, l)).collect();
            let text = lines.join(between);
            // the body, from the first line's end to the last line's start
            let first = text.find("-----BEGIN ").unwrap();
            let from = first + text[first..].find(key.label).unwrap() + key.label.len() + 5;
            let to = text.find("-----END ").unwrap();
            let cut = |r: &mut Rng| (from + r.below(to - from + 1)..).find(|&i| text.is_char_boundary(i)).unwrap();
            let (a, b) = (cut(r), cut(r));
            let (a, b) = (a.min(b), a.max(b));
            let note = "\n[... 5000 characters omitted ...]\n";
            let line = before.len() + 1 + r.below(key.lines().len() - 1);
            for (how, part, begins, ends) in [
                ("whole", text.clone(), true, true),
                ("cut behind", text[..a].to_owned(), true, false),
                ("a preview", format!("{}...", &text[..a]), true, false),
                ("cut before", text[a..].to_owned(), false, true),
                ("the first lines", lines[..line].join(between), true, false),
                ("cut in the middle", format!("{}{note}{}", &text[..a], &text[b..]), true, true),
                ("the last lines", lines[line..].join(between), false, true),
            ] {
                if *name == "one line" && ends && !(begins && how == "whole") {
                    continue;
                }
                let what = format!("{name}, {how}, {}: {part:?}", key.label);
                let words = ["one line", "HTML", "a log", "a container's log"].contains(name);
                let whole = if key.label.starts_with("OpenVPN") { 32 } else { 40 };
                let pieces = Pieces::sized(&[&key], if words { whole..=whole } else { 8..=12 });
                let plain = |t: &str| t.replace("\\/", "/").replace(ESCAPED_EQUALS, "=").replace(ESCAPED_PLUS, "+");
                let out = redact(&part);
                assert_none(&pieces, &what, &plain(&out));
                for l in before.iter().filter(|_| begins).chain(after.iter().filter(|_| ends)) {
                    assert!(plain(&out).contains(l), "{what}: {l} is gone from {out:?}");
                }
                assert_eq!(out.contains(note), how == "cut in the middle", "{what}: {out:?}");
                assert_eq!(redact_secrets(&out, &[]), (out.clone(), 0), "{what}: the second filter after the first");
                assert_none(&pieces, &format!("the second filter alone, {what}"), &plain(&redact_secrets(&part, &[]).0));
            }
        }
    }
}

const FIRST: &str = "-----BEGIN PRIVATE KEY-----";
const MARK: &str = "[REDACTED:pem]";

/// Texts that name a key's first line, some the last one too, and hold no key: the mark takes the first line's place and
/// every other letter stays.
const MENTIONS: &[&str] = &[
    "The file starts with -----BEGIN PRIVATE KEY----- and its lines are 64 letters long.\n\nEverything else is a certificate.\n",
    "Strip the -----BEGIN PRIVATE KEY----- line",
    // a manual page
    "PRIVATE KEYS\n    An encrypted key looks like this:\n\n     -----BEGIN PRIVATE KEY-----\n     Proc-Type: 4,ENCRYPTED\n     DEK-Info: DES-EDE3-CBC,3F17F5316E2BAC89\n\n     ...base64 encoded data...\n     -----END PRIVATE KEY-----\n\n    The line beginning with Proc-Type contains the version.\n",
    "It looks for one of\n-----BEGIN PRIVATE KEY-----\nor\n-----BEGIN CERTIFICATE-----\nand stops there.\n",
    // source code
    "const RULES: &[(&str, &str)] = &[(\"-----BEGIN PRIVATE KEY-----\", \"pem\"), (\"ghp_\", \"github\")];\n\nfn kind(text: &str) -> &str {\n    RULES.iter().find(|r| text.contains(r.0)).map_or(\"none\", |r| r.1)\n}\n",
    "NAMES = [\n    \"-----BEGIN PRIVATE KEY-----\",\n    \"password\",\n    \"PrivateKeyInfo\",\n]\n",
    "if text.startswith(\"-----BEGIN PRIVATE KEY-----\") and text.rstrip().endswith(\"-----END PRIVATE KEY-----\"):\n    return True\n",
    "pub const FIRST: &str = \"-----BEGIN PRIVATE KEY-----\";\npub const LAST_LINE: &str = \"-----END PRIVATE KEY-----\";\n",
    "#define PEM_BEGIN \"-----BEGIN PRIVATE KEY-----\"\n#define PEM_STRING_X509 \"X509 CERTIFICATE\"\n#define PEM_END \"-----END PRIVATE KEY-----\"\n",
    "HEADER='-----BEGIN PRIVATE KEY-----'\nFOOTER='-----END PRIVATE KEY-----'\n",
    "LINES = [\"-----BEGIN PRIVATE KEY-----\", \"-----END PRIVATE KEY-----\"]\n",
    "one between -----BEGIN PRIVATE KEY----- and -----END PRIVATE KEY----- in the file\n",
    // words of another alphabet, a table of numbers
    "-----BEGIN PRIVATE KEY-----\nЭто только пример: ключ RSA, PEM, PKCS8, DER, AES256, ECDSA, X509, ASN1 здесь не показан.\n-----END PRIVATE KEY-----\n",
    "-----BEGIN PRIVATE KEY-----\n2026-12-22 10:31:22 10.0.0.1 443 1024 65537\n2026-12-22 10:31:23 10.0.0.2 443 1024 65537\n-----END PRIVATE KEY-----\n",
    // what a search prints
    "docs/a.md:3: -----BEGIN PRIVATE KEY-----\ndocs/Manual2/Keys-And-Certificates.md:12: its body is base64\n/home/made-up/Documents/Project2/Notes/File.txt:7: more\n",
    // the first line of each key in a folder, then the public keys, which are no secret
    "-----BEGIN PRIVATE KEY-----\nssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq1Zk0u8Y3vTn5rB2xWcQ7dLs9HfJpKe4aMtRgUoNyV me@made-up.example.invalid\n",
    // a checksum and a commit nearby
    "-----BEGIN PRIVATE KEY----- is what it looks for, since 0123456789abcdef0123456789abcdef01234567.\n",
];

#[test]
fn a_text_that_only_names_a_keys_lines_keeps_the_rest() {
    for text in MENTIONS {
        let out = redact(text);
        assert_eq!(out, text.replace(FIRST, MARK));
        assert_eq!(redact_secrets(&out, &[]), (out.clone(), 0), "the second filter after the first");
        // and in the middle of a longer text, which neither ends nor begins there
        let long = format!("One line before.\n{text}\n{}", "And many more lines behind it.\n".repeat(200));
        assert_eq!(redact(&long), long.replace(FIRST, MARK));
    }
    // both lines with nothing between them, a word on its own line or dots are an example of a key
    for body in ["", "\n", "\nabc\n", "\\nMIIB\\n", "\n  MIIB....\n  ", "\n...\n", "\nMIIB ....\n... hTQ==\n"] {
        assert_eq!(redact(&format!("a {FIRST}{body}-----END PRIVATE KEY----- b")), format!("a {MARK} b"), "{body:?}");
    }
}

/// Which blocks hold a private key, and which are no secret.
#[test]
fn only_private_keys_go() {
    let r = &mut Rng(0x5a41_5241_0253);
    for label in [
        "PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
        "RSA PRIVATE KEY",
        "EC PRIVATE KEY",
        "DSA PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
        "PGP PRIVATE KEY BLOCK",
        "NEBULA ED25519 PRIVATE KEY",
        "OpenVPN Static key V1",
        "OpenVPN tls-crypt-v2 client key",
    ] {
        let text = Block::new(r, label, "MII", 600, 64).text();
        assert_eq!(redact(&format!("before\n{text}after it all\n")), format!("before\n{MARK}\nafter it all\n"), "{label}");
    }
    for label in [
        "CERTIFICATE",
        "PUBLIC KEY",
        "RSA PUBLIC KEY",
        "CERTIFICATE REQUEST",
        "X509 CRL",
        "PGP PUBLIC KEY BLOCK",
        "SSH SIGNATURE",
        "PRIVATE KEY INFO",
    ] {
        let text = Block::new(r, label, "MII", 600, 64).text();
        assert_eq!(redact(&text), text, "{label}");
        // and beside a key: what follows the certificate goes, the certificate stays
        let key = Block::new(r, "PRIVATE KEY", "MII", 600, 64).text();
        assert_eq!(redact(&format!("{text}{key}{text}")), format!("{text}{MARK}\n{text}"), "{label}");
    }
}

/// A PEM file in base64 once more, as a kubeconfig holds a client's key: the certificate's stays.
#[test]
fn a_key_in_base64_once_more_goes() {
    let r = &mut Rng(0x5a41_5241_0254);
    let coded = |b: Block| sarina::trust::std_base64_encode(b.text().as_bytes());
    let (cert, key) = (coded(Block::new(r, "CERTIFICATE", "MII", 600, 64)), coded(Block::new(r, "EC PRIVATE KEY", "MHcCAQEEI", 113, 64)));
    let text = |key: &str| format!("  user:\n    client-certificate-data: {cert}\n    client-key-data: {key}\n    username: made-up\n");
    assert_eq!(redact(&text(&key)), text(MARK));
    // cut short, and wrapped by base64 itself
    assert_eq!(redact(&format!("tls.key: {}", &key[..150])), format!("tls.key: {MARK}"));
    assert_eq!(redact(&format!("{}\nThat is all of it.\n", lines(&key, 76).join("\n"))), format!("{MARK}\nThat is all of it.\n"));
}

/// A conversation saved before: the first filter had taken the first line only, and the second did not know the rest.
#[test]
fn a_conversation_saved_before_sends_no_key_either() {
    let allow = AllowData::of(&[CLASS_NO_SECRETS]);
    for case in cases() {
        let keys = Pieces::of(&case.keys.iter().collect::<Vec<_>>());
        let mut text = case.text.clone();
        for key in case.keys.iter().filter(|k| k.label.ends_with("PRIVATE KEY")) {
            text = text.replace(&key.lines()[0], MARK);
        }
        for text in [text.clone(), text[..text.rfind("-----END ").unwrap()].to_owned()] {
            let content = tool_result_body("read_file", true, &text, &BTreeMap::new());
            let m = Message { role: "tool".into(), content, ..Message::default() };
            let (out, _) = sanitize(&Request { messages: vec![m], ..Request::default() }, &allow, &[]).unwrap();
            let sent = &out.messages[0].content;
            assert_none(&keys, case.file, sent);
            assert_eq!(sent.matches(MARK).count(), case.keys.len(), "{}: {sent}", case.file);
        }
    }
}

// ---- the other rules --------------------------------------------------------------------------------------------------

/// What the first filter does not know, or knew only in part, is still a secret to the second: tokens at a line's start
/// (in the result's JSON they stand right behind the `n` of its line break), the secret beside an AWS key's id, a token's
/// or a password's rest, settings in JSON inside JSON. A setting takes no other setting and no code with it that follows on another line.
#[test]
fn no_filter_leaves_what_the_other_cannot_read() {
    let secret = "wJalrXUtnFEMIK7MDENGbPxRfiCYzEXAMPLEKEYs";
    assert_eq!(secret.len(), 40);
    let nested = |v: &Value| Value::String(v.to_string());
    let inner = json!({"client_secret": "made-up-client-secret-1"});
    // the text of the file, what may not leave, what stays
    let table: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            "the keys:\nghp_Ab3dEf6hIj9lMn2pQr5tUv8xYz1BcD4fGh7J\nglpat-Zx9wVu7tSr5qPo3nMl1k\nhf_QwErTyUiOpAsDfGhJkLzXcVbNm1234567890\n\
             AKIAZ7XN4M2QW8R6T3YP\nASIAZ7XN4M2QW8R6T3YB\nxoxb-123456789012-abcdefGHIJ\nsk-proj-aBcD1234eFgH5678\n\
             PAYMENTS\n\tgho_Zb3dEf6hIj9lMn2pQr5tUv8xYz1BcD4fGh7J\nBearer Mn8bVc6xZa4sDf2gHj0k\nport 8443 for the web\n"
                // (put together here: a scanner takes this kind for a real one)
                .replace("PAYMENTS", concat!("sk_", "live_Qw7rTy5uIo3pAs1dFg9hJk2l")),
            vec![
                "Ab3dEf6hIj9l",
                "Zx9wVu7tSr5q",
                "QwErTyUiOpAs",
                "Z7XN4M2QW8R6T3YP",
                "Z7XN4M2QW8R6T3YB",
                "123456789012",
                "aBcD1234eFgH",
                "Qw7rTy5uIo3p",
                "Zb3dEf6hIj9l",
                "Mn8bVc6xZa4s",
            ],
            vec!["the keys:", "port 8443 for the web"],
        ),
        (format!("Access key ID,Secret access key\nAKIAZ7XN4M2QW8R6T3YP,{secret}\nkeep it safe\n"), vec![secret], vec!["Secret access key", "keep it safe"]),
        (format!("AKIAZ7XN4M2QW8R6T3YP:{secret}\n"), vec![secret], vec![]),
        (format!("Key ID: ASIAZ7XN4M2QW8R6T3YP\nIts secret half: {secret}\n"), vec![secret], vec!["Its secret half"]),
        (
            "ghp_ppppppppppppppppppppppppppppppghp_QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ is two of them\n".into(),
            vec!["QQQQQQQQ"],
            vec!["is two of them"],
        ),
        (
            "[db]\npassword = \"sk-ant-abcdefgh!and-the-rest-of-it\"\nother_password = \"front-of-it/AKIAZ7XN4M2QW8R6T3YP\"\nport = 5432\n".into(),
            vec!["and-the-rest-of-it", "front-of-it"],
            vec!["port = 5432", "other_password"],
        ),
        (json!({"name": "made-up", "settings": nested(&inner)}).to_string(), vec!["made-up-client-secret-1"], vec!["settings"]),
        (json!({"name": "made-up", "log": nested(&json!({"body": nested(&inner)}))}).to_string(), vec!["made-up-client-secret-1"], vec!["body"]),
        (
            "MAX_TOKENS=4096\nDB_PASSWORD=hunter2hunter2\nPORT=8080\nPWD=/srv/made-up\nTOKENIZER=cl100k_base\n".into(),
            vec!["hunter2hunter2"],
            vec!["MAX_TOKENS=4096", "PORT=8080", "PWD=/srv/made-up", "TOKENIZER=cl100k_base"],
        ),
        // a name at a line's end: the next setting and code stay, a value that stands there alone goes
        (
            "secrets:\n  db_password:\n    external: true\ntoken:\n  required: true\nsecret:\n  volume: web-tls\nauth:\n  username: made-up\n\
             password:\n  from_vault:\n    path: office\n"
                .into(),
            vec![],
            vec!["external: true", "required: true", "volume: web-tls", "username: made-up", "from_vault:"],
        ),
        ("if password:\n    connection.send(user, password)\n".into(), vec![], vec!["connection.send(user, password)"]),
        (
            "password:\n    hunter2hunter2\ntoken:\n  \"hunter3hunter3\"  # of the office\nsecret:\nhunter4hunter4 it is\n".into(),
            vec!["hunter2hunter2", "hunter3hunter3", "hunter4hunter4"],
            vec!["password", "of the office"],
        ),
        // many ordinary names, and tokens that are out already, in one run before it
        (
            json!({"env": "AUTHOR=made-up\nTOKENIZER=cl100k_base\nA_TOKEN=ghp_Ab3dEf6hIj9lMn2pQr5tUv8xYz1B\nCOMPASS=north-by-west\n\
                B_TOKEN=ghp_Bb3dEf6hIj9lMn2pQr5tUv8xYz1B\nBYPASS=not-at-all\nC_TOKEN=ghp_Cb3dEf6hIj9lMn2pQr5tUv8xYz1B\nDB_PASSWORD=hunter2hunter2"})
            .to_string(),
            vec!["b3dEf6hIj9l", "hunter2hunter2"],
            vec!["TOKENIZER=cl100k_base", "BYPASS=not-at-all"],
        ),
    ];
    let b = Bench::new("others");
    for (text, gone, stays) in &table {
        let (_, sent) = b.read_then_go_on(text, Say::Call("read_file", json!({"path": FILE})));
        let [body] = &sent[..] else { panic!("{text}: sent {}", sent.len()) };
        for part in gone {
            assert!(text.contains(part) && !body.contains(part), "{part} of {text:?} was sent: {body}");
        }
        for part in stays {
            assert!(body.contains(part), "{part} is gone from {text:?}: {body}");
        }
    }
}

/// A capture dump a tool read refuses an online tier (`no_captures`), as one in a message does: in the result's JSON no
/// line of it begins behind a line break, and two tools write a number before each line.
#[test]
fn a_capture_a_tool_read_is_not_sent() {
    let b = Bench::new("captures");
    let text = "The gate at the made-up address\nFiletype: Flipper SubGhz RAW File\nVersion: 1\nRAW_Data: 361 -68 131 -66\n";
    for call in [
        Say::Call("read_file", json!({"path": FILE})),
        Say::Call("read_file", json!({"path": FILE, "start_line": 2, "end_line": 4})),
        Say::Call("grep_search", json!({"pattern": "a", "path": FILE})),
        Say::Call("bash", json!({"command": format!("cat -n {FILE}")})),
    ] {
        let (saved, sent) = b.read_then_go_on(text, call);
        assert!(saved.contains("361 -68 131 -66"), "{saved}");
        assert_eq!(sent, Vec::<String>::new());
    }
    // the words in the middle of a line are no capture
    let (_, sent) =
        b.read_then_go_on("The first line reads Filetype: Flipper SubGhz RAW File.\n", Say::Call("read_file", json!({"path": FILE})));
    assert_eq!(sent.len(), 1);
}

/// Text made to be slow is read in time that grows with its length: a pattern that looks through the rest again at each
/// repetition took some minutes here.
#[test]
fn hostile_text_is_read_in_bounded_time() {
    let started = std::time::Instant::now();
    let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj\n";
    for unit in [
        FIRST,
        MARK,
        "-----END PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----\n-----END PRIVATE KEY-----\n",
        body,
        body.trim(),
        "abc\n",
        "abc ",
        "a.b:1: ",
        "\\\\\\\\n",
        " \t",
        "Version: a ",
        "LS0tLS1CRUdJTi",
        "[REDACTED:aws] ",
        "wJalrXUtnFEMIK7MDENGbPxRfiCYzEXAMPLEKEYs ",
        "ghp_Ab3dEf6hIj9lMn2pQr5tUv8xYz1BcD4fGh7J",
        "PASSWORD=[REDACTED:aws]:",
        "Filetype: 1:",
    ] {
        let text = format!("{FIRST}{}", unit.repeat((1 << 17) / unit.len()));
        let (out, _) = redact_secrets(&redact(&text), &[]);
        assert!(out.len() <= text.len(), "{unit}");
    }
    assert!(started.elapsed() < Duration::from_secs(60), "took {:?}", started.elapsed());
}
