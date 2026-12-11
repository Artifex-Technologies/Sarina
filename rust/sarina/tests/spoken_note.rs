//! A spoken message that saves a note (`crate::spoken::note_addition`; not Go's) through the `sarina-rs` binary: asked
//! aloud for a list, the model calls `vault_write` with the list and then answers without it. The answer that leaves the
//! core, streamed (`--stream`, as the voice program reads it) or whole, must still say what was meant: when the write
//! failed, a short form of it and that saving failed; when it was saved, a short form and where. An answer that already
//! says it gets nothing added, and a typed message's answer is today's byte for byte.
//!
//! The binary runs in a made-up home, workspace and vault, against a loopback stand-in for the model that streams or
//! answers whole as asked; its environment is made from nothing. The write fails as it did in the timed voice run: the
//! test guard (`SARINA_TEST=1`) refuses a vault outside the test's own folders.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Command;

use serde_json::{json, Value};

/// What was said, and the list the model means to save.
const SAID: &str = "make me a shopping list for pancakes and a salad";
const LIST: &str = "# Shopping List\n\n- eggs\n- milk\n- flour\n- butter\n- lettuce\n- tomatoes\n- olive oil\n";
/// The answer of the failing run, word for word.
const CANT: &str = "I can't write to that file right now.";
/// What is said after it.
const FAILED: &str = "What I meant to save to Shopping List: eggs, milk, flour, butter, lettuce and 2 more. Saving failed.";
const SAVED: &str = "Saved to Shopping List: eggs, milk, flour, butter, lettuce and 2 more.";
/// A saved note's answer that names it (an answer that does not is sent back once by the check for a change it does not
/// report) but does not say the list, and what is said after it.
const NAMED: &str = "I saved it to your Shopping List.";
const WHAT_SAVED: &str = "What I saved: eggs, milk, flour, butter, lettuce and 2 more.";

/// The model's side of the conversation: after a tool result, `last` (in a few pieces when streamed); before one, a
/// `vault_write` call with the list.
fn reply(body: &Value, last: &str) -> (Option<String>, Option<Value>) {
    let after_tool = body["messages"].as_array().and_then(|m| m.last()).is_some_and(|m| m["role"] == "tool");
    if after_tool {
        return (Some(last.to_owned()), None);
    }
    let args = json!({"path": "Inbox/Shopping List", "content": LIST}).to_string();
    (None, Some(json!({"index": 0, "id": "call_1", "type": "function", "function": {"name": "vault_write", "arguments": args}})))
}

/// A loopback stand-in for the model that answers as [`reply`] says, streamed when the request asks for it.
fn model(last: &'static str) -> String {
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", ln.local_addr().unwrap());
    std::thread::spawn(move || {
        for c in ln.incoming() {
            let Ok(mut c) = c else { return };
            let _ = c.set_read_timeout(Some(std::time::Duration::from_secs(10)));
            let mut r = BufReader::new(c.try_clone().unwrap());
            let (mut first, mut n, mut line) = (String::new(), 0usize, String::new());
            while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                if first.is_empty() {
                    first = line.clone();
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        n = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; n.min(4 << 20)];
            let _ = r.read_exact(&mut body);
            if !first.starts_with("POST /v1/chat/completions ") {
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let (text, call) = reply(&body, last);
            let usage = json!({"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12});
            let finish = if call.is_some() { "tool_calls" } else { "stop" };
            let out = if body["stream"] == true {
                let mut sse = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                let mut chunk = |delta: Value, finish: Value| {
                    let c = json!({"id": "c1", "object": "chat.completion.chunk", "model": "made-up-model",
                        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}], "usage": usage});
                    sse.push_str(&format!("data: {c}\n\n"));
                };
                if let Some(t) = &text {
                    // in pieces, as a model streams
                    let (a, b) = t.split_at(t.len() / 2);
                    for p in [a, b] {
                        chunk(json!({"role": "assistant", "content": p}), Value::Null);
                    }
                }
                if let Some(call) = &call {
                    chunk(json!({"role": "assistant", "tool_calls": [call]}), Value::Null);
                }
                chunk(json!({}), json!(finish));
                sse.push_str("data: [DONE]\n\n");
                sse
            } else {
                let mut message = json!({"role": "assistant", "content": text});
                if let Some(call) = call {
                    message["tool_calls"] = json!([call]);
                }
                let b = json!({"id": "c", "object": "chat.completion",
                    "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage})
                .to_string();
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len())
            };
            let _ = c.write_all(out.as_bytes());
        }
    });
    url
}

/// A made-up computer: home, workspace, a vault with an Inbox, and the test's own folders.
struct World {
    top: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let top = std::env::temp_dir().join(format!("sarina-spoken-note-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for d in ["home", "ws", "run", "vault/Inbox", "allowed/sessions", "tmp"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        World { top: top.canonicalize().unwrap() }
    }

    fn path(&self, rel: &str) -> String {
        self.top.join(rel).to_str().unwrap().to_owned()
    }

    /// A question as the voice program asks it (its write permission, `--stream` when `stream`), against a model whose
    /// answer after the tool is `last`; `saving`: whether the vault takes the write. Standard output, and the session's
    /// last assistant message.
    fn ask(&self, last: &'static str, stream: bool, saving: bool, env: &[(&str, &str)]) -> (String, String) {
        common::needs_test_hooks();
        let sessions = self.path("allowed/sessions");
        for e in std::fs::read_dir(&sessions).unwrap() {
            let _ = std::fs::remove_file(e.unwrap().path());
        }
        let _ = std::fs::remove_file(self.top.join("vault/Inbox/Shopping List.md"));
        let mut args = vec!["chat", "--session-dir", &sessions, "--tools", "vault_write,vault_read", "--allow-write"];
        if stream {
            args.push("--stream");
        }
        args.extend(["--", SAID]);
        // the test guard refuses a vault outside its roots: the test's own folder for a write that is saved, another one
        // (and a temporary folder of its own) for one that fails
        let root = if saving { self.path("") } else { self.path("allowed") };
        let out = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
            .args(&args)
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.top.join("home"))
            .env("TMPDIR", self.top.join("tmp"))
            .env("XDG_RUNTIME_DIR", self.top.join("run"))
            .env("OPENAI_BASE_URL", model(last))
            .env("OPENAI_MODEL", "made-up-model")
            .env("SARINA_CONTEXT_DISCOVERY", "0")
            .env("SARINA_SESSION_NOTES", "0")
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_TRUST_DIR", self.top.join("no-trust"))
            .env("SARINA_LESSONS_FILE", self.top.join("no-lessons"))
            .env("SARINA_TEST", "1")
            .env("SARINA_TEST_ROOT", root)
            .env("SARINA_VAULT", self.top.join("vault"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(0), "{env:?}: {stdout} {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            self.top.join("vault/Inbox/Shopping List.md").exists(),
            saving,
            "{env:?} saving={saving}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let file = std::fs::read_dir(&sessions).unwrap().next().expect("the session").unwrap().path();
        let s: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let msgs = s["messages"].as_array().cloned().unwrap_or_default();
        let last = msgs.iter().rev().find(|m| m["role"] == "assistant").map(|m| m["content"].as_str().unwrap_or("").to_owned());
        // the tool was called, and its result is what the guard or the vault said
        let tool = msgs.iter().find(|m| m["role"] == "tool").map(|m| m["content"].to_string()).unwrap_or_default();
        assert!(tool.contains(if saving { "Saved Inbox/Shopping List.md" } else { "SARINA_TEST" }), "{tool}");
        (stdout, last.unwrap_or_default())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

const SPOKEN_CHAT: [(&str, &str); 2] = [("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "chat")];
const SPOKEN_COMPUTER: [(&str, &str); 2] = [("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "computer")];

/// The failing run's shape: the write refused, the answer only the refusal. What is said (and kept in the session) is
/// the refusal, then the list short and that saving failed; streamed or whole, on either route.
#[test]
fn a_spoken_note_write_that_fails_still_says_the_list_and_that_saving_failed() {
    let w = World::new("fails");
    let want = format!("{CANT}\n\n{FAILED}");
    for env in [SPOKEN_CHAT, SPOKEN_COMPUTER] {
        for stream in [true, false] {
            let (out, kept) = w.ask(CANT, stream, false, &env);
            assert_eq!(out, format!("{want}\n"), "{env:?} stream={stream}");
            assert_eq!(kept, want, "{env:?} stream={stream}");
            assert!(!out.contains(&w.path("")) && !out.contains("Inbox/"), "a path was said: {out}");
        }
    }
}

/// The write saved, the answer without the list: the list short, and where it was saved when the answer does not say.
#[test]
fn a_spoken_note_write_that_is_saved_says_the_list_and_where() {
    let w = World::new("saved");
    for stream in [true, false] {
        let (out, kept) = w.ask(NAMED, stream, true, &SPOKEN_CHAT);
        assert_eq!(out, format!("{NAMED}\n\n{WHAT_SAVED}\n"), "stream={stream}");
        assert_eq!(kept, format!("{NAMED}\n\n{WHAT_SAVED}"));
        // an answer that names neither: sent back once (the draft withdrawn when streamed), then the list and where
        let (out, kept) = w.ask("Done.", stream, true, &SPOKEN_CHAT);
        assert!(out.ends_with(&format!("Done.\n\n{SAVED}\n")), "stream={stream}: {out:?}");
        assert_eq!(out.matches(SAVED).count(), 1, "{out:?}");
        assert_eq!(kept, format!("Done.\n\n{SAVED}"));
    }
}

/// The answer already says the list (and the note, or the failure): nothing is added, nothing said twice.
#[test]
fn a_spoken_answer_that_already_says_the_list_gets_nothing_added() {
    let w = World::new("carried");
    const SAID_SAVED: &str = "Eggs, milk, flour, butter, lettuce, tomatoes and olive oil; it is in your Shopping List.";
    const SAID_FAILED: &str = "Eggs, milk, flour, butter, lettuce, tomatoes and olive oil. I couldn't save it, though.";
    for stream in [true, false] {
        assert_eq!(w.ask(SAID_SAVED, stream, true, &SPOKEN_CHAT), (format!("{SAID_SAVED}\n"), SAID_SAVED.to_owned()));
        assert_eq!(w.ask(SAID_FAILED, stream, false, &SPOKEN_CHAT), (format!("{SAID_FAILED}\n"), SAID_FAILED.to_owned()));
    }
}

/// A typed message (no route, or a route without what was said, or a value that is neither) with the same model:
/// today's answer byte for byte, saved or not.
#[test]
fn a_typed_note_write_answers_as_today() {
    let w = World::new("typed");
    let typed: [&[(&str, &str)]; 4] = [
        &[],
        &[("SARINA_SPOKEN_ROUTE", "chat")],
        &[("SARINA_SAID", ""), ("SARINA_SPOKEN_ROUTE", "computer")],
        &[("SARINA_SAID", SAID), ("SARINA_SPOKEN_ROUTE", "nonsense")],
    ];
    for env in typed {
        for stream in [true, false] {
            assert_eq!(w.ask(CANT, stream, false, env), (format!("{CANT}\n"), CANT.to_owned()), "{env:?} stream={stream}");
            assert_eq!(w.ask(NAMED, stream, true, env), (format!("{NAMED}\n"), NAMED.to_owned()), "{env:?} stream={stream}");
        }
    }
}
