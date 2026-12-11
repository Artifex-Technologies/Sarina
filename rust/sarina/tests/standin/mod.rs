//! A stand-in OpenAI-compatible model for the tests that run the binary: a loopback server on a free port that answers
//! each chat request by a script, streamed when the request asks for it.
#![allow(dead_code)] // each test file uses part of this

use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What the stand-in model answers: a text, or one call of a tool with its JSON arguments.
pub enum Say {
    Text(&'static str),
    Call(&'static str, String),
}

/// A stand-in model on a free loopback port that answers each chat request by `script` (given the request's body),
/// streamed when the request asks for it; the count of the chat requests it got.
pub fn stand_in(script: impl Fn(&str) -> Say + Send + Sync + 'static) -> (String, Arc<AtomicUsize>) {
    use std::io::Read;
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", ln.local_addr().unwrap());
    let script = Arc::new(script);
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    std::thread::spawn(move || {
        for mut c in ln.incoming().flatten() {
            let (script, counted) = (script.clone(), counted.clone());
            std::thread::spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(10)));
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut head, mut len) = (String::new(), 0usize);
                let _ = r.read_line(&mut head);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; len.min(8 << 20)];
                let _ = r.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body);
                if !head.contains("/chat/completions") {
                    let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                    return;
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let usage = r#""usage":{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}"#;
                let (message, finish) = match script(&body) {
                    Say::Text(t) => (format!(r#"{{"role":"assistant","content":{}}}"#, json(t)), "stop"),
                    Say::Call(name, args) => (
                        format!(
                            r#"{{"role":"assistant","content":"","tool_calls":[{{"index":0,"id":"call_{name}","type":"function","function":{{"name":"{name}","arguments":{}}}}}]}}"#,
                            json(&args)
                        ),
                        "tool_calls",
                    ),
                };
                let (kind, b) = if body.contains(r#""stream":true"#) {
                    let chunk = |delta: &str, finish: &str| {
                        format!(
                            "data: {{\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}]}}\n\n"
                        )
                    };
                    let b = chunk(&message, "null")
                        + &chunk("{}", &json(finish))
                        + &format!(
                            "data: {{\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[],{usage}}}\n\ndata: [DONE]\n\n"
                        );
                    ("text/event-stream", b)
                } else {
                    let b = format!(
                        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{message},"finish_reason":"{finish}"}}],{usage}}}"#
                    );
                    ("application/json", b)
                };
                let reply =
                    format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len());
                let _ = c.write_all(reply.as_bytes());
            });
        }
    });
    (url, asked)
}

/// The tool results in a request's body.
pub fn results(body: &str) -> usize {
    body.matches(r#""role":"tool""#).count()
}

/// A JSON string.
pub fn json(s: &str) -> String {
    let mut o = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
