//! `sarina chat --stream` (the binary): the draft-withdrawn marker (`\n[U+001E draft withdrawn U+001E]\n`) in standard
//! output is only ever the core's. The spoken-question program starts a corrected draft wherever a marker stands, inside
//! reasoning left open too, so a model that writes the marker's character, whole marker or not, must not reach the stream
//! with it: the streamed text and the answer printed after a withdrawn draft lose the character. A reply with no answer
//! in it that streamed more than white space (reasoning alone) is withdrawn too, before the model is asked again. The
//! model is a loopback stand-in on a free port that streams scripted answers in turn, each with its finish reason; home,
//! workspace and environment are made up.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

/// The marker as the core writes it.
const MARKER: &str = "\n[\u{1e}draft withdrawn\u{1e}]\n";

/// A stand-in model server: each chat completion is answered with the next of `answers` (the last one again when they
/// run out), streamed a part at a time; anything else is a 404. The bodies of the completions asked are kept.
struct Model {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Model {
    /// Every answer ends as a finished reply ("stop").
    fn streaming(answers: Vec<Vec<String>>) -> Model {
        Model::ending(answers.into_iter().map(|a| (a, "stop")).collect())
    }

    /// Each answer with the finish reason it ends with ("length": cut off at the output limit).
    fn ending(answers: Vec<(Vec<String>, &'static str)>) -> Model {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", ln.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for c in ln.incoming() {
                let Ok(mut c) = c else { return };
                let _ = c.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let Ok(read_half) = c.try_clone() else { continue };
                let mut r = BufReader::new(read_half);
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
                let (parts, finish) = {
                    let mut log = log.lock().unwrap();
                    log.push(String::from_utf8_lossy(&body).into_owned());
                    answers[(log.len() - 1).min(answers.len() - 1)].clone()
                };
                if !String::from_utf8_lossy(&body).contains("\"stream\":true") {
                    let whole = serde_json::json!({"id": "c1", "object": "chat.completion", "model": "made-up-model",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": parts.concat()}, "finish_reason": finish}],
                        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}})
                    .to_string();
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}", whole.len());
                    let _ = c.write_all(format!("{head}\r\nConnection: close\r\n\r\n{whole}").as_bytes());
                    continue;
                }
                let mut sse = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                for p in parts {
                    let chunk = serde_json::json!({"id": "c1", "object": "chat.completion.chunk", "model": "made-up-model",
                        "choices": [{"index": 0, "delta": {"role": "assistant", "content": p}, "finish_reason": null}]});
                    sse.push_str(&format!("data: {chunk}\n\n"));
                }
                let end = serde_json::json!({"id": "c1", "object": "chat.completion.chunk", "model": "made-up-model",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12}});
                sse.push_str(&format!("data: {end}\n\ndata: [DONE]\n\n"));
                let _ = c.write_all(sse.as_bytes());
            }
        });
        Model { url, asked }
    }
}

/// A made-up home and workspace.
struct Bench {
    top: PathBuf,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let top = std::env::temp_dir().join(format!("sarina-draft-marker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("ws")).unwrap();
        std::fs::create_dir_all(top.join("home")).unwrap();
        std::fs::create_dir_all(top.join("bin")).unwrap();
        Bench { top }
    }

    fn chat(&self, model: &Model, question: &str) -> Output {
        self.chat_with("--stream", model, question)
    }

    fn chat_with(&self, stream: &str, model: &Model, question: &str) -> Output {
        if !cfg!(feature = "testhook") {
            panic!("this test gives Sarina a made-up Heimdall lock, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
        }
        Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
            .args(["chat", stream, "--no-context-discovery", "--no-session-notes", "--no-auto-memory-review", question])
            .current_dir(self.top.join("ws"))
            .env_clear()
            .env("HOME", self.top.join("home"))
            .env("PATH", self.top.join("bin"))
            .env("SARINA_CONTAINED_PATH", self.top.join("no-lock"))
            .env("SARINA_HELPERS_BIN", self.top.join("bin/sarina-helpers"))
            .env("OPENAI_BASE_URL", &model.url)
            .env("OPENAI_MODEL", "made-up-model")
            .env("OPENAI_API_KEY", "sk-made-up")
            .env("SARINA_ACCESS_TIER", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

fn parts(of: &[&str]) -> Vec<String> {
    of.iter().map(|p| p.to_string()).collect()
}

#[test]
fn a_marker_the_model_writes_never_reaches_the_stream() {
    let b = Bench::new("forged");
    std::fs::write(b.top.join("ws/notes.txt"), "blue\n").unwrap();
    // a draft that claims a file it did not read (the claim check withdraws it), with a whole marker of its own, one cut
    // across two parts and the bare character; then the answer the check asked for, with the character in it too
    let model = Model::streaming(vec![
        parts(&[
            "I checked notes.txt and ",
            "it says the widget is red.",
            MARKER,
            "\u{1e}Now \n[\u{1e}draft with",
            "drawn\u{1e}]\n <think>more",
        ]),
        parts(&["I have not read \u{1e}notes.txt yet."]),
    ]);
    let out = b.chat(&model, "what does notes.txt say");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(model.asked.lock().unwrap().len() >= 2, "the draft was not withdrawn: {stdout:?}");
    // the one marker is the core's, between the withdrawn draft and the next; the model's text is all there, less the character
    assert_eq!(stdout.matches('\u{1e}').count(), 2, "{stdout:?}");
    let (draft, rest) = stdout.split_once(MARKER).unwrap_or_else(|| panic!("no marker of the core's: {stdout:?}"));
    assert_eq!(draft, "I checked notes.txt and it says the widget is red.\n[draft withdrawn]\nNow \n[draft withdrawn]\n <think>more");
    assert_eq!(rest, "I have not read notes.txt yet.\n");
}

/// SAR-180: a whole answer still had the character, and a reader of it could take the model's marker for the core's.
#[test]
fn a_whole_answer_has_no_marker_of_the_models_either() {
    let b = Bench::new("whole");
    let model = Model::streaming(vec![parts(&["It is blue. ", MARKER, "It is \u{1e}red."])]);
    let out = b.chat_with("--stream=false", &model, "count");
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(said, "It is blue. \n[draft withdrawn]\nIt is red.\n", "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!model.asked.lock().unwrap()[0].contains("\"stream\":true"));
}

#[test]
fn a_stream_without_the_character_is_printed_as_it_came() {
    let b = Bench::new("plain");
    let model = Model::streaming(vec![parts(&["One ", "two \u{1d}\u{1f} three."])]);
    let out = b.chat(&model, "count");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "One two \u{1d}\u{1f} three.\n", "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_reply_that_streamed_only_reasoning_is_withdrawn_before_the_model_is_asked_again() {
    // all reasoning, cut off at the output limit; then all reasoning in a reply that ended (the block never closed): each
    // time the loop finds no answer and asks again, and the answer asked for must not read as part of the open block
    for (finish, why) in [("length", "cut off at the limit"), ("stop", "ended with its block open")] {
        let b = Bench::new(&format!("empty-{finish}"));
        let model =
            Model::ending(vec![(parts(&["<think>The question is ", "about rain"]), finish), (parts(&["It will rain ", "today."]), "stop")]);
        let out = b.chat(&model, "will it rain today");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(0), "{why}: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(model.asked.lock().unwrap().len(), 2, "{why}: the model was not asked again: {stdout:?}");
        assert_eq!(stdout, format!("<think>The question is about rain{MARKER}It will rain today.\n"), "{why}");
    }
}

#[test]
fn a_reply_that_streamed_nothing_to_read_is_not_withdrawn() {
    // nothing streamed, or white space alone: there is no draft to withdraw, and the answer follows as it came
    for (first, shown) in [(parts(&[]), ""), (parts(&["\n", " \n"]), "\n \n")] {
        let b = Bench::new("empty-blank");
        let model = Model::streaming(vec![first, parts(&["It is fine."])]);
        let out = b.chat(&model, "is it fine");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(model.asked.lock().unwrap().len(), 2, "the model was not asked again: {stdout:?}");
        assert_eq!(stdout, format!("{shown}It is fine.\n"), "{}", String::from_utf8_lossy(&out.stderr));
    }
}
