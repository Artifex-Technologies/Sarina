//! labyrinth-ask-sarina with the real core behind it: asked aloud for a list, the model saves it with `vault_write` and
//! answers without it. What is spoken must still hold the list (short) and where it was saved, or that saving failed
//! (the core's side, and why, is rust/sarina/tests/spoken_note.rs). The write fails as it did in the timed voice run: the
//! core's test guard (`SARINA_TEST=1`) refuses a vault outside the test's own folders.
//!
//! The core is `sarina-rs` built with its `testhook` feature, named by SARINA_VOICE_TEST_CORE (tests/real_core.rs says
//! how it is checked; without it the test does nothing and says so, and with SARINA_VOICE_NO_SKIPS=1 that is a failure).
//! The model is a loopback stand-in on a free port; home, run folder, sessions, vault and PATH are made up.

mod support;

use std::io::{BufRead, BufReader, Read, Write};

use support::{core, World};

const LIST: &str = "# Shopping List\n\n- eggs\n- milk\n- flour\n- butter\n- lettuce\n- tomatoes\n- olive oil\n";

/// `text` as a JSON string.
fn js(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A stand-in model: a request that offers `vault_write` and has no tool result yet gets a `vault_write` call with the
/// list; any other request `last`. Streamed when the request asks for it.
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
            let mut body = vec![0u8; n.min(8 << 20)];
            let _ = r.read_exact(&mut body);
            if !first.starts_with("POST ") || !first.contains("/chat/completions") {
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let body = String::from_utf8_lossy(&body).replace(": ", ":");
            let call = body.contains("\"name\":\"vault_write\"") && !body.contains("\"role\":\"tool\"");
            let args = js(&format!("{{\"path\":\"Inbox/Shopping List\",\"content\":{}}}", js(LIST)));
            let call_json =
                format!(r#"{{"index":0,"id":"call_1","type":"function","function":{{"name":"vault_write","arguments":{args}}}}}"#);
            let usage = r#"{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}"#;
            let finish = if call { "tool_calls" } else { "stop" };
            let out = if body.contains("\"stream\":true") {
                let delta = if call {
                    format!(r#"{{"role":"assistant","tool_calls":[{call_json}]}}"#)
                } else {
                    format!(r#"{{"role":"assistant","content":{}}}"#, js(last))
                };
                let chunk = |delta: &str, finish: &str| {
                    format!(
                        "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"made-up-model\",\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}],\"usage\":{usage}}}\n\n"
                    )
                };
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}{}data: [DONE]\n\n",
                    chunk(&delta, "null"),
                    chunk("{}", &js(finish))
                )
            } else {
                let message = if call {
                    format!(r#"{{"role":"assistant","content":null,"tool_calls":[{call_json}]}}"#)
                } else {
                    format!(r#"{{"role":"assistant","content":{}}}"#, js(last))
                };
                let b = format!(
                    r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{message},"finish_reason":{}}}],"usage":{usage}}}"#,
                    js(finish)
                );
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len())
            };
            let _ = c.write_all(out.as_bytes());
        }
    });
    url
}

/// A spoken question to the real core whose model saves the list and answers `last`; `saving`: whether the core's test
/// guard lets the write into the made-up vault. What was spoken.
fn spoken(w: &World, last: &'static str, saving: bool) -> String {
    for d in ["vault/Inbox", "allowed", "tmp"] {
        std::fs::create_dir_all(w.root.join(d)).unwrap();
    }
    let _ = std::fs::remove_file(w.root.join("vault/Inbox/Shopping List.md"));
    w.write(
        "home/.config/labyrinth/sarina.env",
        &format!("OPENAI_BASE_URL={}\nOPENAI_MODEL=made-up-model\nOPENAI_API_KEY=sk-made-up\n", model(last)),
    );
    let env = [
        ("SARINA_CONTAINED_PATH", "<D>/no-lock"),
        ("SARINA_HELPERS_BIN", "<D>/bin/sarina-helpers"),
        ("SARINA_ACCESS_TIER", "0"),
        ("SARINA_SESSION_NOTES", "0"),
        ("SARINA_CONTEXT_DISCOVERY", "0"),
        ("LABYRINTH_TONE", "0"),
        ("SARINA_VAULT", "<D>/vault"),
        ("SARINA_TEST", "1"),
        ("SARINA_TEST_ROOT", if saving { "<D>" } else { "<D>/allowed" }),
        ("TMPDIR", "<D>/tmp"),
    ];
    let (code, out) = w.ask(&["--voice", "make me a shopping list for pancakes and a salad"], &env);
    assert_eq!(code, 0, "{out}");
    assert_eq!(w.root.join("vault/Inbox/Shopping List.md").exists(), saving, "{out}");
    out
}

#[test]
fn a_spoken_list_whose_saving_failed_is_still_said_with_the_failure() {
    let Some(core) = core() else { return };
    let w = World::new("spoken-note-fails");
    std::os::unix::fs::symlink(&core, w.root.join("bin/sarina")).unwrap();
    let out = spoken(&w, "I can't write to that file right now.", false);
    assert_eq!(
        out,
        "I can't write to that file right now.\nWhat I meant to save to Shopping List: eggs, milk, flour, butter, lettuce and 2 more.\nSaving failed.\n"
    );
}

#[test]
fn a_spoken_list_that_was_saved_is_said_with_where() {
    let Some(core) = core() else { return };
    let w = World::new("spoken-note-saved");
    std::os::unix::fs::symlink(&core, w.root.join("bin/sarina")).unwrap();
    let out = spoken(&w, "I saved it to your Shopping List.", true);
    assert_eq!(out, "I saved it to your Shopping List.\nWhat I saved: eggs, milk, flour, butter, lettuce and 2 more.\n");
}
