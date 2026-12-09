//! Go: `mcp.go`: an MCP server over stdio: one JSON-RPC message per line each way (what Sarina's client speaks, protocol
//! 2025-06-18). A request gets one answer line; a notification (no id) gets none; a line that is not a JSON-RPC message
//! gets a parse error. Answers are written member by member in name order, as Go wrote its maps.
//!
//! One bound is new against the Go program: a line longer than [`MAX_LINE_BYTES`] is not read into memory; it is skipped
//! to its end and answered with a parse error.

use crate::json;
use crate::methods::Settings;
use crate::store::Store;
use crate::tools::{self, Args, TOOLS};
use sarina::gojson::{self, Value};
use std::io::{BufRead, Read, Write};

/// The protocol version answered when the client names none.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// The server's name and version in the handshake.
pub const SERVER_INFO: (&str, &str) = ("sarina-tarot", env!("CARGO_PKG_VERSION"));
/// The longest request line that is read.
pub const MAX_LINE_BYTES: usize = 1 << 20;

/// A JSON-RPC error: its code and message.
type RpcError = (i64, String);

/// Serves requests from `input` until it ends, writing answers to `out`.
pub fn serve(st: &Store, mut input: impl BufRead, mut out: impl Write) -> std::io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = input.by_ref().take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        let answer = if n > MAX_LINE_BYTES && line.last() != Some(&b'\n') {
            // the rest of the line, without keeping it
            skip_line(&mut input)?;
            Some(error_line("null", &(-32700, "parse error".to_owned())))
        } else {
            answer(st, &line)
        };
        if let Some(a) = answer {
            out.write_all(a.as_bytes())?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
}

fn skip_line(input: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return Ok(());
        }
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => {
                input.consume(i + 1);
                return Ok(());
            }
            None => {
                let n = buf.len();
                input.consume(n);
            }
        }
    }
}

fn error_line(id: &str, (code, message): &RpcError) -> String {
    let e = json::end(json::obj().int("code", *code).str("message", message));
    json::end(json::obj().raw("error", &e).raw("id", id).str("jsonrpc", "2.0"))
}

/// A member that Go read into a string field: Ok("") when it is missing or null, Err when it is anything but a string.
fn string_member<'a>(v: &'a Value, key: &str) -> Result<&'a str, ()> {
    match json::member(v, key) {
        None | Some(Value::Null) => Ok(""),
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(()),
    }
}

/// The answer to one line (None: it was a notification, or `null`).
fn answer(st: &Store, line: &[u8]) -> Option<String> {
    let parse_error = || Some(error_line("null", &(-32700, "parse error".to_owned())));
    let Ok(msg) = gojson::parse(line) else { return parse_error() };
    let method = match &msg {
        Value::Null => return None,
        Value::Object(_) => match (string_member(&msg, "jsonrpc"), string_member(&msg, "method")) {
            (Ok(_), Ok(method)) => method,
            _ => return parse_error(),
        },
        _ => return parse_error(),
    };
    // notifications (no id) need no answer
    let id = json::member(&msg, "id").filter(|id| !matches!(id, Value::Null))?;
    let mut id_text = String::new();
    json::write_value(&mut id_text, id);
    Some(match handle(st, method, json::member(&msg, "params")) {
        Ok(result) => json::end(json::obj().raw("id", &id_text).str("jsonrpc", "2.0").raw("result", &result)),
        Err(e) => error_line(&id_text, &e),
    })
}

/// What the handshake tells Sarina's model about the server.
fn instructions(st: &Store) -> String {
    let deck = match Settings::load(st).deck_name.as_str() {
        "" => "any standard 78-card deck".to_owned(),
        name => format!("the owner's own deck ({name}) or any standard 78-card deck"),
    };
    format!("Tarot readings (read, or learn mode where the owner reads first) with {deck}, lessons and quizzes.")
}

/// One request's result as JSON, or its error.
fn handle(st: &Store, method: &str, params: Option<&Value>) -> Result<String, RpcError> {
    match method {
        "initialize" => {
            let asked = params.and_then(|p| json::text(p, "protocolVersion")).unwrap_or_default();
            let info = json::end(json::obj().str("name", SERVER_INFO.0).str("version", SERVER_INFO.1));
            Ok(json::end(
                json::obj()
                    .raw("capabilities", r#"{"tools":{}}"#)
                    .str("instructions", &instructions(st))
                    .str("protocolVersion", if asked.is_empty() { PROTOCOL_VERSION } else { asked })
                    .raw("serverInfo", &info),
            ))
        }
        "ping" => Ok("{}".to_owned()),
        "tools/list" => {
            let tools = TOOLS
                .iter()
                .map(|t| json::end(json::obj().str("description", t.description).raw("inputSchema", &t.schema()).str("name", t.name)));
            Ok(json::end(json::obj().raw("tools", &json::array(tools))))
        }
        "tools/call" => {
            let invalid = || (-32602, "invalid params".to_owned());
            let params = params.ok_or_else(invalid)?;
            if !matches!(params, Value::Object(_) | Value::Null) {
                return Err(invalid());
            }
            let name = string_member(params, "name").map_err(|()| invalid())?;
            let args = match json::member(params, "arguments") {
                None | Some(Value::Null) => Args::none(),
                Some(v @ Value::Object(_)) => Args::from_value(v),
                Some(_) => return Err(invalid()),
            };
            let (text, is_error) = tools::call(st, name, &args).ok_or_else(|| (-32602, format!("unknown tool: {name}")))?;
            let content = json::end(json::obj().str("text", &text).str("type", "text"));
            Ok(json::end(json::obj().raw("content", &format!("[{content}]")).bool("isError", is_error)))
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading::Reading;
    use crate::store::Scratch;

    fn run(st: &Store, input: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        serve(st, input, &mut out).unwrap();
        String::from_utf8(out).unwrap().lines().map(str::to_owned).collect()
    }

    /// Go: TestMCPRoundTrip.
    #[test]
    fn mcp_round_trip() {
        let t = Scratch::new("mcp-round-trip");
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"sarina","version":"0.1.0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tarot_card","arguments":{"card":"the tower"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"nope"}"#,
        ]
        .join("\n")
            + "\n";
        let lines = run(&t.store, input.as_bytes());
        assert_eq!(lines.len(), 4, "4 answers (the notification gets none):\n{lines:?}");
        let init = gojson::parse(lines[0].as_bytes()).unwrap();
        assert_eq!(json::text(json::member(&init, "result").unwrap(), "protocolVersion"), Some("2025-06-18"));
        let list = gojson::parse(lines[1].as_bytes()).unwrap();
        assert_eq!(json::list(json::member(&list, "result").unwrap(), "tools").len(), TOOLS.len());
        assert!(lines[2].contains("The Tower") && lines[2].contains(r#""isError":false"#), "{}", lines[2]);
        assert!(lines[3].contains("-32601"), "{}", lines[3]);
    }

    #[test]
    fn the_answers_are_the_go_programs_lines() {
        let t = Scratch::new("mcp-lines");
        let lines = run(
            &t.store,
            concat!(
                r#"{"jsonrpc":"2.0","id":"a","method":"initialize"}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"tarot_state"}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":9,"method":"nope <b>"}"#,
            )
            .as_bytes(),
        );
        assert_eq!(
            lines,
            [
                r#"{"id":"a","jsonrpc":"2.0","result":{"capabilities":{"tools":{}},"instructions":"Tarot readings (read, or learn mode where the owner reads first) with any standard 78-card deck, lessons and quizzes.","protocolVersion":"2025-06-18","serverInfo":{"name":"sarina-tarot","version":"0.1.0"}}}"#,
                r#"{"id":7,"jsonrpc":"2.0","result":{}}"#,
                r#"{"id":8,"jsonrpc":"2.0","result":{"content":[{"text":"No tarot reading is open.","type":"text"}],"isError":false}}"#,
                r#"{"error":{"code":-32601,"message":"method not found: nope \u003cb\u003e"},"id":9,"jsonrpc":"2.0"}"#,
            ]
        );
        // the person's own deck is named in the handshake once they have set it
        tools::call(&t.store, "tarot_settings", &Args::of(&[("deck_name", "Marseille")])).unwrap();
        let lines = run(&t.store, br#"{"id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#);
        assert!(
            lines[0].contains("with the owner's own deck (Marseille) or any standard 78-card deck")
                && lines[0].contains(r#""protocolVersion":"2024-11-05""#)
        );
    }

    #[test]
    fn what_is_not_a_request_is_answered_or_passed_over_never_run() {
        let t = Scratch::new("mcp-hostile");
        let parse_error = r#"{"error":{"code":-32700,"message":"parse error"},"id":null,"jsonrpc":"2.0"}"#;
        for bad in [
            "\n",
            "{\n",
            "[1,2]\n",
            "\"tools/list\"\n",
            "7\n",
            "{\"jsonrpc\":2,\"id\":1,\"method\":\"ping\"}\n",
            "{\"id\":1,\"method\":[\"ping\"]}\n",
            "\u{0}\n",
        ] {
            assert_eq!(run(&t.store, bad.as_bytes()), [parse_error], "{bad:?}");
        }
        // nothing to answer: null, a notification, an id of null, a tool call sent as a notification (and it does not run)
        for quiet in [
            "null\n",
            "{\"method\":\"tools/list\"}\n",
            "{\"id\":null,\"method\":\"ping\"}\n",
            "{\"method\":\"tools/call\",\"params\":{\"name\":\"tarot_begin\",\"arguments\":{\"spread\":\"free\"}}}\n",
        ] {
            assert!(run(&t.store, quiet.as_bytes()).is_empty(), "{quiet:?}");
        }
        assert!(!t.store.state.exists(), "a notification runs no tool");
        let invalid = |id: &str| format!(r#"{{"error":{{"code":-32602,"message":"invalid params"}},"id":{id},"jsonrpc":"2.0"}}"#);
        for (i, params) in [
            "",
            r#","params":[]"#,
            r#","params":"x""#,
            r#","params":{"name":7}"#,
            r#","params":{"name":"tarot_state","arguments":[]}"#,
            r#","params":{"name":"tarot_state","arguments":"x"}"#,
        ]
        .iter()
        .enumerate()
        {
            let line = format!(r#"{{"id":{i},"method":"tools/call"{params}}}"#);
            assert_eq!(run(&t.store, line.as_bytes()), [invalid(&i.to_string())], "{line}");
        }
        let lines = run(
            &t.store,
            concat!(
                r#"{"id":1,"method":"tools/call","params":null}"#,
                "\n",
                r#"{"id":2,"method":"tools/call","params":{"name":"tarot_enable"}}"#,
                "\n",
                r#"{"id":3,"method":"tools/call","params":{"name":"../../bin/sh","arguments":null}}"#,
                "\n",
                r#"{"id":[1,{"a":null}],"method":"resources/list"}"#,
                "\n",
                r#"{"id":12345678901234567890,"method":""}"#,
                "\n",
            )
            .as_bytes(),
        );
        assert_eq!(
            lines,
            [
                r#"{"error":{"code":-32602,"message":"unknown tool: "},"id":1,"jsonrpc":"2.0"}"#,
                r#"{"error":{"code":-32602,"message":"unknown tool: tarot_enable"},"id":2,"jsonrpc":"2.0"}"#,
                r#"{"error":{"code":-32602,"message":"unknown tool: ../../bin/sh"},"id":3,"jsonrpc":"2.0"}"#,
                r#"{"error":{"code":-32601,"message":"method not found: resources/list"},"id":[1,{"a":null}],"jsonrpc":"2.0"}"#,
                r#"{"error":{"code":-32601,"message":"method not found: "},"id":12345678901234567890,"jsonrpc":"2.0"}"#,
            ]
        );
        assert!(!t.store.state.exists());
    }

    #[test]
    fn a_line_too_long_is_skipped_and_the_next_one_answered() {
        let t = Scratch::new("mcp-long");
        let mut input = format!(
            r#"{{"id":1,"method":"tools/call","params":{{"name":"tarot_begin","arguments":{{"spread":"free","question":"{}"}}}}}}"#,
            "x".repeat(MAX_LINE_BYTES)
        )
        .into_bytes();
        input.extend_from_slice(b"\n{\"id\":2,\"method\":\"ping\"}\n");
        let lines = run(&t.store, &input);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("-32700") && lines[1] == r#"{"id":2,"jsonrpc":"2.0","result":{}}"#, "{lines:?}");
        assert!(!Reading::load(&t.store).active, "the long request did not run");
        // a line of exactly the bound is read; a last line without a line end is answered too
        let pad = MAX_LINE_BYTES - r#"{"id":3,"method":"ping","x":""}"#.len() - 1;
        let exact = format!(r#"{{"id":3,"method":"ping","x":"{}"}}"#, "y".repeat(pad));
        assert_eq!(exact.len() + 1, MAX_LINE_BYTES);
        assert_eq!(run(&t.store, format!("{exact}\n{{\"id\":4,\"method\":\"ping\"}}").as_bytes()).len(), 2);
        // a long line with no end at all
        assert_eq!(run(&t.store, "z".repeat(MAX_LINE_BYTES + 5000).as_bytes()).len(), 1);
    }

    #[test]
    fn a_tool_error_is_an_answer_not_a_protocol_error() {
        let t = Scratch::new("mcp-tool-error");
        let lines = run(
            &t.store,
            br#"{"id":1,"method":"tools/call","params":{"name":"tarot_answer","arguments":{"answer":"x","result":"right"}}}"#,
        );
        assert!(lines[0].contains(r#""isError":false"#) && lines[0].contains("No quiz question is waiting"), "{}", lines[0]);
        // the state folder's place is taken by a file
        let u = Scratch::new("mcp-tool-error-file");
        std::fs::create_dir_all(u.root()).unwrap();
        std::fs::write(&u.store.state, "x").unwrap();
        let lines = run(&u.store, br#"{"id":2,"method":"tools/call","params":{"name":"tarot_begin","arguments":{"spread":"free"}}}"#);
        assert!(lines[0].contains(r#""isError":true"#) && lines[0].contains("Could not keep the reading"), "{}", lines[0]);
    }
}
