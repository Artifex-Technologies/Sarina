//! The Messages API's stream read from made-up bytes, no server: the same answer streamed and not streamed makes the same
//! turn however the bytes arrive (cut at every place, one at a time, with CRLF, comments, `data:` without its space, no
//! empty line at the end), the bounds hold at exactly their size and refuse one byte more, and a stream that is cut,
//! reports an error or is made to mislead ends as an error or an honest turn, never a panic.

mod common;

use sarina::config::ModelConfig;
use sarina::goctx::Ctx;
use sarina::llm::anthropic::AnthropicClient;
use sarina::llm::anthropic::{parse_anthropic, read_message_stream};
use sarina::llm::openai::{read_stream, Request, StreamEvent, MAX_STREAM_PARTS};
use sarina::llm::types::{Message, Turn};
use std::io::Read;

/// The answer as the API sends it when it is not streamed.
const WHOLE: &str = r#"{"id":"msg_1","type":"message","role":"assistant","model":"made-up","content":[{"type":"thinking","thinking":"let me think"},{"type":"text","text":"héllo ☃ wörld, \"quoted\"\nsecond line"},{"type":"tool_use","id":"toolu_1","name":"read_file","input":{"path":"a b.txt","n":[1,2.5,{"k":null}],"deep":{"x":true}}},{"type":"tool_use","id":"toolu_2","name":"list_dir","input":{}}],"stop_reason":"tool_use","stop_sequence":null,"usage":{"input_tokens":7,"output_tokens":30,"cache_read_input_tokens":3}}"#;

/// The same answer as the events of a stream: (event name, data).
fn events() -> Vec<(&'static str, String)> {
    let delta = |index: usize, kind: &str, key: &str, text: &str| {
        let text = serde_json::to_string(text).unwrap();
        ("content_block_delta", format!(r#"{{"type":"content_block_delta","index":{index},"delta":{{"type":"{kind}","{key}":{text}}}}}"#))
    };
    let stop = |index: usize| ("content_block_stop", format!(r#"{{"type":"content_block_stop","index":{index}}}"#));
    vec![
        (
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"made-up","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":7,"output_tokens":1,"cache_read_input_tokens":3}}}"#.into(),
        ),
        ("content_block_start", r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#.into()),
        delta(0, "thinking_delta", "thinking", "let me "),
        delta(0, "thinking_delta", "thinking", "think"),
        delta(0, "signature_delta", "signature", "made-up-signature"),
        stop(0),
        ("ping", r#"{"type":"ping"}"#.into()),
        ("content_block_start", r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#.into()),
        delta(1, "text_delta", "text", "héllo ☃ wö"),
        delta(1, "text_delta", "text", "rld, \"quoted\"\nsecond line"),
        stop(1),
        (
            "content_block_start",
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_file","input":{}}}"#.into(),
        ),
        delta(2, "input_json_delta", "partial_json", ""),
        delta(2, "input_json_delta", "partial_json", r#"{"path": "a b.t"#),
        delta(2, "input_json_delta", "partial_json", r#"xt", "n": [1, 2.5, {"k": nu"#),
        delta(2, "input_json_delta", "partial_json", r#"ll}], "deep": {"x": true}}"#),
        stop(2),
        (
            "content_block_start",
            r#"{"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_2","name":"list_dir","input":{}}}"#.into(),
        ),
        stop(3),
        (
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":30}}"#.into(),
        ),
        ("message_stop", r#"{"type":"message_stop"}"#.into()),
    ]
}

/// The events as the bytes of a stream, in one of the ways a server may write them.
fn wire(events: &[(&str, String)], style: usize) -> Vec<u8> {
    let mut out = String::new();
    for (name, data) in events {
        match style {
            // as the API writes them
            0 => out += &format!("event: {name}\ndata: {data}\n\n"),
            // CRLF line ends
            1 => out += &format!("event: {name}\r\ndata: {data}\r\n\r\n"),
            // no space after the colon, a comment and a field this reader does not know between the events
            2 => out += &format!(": keep-alive\nid: 7\nevent:{name}\ndata:{data}\n\n"),
            // no event line at all, and more empty lines than needed
            _ => out += &format!("data: {data}\n\n\n"),
        }
    }
    out.into_bytes()
}

/// A reader that hands out `data` in pieces of the given sizes, then in pieces of the last size.
struct Pieces<'a> {
    data: &'a [u8],
    sizes: Vec<usize>,
    n: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let size = self.sizes[self.n.min(self.sizes.len() - 1)];
        self.n += 1;
        let n = size.min(self.data.len()).min(buf.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

fn read(data: &[u8], sizes: Vec<usize>, max_response: usize, max_line: usize) -> (Result<Turn, String>, Vec<StreamEvent>) {
    let mut seen = Vec::new();
    let r = read_message_stream(Pieces { data, sizes, n: 0 }, max_response, max_line, &mut || {}, &mut |e| seen.push(e));
    (r.map_err(|e| e.message().to_string()), seen)
}

fn whole(data: &[u8]) -> Result<Turn, String> {
    read(data, vec![usize::MAX], 1 << 20, 1 << 20).0
}

/// What a caller reads of a turn (everything but the message kept beside it and the arguments' text as it was sent).
fn told(t: &Turn) -> String {
    let calls: Vec<String> =
        t.tool_calls.iter().map(|c| format!("{}|{}|{}|{}|{}", c.id, c.name, c.arguments_json(), c.truncated, c.parse_error)).collect();
    format!(
        "content={:?} reasoning={:?} calls={calls:?} finish={:?}/{} usage={:?}/{}",
        t.content, t.reasoning, t.finish_reason, t.has_finish_reason, t.usage, t.usage_reported
    )
}

#[test]
fn a_streamed_answer_is_the_answer_that_was_not_streamed_however_its_bytes_arrive() {
    let want = parse_anthropic(WHOLE.as_bytes()).expect("the whole answer");
    assert_eq!(want.tool_calls.len(), 2);
    assert_eq!((want.usage.input_tokens, want.usage.output_tokens), (7, 30));
    let want = told(&want);
    for style in 0..4 {
        let bytes = wire(&events(), style);
        // in one piece, a byte at a time, and cut once at every place
        let mut cuts: Vec<Vec<usize>> = vec![vec![usize::MAX], vec![1], vec![7]];
        cuts.extend((1..bytes.len()).map(|at| vec![at, usize::MAX]));
        for sizes in cuts {
            let (got, seen) = read(&bytes, sizes.clone(), 1 << 20, 1 << 20);
            let got = got.unwrap_or_else(|e| panic!("style {style}, pieces {sizes:?}: {e}"));
            assert_eq!(told(&got), want, "style {style}, pieces {sizes:?}");
            // what the caller was shown as it came makes the same answer
            let text: String = seen.iter().filter(|e| e.kind == "content_delta").map(|e| e.delta.as_str()).collect();
            assert_eq!(text, got.content);
            let kinds: Vec<&str> = seen.iter().map(|e| e.kind.as_str()).collect();
            assert_eq!(kinds.first(), Some(&"message_start"));
            assert_eq!(&kinds[kinds.len() - 2..], ["usage", "message_stop"]);
            assert_eq!(kinds.iter().filter(|k| **k == "message_start").count(), 1);
        }
        // without the last empty line, and without the last line's end
        for cut in [1, 2] {
            let short = &bytes[..bytes.len() - cut];
            if short.ends_with(b"\r") {
                continue;
            }
            assert_eq!(whole(short).map(|t| told(&t)), Ok(want.clone()), "style {style}, {cut} byte(s) short");
        }
    }
}

#[test]
fn a_stream_that_never_says_it_is_over() {
    let all = events();
    let upto = |name: &str| {
        let n = all.iter().position(|(k, _)| *k == name).unwrap();
        wire(&all[..n], 0)
    };
    // the reason it stopped came, the last event did not: the answer is whole
    let want = told(&parse_anthropic(WHOLE.as_bytes()).unwrap());
    assert_eq!(whole(&upto("message_stop")).map(|t| told(&t)), Ok(want));
    // cut before the reason: part of an answer is not an answer, wherever the cut is
    let cut = upto("message_delta");
    for at in 0..cut.len() {
        let got = whole(&cut[..at]);
        let e = got.expect_err("part of an answer");
        assert!(
            e == "unexpected EOF" || e == "backend returned an empty stream" || e.starts_with("invalid JSON in streaming response"),
            "cut at {at}: {e}"
        );
    }
    // whatever comes after the last event is not read
    let mut more = wire(&all, 0);
    more.extend_from_slice(b"data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\" and more\"}}\n\ndata: not json\n\n");
    assert!(!whole(&more).unwrap().content.contains("and more"));
}

#[test]
fn an_error_event_ends_the_stream_as_an_error_wherever_it_comes() {
    let all = events();
    let error = ("error", r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#.to_string());
    for at in 0..all.len() - 1 {
        let mut evs = all[..at].to_vec();
        evs.push(error.clone());
        evs.extend_from_slice(&all[at..]);
        assert_eq!(whole(&wire(&evs, 0)).map(|t| told(&t)), Err("backend error: busy".into()), "before event {at}");
    }
}

#[test]
fn events_made_to_mislead_make_an_error_or_an_honest_turn() {
    let ev = |data: &str| ("x", data.to_string());
    let start = ev(r#"{"type":"message_start","message":{"usage":{"input_tokens":1}}}"#);
    let end = ev(r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#);
    let text = |index: &str, t: &str| {
        ev(&format!(r#"{{"type":"content_block_delta","index":{index},"delta":{{"type":"text_delta","text":"{t}"}}}}"#))
    };
    let block = |index: &str, kind: &str| {
        ev(&format!(
            r#"{{"type":"content_block_start","index":{index},"content_block":{{"type":"{kind}"{}}}}}"#,
            if kind == "tool_use" { r#","id":"t","name":"f""# } else { "" }
        ))
    };
    let run = |evs: Vec<(&'static str, String)>| whole(&wire(&evs, 0));

    // a piece for a block that never started is not text of the answer
    let t = run(vec![start.clone(), text("0", "ghost"), end.clone()]).unwrap();
    assert_eq!(t.content, "");
    // indexes that are no small whole number: read or dropped, never a panic
    for index in ["-1", "9223372036854775807", "1e300", "1.5", "\"0\"", "null", "{}", "[]"] {
        let r = run(vec![start.clone(), block(index, "text"), text(index, "a"), end.clone()]);
        assert!(r.is_ok(), "index {index}: {r:?}");
    }
    // the same index started twice: two blocks, the pieces go to the later one
    let t = run(vec![start.clone(), block("0", "text"), text("0", "a"), block("0", "text"), text("0", "b"), end.clone()]).unwrap();
    assert_eq!(t.content, "ab");
    // a second message_start is not shown as a second start
    let (r, seen) = read(
        &wire(&[start.clone(), start.clone(), block("0", "text"), text("0", "a"), end.clone()], 0),
        vec![usize::MAX],
        1 << 20,
        1 << 20,
    );
    assert_eq!(r.unwrap().content, "a");
    assert_eq!(seen.iter().filter(|e| e.kind == "message_start").count(), 1);
    // values of the wrong kind where an object or a text belongs
    for data in [
        r#"{"type":"message_start","message":[1,2]}"#,
        r#"{"type":"message_start","message":"x"}"#,
        r#"{"type":"content_block_start","index":0,"content_block":7}"#,
        r#"{"type":"content_block_start","index":0}"#,
        r#"{"type":"content_block_delta","index":0,"delta":"x"}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":7}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":{"a":1}}}"#,
        r#"{"type":"message_delta","delta":7,"usage":"x"}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":{"a":1}},"usage":[1]}"#,
        r#"{"type":7}"#,
        r#"{}"#,
    ] {
        let r = run(vec![start.clone(), block("0", "text"), ev(data), text("0", "a"), end.clone()]);
        assert!(r.is_ok(), "{data}: {r:?}");
    }
    // a tool call without a name is refused, as in an answer that was not streamed
    let nameless = ev(r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t"}}"#);
    assert_eq!(run(vec![start.clone(), nameless, end.clone()]).map(|t| told(&t)), Err("tool call missing function name".into()));
    // an event that is no JSON object, and a stream with nothing in it
    for data in ["not json", "[1]", "7", "\"x\"", "{\"type\":"] {
        let e = run(vec![start.clone(), ev(data)]).expect_err(data);
        assert!(e.starts_with("invalid JSON in streaming response"), "{data}: {e}");
    }
    for nothing in ["", "\n\n\n", ": only a comment\n\n", "event: ping\n\n"] {
        assert_eq!(whole(nothing.as_bytes()).map(|t| told(&t)), Err("backend returned an empty stream".into()), "{nothing:?}");
    }
    // a tool call's input cut short by the token limit: marked, not taken as whole
    let cut = run(vec![
        start.clone(),
        block("0", "tool_use"),
        ev(r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\": \"a.tx"}}"#),
        ev(r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#),
    ])
    .unwrap();
    assert_eq!(cut.finish_reason, "length");
    assert!(cut.tool_calls[0].truncated || !cut.tool_calls[0].parse_error.is_empty(), "{:?}", cut.tool_calls[0]);
    // input that is no object is an error the model is told, not an empty call
    let odd = run(vec![
        start.clone(),
        block("0", "tool_use"),
        ev(r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"[1,2]"}}"#),
        end.clone(),
    ])
    .unwrap();
    assert!(!odd.tool_calls[0].parse_error.is_empty(), "{:?}", odd.tool_calls[0]);
    // bytes that are not UTF-8, in a text and cut between two reads
    let mut bad = wire(&[start.clone(), block("0", "text")], 0);
    bad.extend_from_slice(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"a\xe2\x82");
    let at = bad.len() - 1;
    bad.extend_from_slice(b"\xffb\"}}\n\n");
    bad.extend_from_slice(&wire(std::slice::from_ref(&end), 0));
    let (r, _) = read(&bad, vec![at, usize::MAX], 1 << 20, 1 << 20);
    let t = r.unwrap();
    assert!(t.content.starts_with('a') && t.content.ends_with('b') && t.content.contains('\u{fffd}'), "{:?}", t.content);
}

#[test]
fn the_bounds_hold_at_their_size_and_refuse_one_byte_more() {
    let ev = |data: String| ("x", data);
    let start = ev(r#"{"type":"message_start","message":{}}"#.into());
    let end = ev(r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#.into());
    let tool = ev(r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"f"}}"#.into());
    let tool2 = ev(r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"u","name":"f"}}"#.into());
    let input = |index: usize, json: &str| {
        ev(format!(
            r#"{{"type":"content_block_delta","index":{index},"delta":{{"type":"input_json_delta","partial_json":{}}}}}"#,
            serde_json::to_string(json).unwrap()
        ))
    };
    const BOUND: usize = 600;

    // the input of the tool calls together: two calls of 300 bytes each fit, a byte more does not
    let half = |pad: usize| format!(r#"{{"a":"{}"}}"#, "x".repeat(pad - 8));
    assert_eq!(half(300).len(), 300);
    let fits = wire(&[start.clone(), tool.clone(), input(0, &half(300)), tool2.clone(), input(1, &half(300)), end.clone()], 0);
    let t = read(&fits, vec![usize::MAX], 1 << 20, BOUND).0.expect("at the bound");
    assert_eq!((t.tool_calls.len(), t.tool_calls[1].parse_error.as_str()), (2, ""));
    let over = wire(&[start.clone(), tool.clone(), input(0, &half(300)), tool2.clone(), input(1, &half(301)), end.clone()], 0);
    assert_eq!(
        read(&over, vec![usize::MAX], 1 << 20, BOUND).0.map(|t| told(&t)),
        Err("the tool-call arguments in the model's streamed answer are longer than 600 bytes; not read".into())
    );

    // one event's data lines together: exactly the bound is read, a byte more is refused
    let event_of = |total: usize| {
        // three data lines; each costs its text after "data:" and one byte
        let open = r#" {"type":"ping","#;
        let close = r#" "pad":""}"#;
        let pad = total - (open.len() + 1) - (close.len() + 1) - 1;
        format!("data:{open}\ndata:{}\ndata:{close}\n\n", " ".repeat(pad))
    };
    let mut at = wire(std::slice::from_ref(&start), 0);
    at.extend_from_slice(event_of(BOUND).as_bytes());
    at.extend_from_slice(&wire(std::slice::from_ref(&end), 0));
    assert!(read(&at, vec![usize::MAX], 1 << 20, BOUND).0.is_ok());
    let mut over = wire(std::slice::from_ref(&start), 0);
    over.extend_from_slice(event_of(BOUND + 1).as_bytes());
    over.extend_from_slice(&wire(std::slice::from_ref(&end), 0));
    assert_eq!(
        read(&over, vec![usize::MAX], 1 << 20, BOUND).0.map(|t| told(&t)),
        Err("an event of the model's streamed answer is longer than 600 bytes; not read".into())
    );

    // one line: exactly the bound with its line end, and a byte more
    let line_of = |total: usize| format!(": {}\n", "c".repeat(total - 3));
    for (len, ok) in [(BOUND, true), (BOUND + 1, false)] {
        let mut s = wire(std::slice::from_ref(&start), 0);
        s.extend_from_slice(line_of(len).as_bytes());
        s.extend_from_slice(&wire(std::slice::from_ref(&end), 0));
        let r = read(&s, vec![usize::MAX], 1 << 20, BOUND).0.map(|t| told(&t));
        if ok {
            assert!(r.is_ok(), "{r:?}");
        } else {
            assert_eq!(r, Err("a line of the model's streamed answer is longer than 600 bytes; not read".into()));
        }
    }

    // the whole stream: exactly the bound is read, a byte more is refused, in one piece or a byte at a time
    let s = wire(&[start.clone(), ev(r#"{"type":"ping"}"#.into()), end.clone()], 0);
    for sizes in [vec![usize::MAX], vec![1]] {
        assert!(read(&s, sizes.clone(), s.len(), 1 << 20).0.is_ok(), "{sizes:?}");
        assert_eq!(
            read(&s, sizes, s.len() - 1, 1 << 20).0.map(|t| told(&t)),
            Err(format!("the model's streamed answer is larger than {} bytes; not read", s.len() - 1))
        );
    }
}

#[test]
fn an_event_nested_as_deep_as_the_reader_allows_needs_no_stack() {
    for maps in [true, false] {
        const LEVELS: usize = 9_980;
        let d = if maps {
            format!("{}\"x\"{}", "{\"a\":".repeat(LEVELS), "}".repeat(LEVELS))
        } else {
            format!("{}\"x\"{}", "[".repeat(LEVELS), "]".repeat(LEVELS))
        };
        let evs: Vec<(&str, String)> = vec![
            ("x", format!(r#"{{"type":"message_start","message":{{"extra":{d},"usage":{d},"stop_reason":{d}}}}}"#)),
            (
                "x",
                format!(
                    r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","id":"t","name":"f","input":{{"a":{d}}}}}}}"#
                ),
            ),
            ("x", format!(r#"{{"type":"content_block_start","index":1,"content_block":{{"type":"text","text":{d},"more":{d}}}}}"#)),
            ("x", format!(r#"{{"type":"content_block_delta","index":1,"delta":{{"type":"text_delta","text":{d}}}}}"#)),
            ("x", r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"u","name":"f"}}"#.to_string()),
            (
                "x",
                format!(
                    r#"{{"type":"content_block_delta","index":2,"delta":{{"type":"input_json_delta","partial_json":{}}}}}"#,
                    serde_json::to_string(&format!("{{\"a\":{d}}}")).unwrap()
                ),
            ),
            ("x", format!(r#"{{"type":"ping","more":{d}}}"#)),
            (
                "x",
                format!(
                    r#"{{"type":"message_delta","delta":{{"stop_reason":"tool_use","stop_sequence":{d}}},"usage":{{"output_tokens":3,"more":{d}}}}}"#
                ),
            ),
        ];
        let bytes = wire(&evs, 0);
        let calls = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                let t = whole(&bytes).expect("the deep answer");
                let copy = t.clone();
                assert!(copy == t);
                t.tool_calls.iter().map(|c| c.arguments_json().len()).filter(|n| *n > LEVELS).count()
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(calls, 2);
    }
}

/// Each block or tool call costs many times the few bytes that announce it, so their number has a bound of its own.
#[test]
fn an_answer_has_at_most_so_many_blocks_and_tool_calls() {
    let blocks = |n: usize| {
        let mut evs = vec![("message_start", r#"{"type":"message_start","message":{}}"#.to_string())];
        evs.extend((0..n).map(|i| {
            ("x", format!(r#"{{"type":"content_block_start","index":{i},"content_block":{{"type":"tool_use","id":"t{i}","name":"f"}}}}"#))
        }));
        evs.push(("x", r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#.into()));
        whole(&wire(&evs, 0))
    };
    assert_eq!(blocks(MAX_STREAM_PARTS).unwrap().tool_calls.len(), MAX_STREAM_PARTS);
    let e = blocks(MAX_STREAM_PARTS + 1).unwrap_err();
    assert_eq!(e, format!("the model's streamed answer has more than {MAX_STREAM_PARTS} content blocks; not read"));

    let calls = |n: usize| {
        let mut out = String::new();
        for i in 0..n {
            out += &format!(
                "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{i},\"id\":\"c{i}\",\"function\":{{\"name\":\"f\"}}}}]}}}}]}}\n\n"
            );
        }
        out += "data: [DONE]\n\n";
        read_stream(out.as_bytes(), 1 << 20, 1 << 20, &mut || {}, &mut |_| {}).map_err(|e| e.message().to_string())
    };
    assert_eq!(calls(MAX_STREAM_PARTS).unwrap().tool_calls.len(), MAX_STREAM_PARTS);
    let e = calls(MAX_STREAM_PARTS + 1).unwrap_err();
    assert_eq!(e, format!("the model's streamed answer has more than {MAX_STREAM_PARTS} tool calls; not read"));
}

/// A block's start is kept as it came, so all of them together keep to the bound of one document.
#[test]
fn the_starts_of_all_blocks_together_have_a_bound() {
    let evs: Vec<(&str, String)> = (0..4)
        .map(|i| {
            let filling = "0,".repeat(500);
            ("x", format!(r#"{{"type":"content_block_start","index":{i},"content_block":{{"type":"text","x":[{filling}0]}}}}"#))
        })
        .chain([("x", r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#.to_string())])
        .collect();
    let bytes: usize = evs.iter().map(|(_, d)| d.len()).sum();
    let data = wire(&evs, 0);
    assert!(read(&data, vec![4096], 1 << 20, bytes).0.is_ok());
    let e = read(&data, vec![4096], 1 << 20, bytes - 1).0.unwrap_err();
    assert_eq!(e, format!("the block starts in the model's streamed answer are longer than {} bytes; not read", bytes - 1));
}

fn sent(evs: &[(&str, String)]) -> Vec<common::Step> {
    let body = String::from_utf8(wire(evs, 0)).unwrap();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n", body.len());
    vec![common::Step::Send((head + &body).into_bytes())]
}

/// What the client makes of the answers in turn: the turn's text or the error, the kinds of the events shown, and how
/// many requests the server got.
fn asked(answers: Vec<Vec<common::Step>>) -> (Result<String, String>, Vec<String>, usize) {
    let srv = common::raw_seq(answers, None);
    let mut c = AnthropicClient::new(ModelConfig {
        model: "made-up".into(),
        base_url: format!("http://{}", srv.addr),
        api_key: "sk-ant-made-up-key-0123456789".into(),
        timeout_seconds: 5.0,
        ..ModelConfig::default()
    });
    c.retry_delay = std::time::Duration::from_millis(1);
    let req = Request {
        messages: vec![Message { role: "user".into(), content: "hello".into(), ..Message::default() }],
        stream: true,
        ..Request::default()
    };
    let mut kinds = Vec::new();
    let r = c.complete(&Ctx::background(), &req, Some(&mut |e: StreamEvent| kinds.push(e.kind)));
    let n = common::settle(&srv.seen).len();
    (r.map(|t| t.content).map_err(|e| e.text().to_string()), kinds, n)
}

/// An overload the API reports in the stream before any content is one it could have answered with a 529: asked once more.
#[test]
fn an_error_before_any_content_is_asked_once_more() {
    let all = events();
    let error = |kind: &str| ("error", format!(r#"{{"type":"error","error":{{"type":"{kind}","message":"busy"}}}}"#));
    let good = whole(&wire(&all, 0)).unwrap().content;
    let starts = |kinds: &[String]| kinds.iter().filter(|k| *k == "message_start").count();

    // before the message's start, and right after it: the listener sees one start
    for early in [vec![error("overloaded_error")], vec![all[0].clone(), error("api_error")]] {
        let (r, kinds, n) = asked(vec![sent(&early), sent(&all)]);
        assert_eq!((r, starts(&kinds), n), (Ok(good.clone()), 1, 2));
    }
    // once, not for ever
    let early = || sent(&[error("overloaded_error")]);
    let (r, _, n) = asked(vec![early(), early(), sent(&all)]);
    assert_eq!((r, n), (Err("backend error: busy".into()), 2));
    // a refusal stays one, and so does an error in the middle of the answer
    let (r, _, n) = asked(vec![sent(&[error("invalid_request_error")]), sent(&all)]);
    assert_eq!((r, n), (Err("backend error: busy".into()), 1));
    let (r, _, n) = asked(vec![sent(&[all[0].clone(), all[1].clone(), error("overloaded_error")]), sent(&all)]);
    assert_eq!((r, n), (Err("backend error: busy".into()), 1));
}
