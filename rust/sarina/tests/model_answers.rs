//! What a model server may send and how long it may take: the Messages API streamed on the wire (a long answer lasts as
//! long as it keeps coming, a silent server is given up), the allowance of a request that is not streamed, the bounds of
//! whatever is read as one JSON document, and answers nested as deep as the JSON reader allows on a small stack. Every
//! server is a scripted stand-in on a loopback port the kernel picks.

mod common;

use common::Step;
use sarina::config::ModelConfig;
use sarina::goctx::Ctx;
use sarina::llm::anthropic::{parse_anthropic, AnthropicClient};
use sarina::llm::client::{Client, Error};
use sarina::llm::normalize::normalize;
use sarina::llm::openai::{parse_response, read_stream, Request, StreamEvent, MAX_ANSWER_BYTES, MAX_RESPONSE_BYTES, MAX_STREAM_LINE};
use sarina::llm::types::{Message, Turn};
use std::time::{Duration, Instant};

const KEY: &str = "sk-ant-api03-MADE-UP-KEY-0123456789";
const SSE_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";

fn send(s: impl Into<String>) -> Step {
    Step::Send(s.into().into_bytes())
}

/// One server-sent event of the Messages API.
fn event(kind: &str, data: &str) -> String {
    format!("event: {kind}\ndata: {data}\n\n")
}

fn text_delta(text: &str) -> String {
    event("content_block_delta", &format!(r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}}"#))
}

const MESSAGE_START: &str = r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"usage":{"input_tokens":7,"output_tokens":1}}}"#;
const TEXT_BLOCK_START: &str = r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#;
const END_TURN: &str = r#"{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":12}}"#;

fn claude(addr: &str, timeout: f64) -> AnthropicClient {
    let mut c = AnthropicClient::new(ModelConfig {
        model: "made-up-claude".into(),
        base_url: format!("http://{addr}"),
        api_key: KEY.into(),
        timeout_seconds: timeout,
        ..ModelConfig::default()
    });
    c.retry_delay = Duration::from_millis(30);
    c
}

fn local(addr: &str, timeout: f64) -> Client {
    let mut c = Client::new(ModelConfig {
        model: "made-up-model".into(),
        base_url: format!("http://{addr}/v1"),
        api_key: "made-up".into(),
        timeout_seconds: timeout,
        ..ModelConfig::default()
    });
    c.retry_delay = Duration::from_millis(30);
    c
}

fn ask(stream: bool, max_tokens: i64) -> Request {
    Request {
        messages: vec![Message { role: "user".into(), content: "hi".into(), ..Message::default() }],
        stream,
        max_tokens,
        ..Request::default()
    }
}

fn message(e: &Error) -> String {
    e.text().to_string()
}

// ---- the Messages API on the wire ---------------------------------------------------------------------------------------

#[test]
fn a_long_streamed_answer_lasts_as_long_as_it_keeps_coming() {
    // twelve pieces 150 ms apart, a ping among them: 1.8 s in all, with a timeout of 0.5 s
    let mut script =
        vec![send(SSE_HEAD), send(event("message_start", MESSAGE_START)), send(event("content_block_start", TEXT_BLOCK_START))];
    for n in 0..12 {
        script.push(Step::Wait(150));
        if n == 5 {
            script.push(send(event("ping", r#"{"type":"ping"}"#)));
            script.push(Step::Wait(150));
        }
        script.push(send(text_delta(&format!("part{n} "))));
    }
    script.push(send(event("content_block_stop", r#"{"type":"content_block_stop","index":0}"#)));
    script.push(send(event("message_delta", END_TURN)));
    script.push(send(event("message_stop", r#"{"type":"message_stop"}"#)));
    let srv = common::raw_seq(vec![script], None);
    let started = Instant::now();
    let mut seen: Vec<(Duration, StreamEvent)> = Vec::new();
    let mut on = |e: StreamEvent| seen.push((started.elapsed(), e));
    let t = claude(&srv.addr, 0.5).complete(&Ctx::background(), &ask(true, 0), Some(&mut on)).expect("the long answer");
    let took = started.elapsed();
    assert!(took > Duration::from_millis(1500), "the answer came in {took:?}: the script did not run");
    let want: String = (0..12).map(|n| format!("part{n} ")).collect();
    assert_eq!(t.content, want);
    assert_eq!((t.finish_reason.as_str(), t.has_finish_reason), ("stop", true));
    assert_eq!((t.usage.input_tokens, t.usage.output_tokens, t.usage_reported), (7, 12, true));
    // the pieces reached the caller as they came, not at the end
    let kinds: Vec<&str> = seen.iter().map(|(_, e)| e.kind.as_str()).collect();
    assert_eq!(kinds.first(), Some(&"message_start"));
    assert_eq!(&kinds[kinds.len() - 2..], ["usage", "message_stop"]);
    let deltas: Vec<&(Duration, StreamEvent)> = seen.iter().filter(|(_, e)| e.kind == "content_delta").collect();
    assert_eq!(deltas.len(), 12);
    assert!(deltas[0].0 + Duration::from_millis(1000) < took, "the first piece came at {:?} of {took:?}", deltas[0].0);
    assert_eq!(seen.last().map(|(_, e)| e.finish_reason.as_str()), Some("stop"));
    // one request, which asked for the stream
    let reqs = common::settle(&srv.seen);
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0]["body"].as_str().unwrap().ends_with(",\"stream\":true}\n"), "{}", reqs[0]["body"]);
}

#[test]
fn a_stream_that_falls_silent_is_given_up_after_the_timeout() {
    let script = vec![send(SSE_HEAD), send(event("message_start", MESSAGE_START)), send(text_delta("so far")), Step::Hold];
    let srv = common::raw_seq(vec![script], None);
    let started = Instant::now();
    let mut kinds = Vec::new();
    let mut on = |e: StreamEvent| kinds.push(e.kind);
    let err = claude(&srv.addr, 0.4).complete(&Ctx::background(), &ask(true, 0), Some(&mut on)).expect_err("a silent server");
    let took = started.elapsed();
    assert!(message(&err).ends_with("/v1/messages timed out after 400ms"), "{}", message(&err));
    assert!(took >= Duration::from_millis(400) && took < Duration::from_secs(3), "{took:?}");
    // part of an answer was shown, so nothing asks again
    assert_eq!(common::settle(&srv.seen).len(), 1);
    assert_eq!(kinds, ["message_start"]);
}

#[test]
fn a_stream_cut_in_the_middle_is_not_an_answer() {
    let script = vec![
        send(SSE_HEAD),
        send(event("message_start", MESSAGE_START)),
        send(event("content_block_start", TEXT_BLOCK_START)),
        send(text_delta("half an ans")),
    ];
    let srv = common::raw_seq(vec![script], None);
    let err = claude(&srv.addr, 2.0).complete(&Ctx::background(), &ask(true, 0), None).expect_err("half an answer");
    assert!(message(&err).contains("unexpected EOF"), "{}", message(&err));
}

#[test]
fn a_streamed_tool_call_and_a_streamed_error() {
    let script = vec![
        send(SSE_HEAD),
        send(event("message_start", MESSAGE_START)),
        send(event("content_block_start", r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#)),
        send(event("content_block_delta", r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}"#)),
        send(event(
            "content_block_start",
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_file","input":{}}}"#,
        )),
        send(event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
        )),
        send(event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a.txt\"}"}}"#,
        )),
        send(event(
            "content_block_start",
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_2","name":"list_dir","input":{}}}"#,
        )),
        send(event("message_delta", r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":30}}"#)),
        send(event("message_stop", r#"{"type":"message_stop"}"#)),
    ];
    let srv = common::raw_seq(vec![script], None);
    let mut calls = Vec::new();
    let mut on = |e: StreamEvent| {
        if e.kind == "tool_call_delta" {
            calls.push((e.tool_call_index, e.tool_call_id, e.tool_name, e.arguments_delta));
        }
    };
    let t = claude(&srv.addr, 2.0).complete(&Ctx::background(), &ask(true, 0), Some(&mut on)).expect("the tool calls");
    assert_eq!((t.content.as_str(), t.reasoning.as_str(), t.finish_reason.as_str()), ("", "hm", "tool_calls"));
    assert_eq!(t.tool_calls.len(), 2);
    assert_eq!((t.tool_calls[0].id.as_str(), t.tool_calls[0].name.as_str()), ("toolu_1", "read_file"));
    assert_eq!(t.tool_calls[0].arguments_json(), r#"{"path":"a.txt"}"#);
    assert_eq!((t.tool_calls[1].name.as_str(), t.tool_calls[1].arguments_json().as_str()), ("list_dir", "{}"));
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0], (0, "toolu_1".to_string(), "read_file".to_string(), String::new()));
    assert_eq!(calls[3], (1, "toolu_2".to_string(), "list_dir".to_string(), String::new()));

    // an error the server sends as an event (twice: an overload is asked once more), the key it quotes scrubbed
    let script = || {
        vec![
            send(SSE_HEAD),
            send(event("error", &format!(r#"{{"type":"error","error":{{"type":"overloaded_error","message":"busy, {KEY}"}}}}"#))),
        ]
    };
    let srv = common::raw_seq(vec![script(), script()], None);
    let err = claude(&srv.addr, 2.0).complete(&Ctx::background(), &ask(true, 0), None).expect_err("an error event");
    assert_eq!(message(&err), "backend error: busy, [redacted-key]");
}

#[test]
fn an_answer_that_is_not_streamed_may_take_longer_for_the_tokens_it_may_have() {
    let body = r#"{"type":"message","content":[{"type":"text","text":"hello"}],"stop_reason":"end_turn"}"#;
    let answer = |after| vec![Step::Wait(after), send(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()))];
    // 0.3 s and 40 tokens: a second more
    let srv = common::raw_seq(vec![answer(800)], None);
    let t = claude(&srv.addr, 0.3).complete(&Ctx::background(), &ask(false, 40), None).expect("within the allowance");
    assert_eq!(t.content, "hello");
    // no number given: the 8192 the request then carries count
    let srv = common::raw_seq(vec![answer(800)], None);
    assert!(claude(&srv.addr, 0.3).complete(&Ctx::background(), &ask(false, 0), None).is_ok());
    // past the allowance it is a timeout, worded with the whole wait
    let srv = common::raw_seq(vec![answer(2500)], None);
    let err = claude(&srv.addr, 0.3).complete(&Ctx::background(), &ask(false, 40), None).expect_err("past the allowance");
    assert!(message(&err).ends_with("timed out after 1.3s"), "{}", message(&err));
    // without the allowance, the flat timeout
    let srv = common::raw_seq(vec![answer(800)], None);
    let mut flat = claude(&srv.addr, 0.3);
    flat.per_40_tokens = Duration::ZERO;
    let err = flat.complete(&Ctx::background(), &ask(false, 40), None).expect_err("the flat timeout");
    assert!(message(&err).ends_with("timed out after 300ms"), "{}", message(&err));
}

// ---- bounds ---------------------------------------------------------------------------------------------------------

#[test]
fn an_answer_read_as_one_document_is_bounded_at_16_mib() {
    assert_eq!(MAX_ANSWER_BYTES, 16 << 20);
    assert_eq!(MAX_STREAM_LINE, 16 << 20);
    assert_eq!(MAX_RESPONSE_BYTES, 256 << 20);
    let c = Client::new(ModelConfig::default());
    assert_eq!((c.max_answer, c.max_line, c.max_response), (MAX_ANSWER_BYTES, MAX_STREAM_LINE, MAX_RESPONSE_BYTES));
    let a = AnthropicClient::new(ModelConfig::default());
    assert_eq!((a.max_answer, a.max_line, a.max_response), (MAX_ANSWER_BYTES, MAX_STREAM_LINE, MAX_RESPONSE_BYTES));
}

/// An answer of exactly `len` bytes: valid JSON, padded inside its text.
fn openai_answer(len: usize) -> String {
    let frame = r#"{"choices":[{"message":{"content":""},"finish_reason":"stop"}]}"#;
    frame.replacen(r#""content":"""#, &format!(r#""content":"{}""#, "x".repeat(len - frame.len())), 1)
}

fn claude_answer(len: usize) -> String {
    let frame = r#"{"type":"message","content":[{"type":"text","text":""}],"stop_reason":"end_turn"}"#;
    frame.replacen(r#""text":"""#, &format!(r#""text":"{}""#, "x".repeat(len - frame.len())), 1)
}

fn whole(body: &str) -> Vec<Step> {
    vec![send(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()))]
}

#[test]
fn an_unstreamed_answer_one_byte_over_its_bound_is_refused_unread() {
    const BOUND: usize = 4096;
    // at the bound: read
    let srv = common::raw_seq(vec![whole(&openai_answer(BOUND))], None);
    let mut c = local(&srv.addr, 5.0);
    c.max_answer = BOUND;
    assert_eq!(c.complete(&Ctx::background(), &ask(false, 0), None).expect("at the bound").content.len(), BOUND - 63);
    // a byte over: refused, though the streamed bound is far away
    let srv = common::raw_seq(vec![whole(&openai_answer(BOUND + 1))], None);
    let mut c = local(&srv.addr, 5.0);
    c.max_answer = BOUND;
    let err = c.complete(&Ctx::background(), &ask(false, 0), None).expect_err("over the bound");
    assert_eq!(message(&err), "the model's answer is larger than 4096 bytes; not read");

    // the Messages API the same, streamed (a server that answers with one document) or not
    for stream in [false, true] {
        let srv = common::raw_seq(vec![whole(&claude_answer(BOUND))], None);
        let mut c = claude(&srv.addr, 5.0);
        c.max_answer = BOUND;
        assert!(c.complete(&Ctx::background(), &ask(stream, 0), None).is_ok(), "stream {stream}");
        let srv = common::raw_seq(vec![whole(&claude_answer(BOUND + 1))], None);
        let mut c = claude(&srv.addr, 5.0);
        c.max_answer = BOUND;
        let err = c.complete(&Ctx::background(), &ask(stream, 0), None).expect_err("over the bound");
        assert_eq!(message(&err), "the model's answer is larger than 4096 bytes; not read", "stream {stream}");
    }
}

fn stream_of(text: &str, max_line: usize) -> Result<Turn, String> {
    read_stream(text.as_bytes(), 1 << 20, max_line, &mut || {}, &mut |_| {}).map_err(|e| e.message().to_string())
}

#[test]
fn a_streamed_event_of_many_lines_keeps_to_a_lines_bound() {
    // each line is far under the bound; together, with no empty line between them, they are one document
    let line = format!("data: {}\n", " ".repeat(90));
    let fits = format!("{}data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok\"}}}}]}}\n\n", line.repeat(2));
    assert_eq!(stream_of(&fits, 400).map(|t| t.content), Ok("ok".into()));
    let over = format!("{}data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok\"}}}}]}}\n\n", line.repeat(5));
    assert_eq!(
        stream_of(&over, 400).map(|t| t.content),
        Err("an event of the model's streamed answer is longer than 400 bytes; not read".into())
    );
}

#[test]
fn streamed_tool_call_arguments_keep_to_a_bound_together() {
    let piece = |index: usize, args: &str| {
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{index},\"id\":\"c{index}\",\"function\":{{\"name\":\"f\",\"arguments\":\"{args}\"}}}}]}}}}]}}\n\n"
        )
    };
    let fits: String = (0..3).map(|n| piece(n, &"1".repeat(100))).collect();
    assert_eq!(stream_of(&fits, 300).map(|t| t.tool_calls.len()), Ok(3));
    // a fourth piece takes the arguments past the bound: refused before any of them is read as JSON
    let over: String = (0..4).map(|n| piece(n, &"1".repeat(100))).collect();
    assert_eq!(
        stream_of(&over, 300).map(|t| t.tool_calls.len()),
        Err("the tool-call arguments in the model's streamed answer are longer than 300 bytes; not read".into())
    );

    // the Messages API's pieces of a tool call's input the same
    let delta = |text: &str| {
        event(
            "content_block_delta",
            &format!(r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":"{text}"}}}}"#),
        )
    };
    let mut script = vec![
        send(SSE_HEAD),
        send(event("message_start", MESSAGE_START)),
        send(event(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"f","input":{}}}"#,
        )),
    ];
    script.extend((0..4).map(|_| send(delta(&"1".repeat(100)))));
    script.push(send(event("message_delta", r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#)));
    script.push(send(event("message_stop", r#"{"type":"message_stop"}"#)));
    let srv = common::raw_seq(vec![script], None);
    let mut c = claude(&srv.addr, 5.0);
    c.max_line = 300;
    let err = c.complete(&Ctx::background(), &ask(true, 0), None).expect_err("over the bound");
    assert_eq!(message(&err), "the tool-call arguments in the model's streamed answer are longer than 300 bytes; not read");
}

// ---- depth ----------------------------------------------------------------------------------------------------------

/// `{"a":` or `[` 9,990 times around a string: as deep as the JSON reader allows inside an answer.
fn deep(maps: bool) -> String {
    const LEVELS: usize = 9_990;
    if maps {
        format!("{}\"x\"{}", "{\"a\":".repeat(LEVELS), "}".repeat(LEVELS))
    } else {
        format!("{}\"x\"{}", "[".repeat(LEVELS), "]".repeat(LEVELS))
    }
}

/// Runs `f` on a thread with a 256 KiB stack, an eighth of the default: a walk that went down the answer level by
/// level would overflow it, which ends the whole test process, not the test.
fn on_a_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(256 << 10).spawn(f).unwrap().join().unwrap()
}

/// Everything the clients and the council do with an answer: read, normalised, copied, compared, written again.
fn used(mut t: Turn) -> usize {
    normalize(&mut t, &["f".to_string()]);
    let copy = t.clone();
    assert!(copy == t);
    let written: usize = t.tool_calls.iter().map(|c| c.arguments_json().len() + c.wire().function.arguments.len()).sum();
    1 + written + t.content.len()
}

#[test]
fn an_answer_nested_as_deep_as_the_reader_allows_needs_no_stack() {
    for maps in [true, false] {
        let d = deep(maps);
        let answers = [
            // in a key of the message that nothing reads
            format!(r#"{{"choices":[{{"message":{{"content":"x","extra":{d}}},"finish_reason":"stop"}}]}}"#),
            // where the text belongs
            format!(r#"{{"choices":[{{"message":{{"content":{d}}},"finish_reason":"stop"}}]}}"#),
            format!(r#"{{"choices":[{{"message":{{"content":[{d}]}},"finish_reason":"stop"}}]}}"#),
            // where the reason belongs
            format!(r#"{{"choices":[{{"message":{{"content":"x"}},"finish_reason":{d}}}]}}"#),
            // a tool call's arguments, as an object
            format!(
                r#"{{"choices":[{{"message":{{"content":"","tool_calls":[{{"id":"c1","function":{{"name":"f","arguments":{{"a":{d}}}}}}}]}}}}]}}"#
            ),
            // the usage and the error
            format!(r#"{{"choices":[{{"message":{{"content":"x"}}}}],"usage":{d}}}"#),
            format!(r#"{{"error":{d}}}"#),
            format!(r#"{{"error":{{"message":{d}}}}}"#),
        ];
        for (n, a) in answers.into_iter().enumerate() {
            let size = on_a_small_stack(move || match parse_response(a.as_bytes()) {
                Ok(t) => used(t),
                Err(e) => 1 + e.message.len(),
            });
            assert!(size > 0, "answer {n}");
        }
        // the same arguments as the text a server sends them as, whole and streamed
        let quoted = format!("{{\"a\":{d}}}").replace('"', "\\\"");
        let whole = format!(
            r#"{{"choices":[{{"message":{{"content":"","tool_calls":[{{"id":"c1","function":{{"name":"f","arguments":"{quoted}"}}}}]}}}}]}}"#
        );
        let streamed = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"c1\",\"function\":{{\"name\":\"f\",\"arguments\":\"{quoted}\"}}}}]}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"x\":{d}}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n\n"
        );
        let (a, b) = on_a_small_stack(move || {
            let a = parse_response(whole.as_bytes()).map(used);
            let b = read_stream(streamed.as_bytes(), 1 << 20, 1 << 20, &mut || {}, &mut |_| {}).map(used);
            (a.is_ok(), b.is_ok())
        });
        assert!(a && b, "arguments as text: whole {a}, streamed {b}");

        // the Messages API: a tool's input, a block nothing reads, the error
        let answers = [
            format!(
                r#"{{"type":"message","content":[{{"type":"tool_use","id":"t1","name":"f","input":{{"a":{d}}}}}],"stop_reason":"tool_use"}}"#
            ),
            format!(r#"{{"type":"message","content":[{{"type":"text","text":"x","more":{d}}},{d}],"stop_reason":{d},"usage":{d}}}"#),
            format!(r#"{{"type":"error","error":{d}}}"#),
        ];
        for (n, a) in answers.into_iter().enumerate() {
            let size = on_a_small_stack(move || match parse_anthropic(a.as_bytes()) {
                Ok(t) => used(t),
                Err(e) => 1 + e.message.len(),
            });
            assert!(size > 0, "Messages answer {n}");
        }
    }
}
