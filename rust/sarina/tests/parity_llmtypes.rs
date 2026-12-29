//! testdata/parity/llmtypes.json: go/llm's types: UsageFromProvider and Usage's JSON both ways, a tool call's arguments as
//! replayed, a tool definition's JSON, a wire message's JSON.

mod common;

use sarina::goany::Any;
use sarina::gojson;
use sarina::gotext::lossy;
use sarina::llm::types::{usage_from_provider, FunctionCall, Message, ToolCall, ToolSpec, Usage, WireToolCall};
use serde_json::{json, Value};

#[test]
fn llm_types_match_go() {
    let mut check = common::Check::new();
    let mut below = 0;
    for c in common::cases("llmtypes") {
        let input = &c["in"];
        match c["fn"].as_str().unwrap() {
            "doc" => {
                let doc = common::bytes(input);
                let (v, _) = gojson::unmarshal_any(&doc);
                let u = usage_from_provider(Some(&v));
                let back = Usage::from_json(&doc);
                let args = match &v {
                    Any::Object(m) => Some(m.clone()),
                    _ => None,
                };
                let call = ToolCall { arguments: args.clone(), ..ToolCall::default() };
                let spec = ToolSpec { name: "n<".into(), description: "d & é".into(), parameters: args };
                let spec = match spec.to_json() {
                    Ok(s) => common::text(s.as_bytes()),
                    Err(e) => json!(e.0),
                };
                let mut got = json!({
                    "provider": u.to_json(),
                    "unmarshal": back.to_json(),
                    "zero": u.is_zero(),
                    "sum": u.add(&back).total(),
                    "args": common::text(call.arguments_json().as_bytes()),
                    "spec": spec,
                });
                // on purpose (SAR-184): a count below zero is none, and one past the range is the most there can be
                let gos: Value = serde_json::from_str(c["out"]["provider"].as_str().unwrap()).unwrap();
                if gos.as_object().unwrap().values().any(|n| n.as_i64().unwrap() < 0) {
                    below += 1;
                    let ours: Value = serde_json::from_str(&u.to_json()).unwrap();
                    for (k, n) in gos.as_object().unwrap().iter().filter(|(k, _)| *k != "total_tokens") {
                        let (go, port) = (n.as_i64().unwrap(), ours[k].as_i64().unwrap());
                        assert!(port == go || go == i64::MIN && [0, i64::MAX].contains(&port) || go < 0 && port == 0, "{k} of {input}");
                    }
                    for k in ["provider", "zero", "sum"] {
                        got[k] = c["out"][k].clone();
                    }
                }
                check.eq(format!("doc {input}"), &got, &c["out"]);
            }
            "Message" => {
                let a = input.as_array().unwrap();
                let s = |i: usize| a[i].as_str().unwrap().to_owned();
                let calls = a[4]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| {
                        let c: Vec<String> = c.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect();
                        WireToolCall {
                            id: c[0].clone(),
                            kind: c[1].clone(),
                            function: FunctionCall { name: c[2].clone(), arguments: c[3].clone() },
                        }
                    })
                    .collect();
                let m = Message { role: s(0), content: s(1), name: s(2), tool_call_id: s(3), tool_calls: calls };
                check.eq(format!("Message {input}"), &json!(m.to_json(true)), &c["out"]);
            }
            "Wire" => {
                let a = input.as_array().unwrap();
                let args = match &a[2]["o"] {
                    Value::Object(m) if !m.is_empty() => {
                        Some(m.iter().map(|(k, v)| (k.clone(), Any::String(lossy(&common::bytes(&v["s"]))))).collect())
                    }
                    _ => None,
                };
                let call = ToolCall {
                    id: a[0].as_str().unwrap().into(),
                    name: a[1].as_str().unwrap().into(),
                    arguments: args,
                    ..ToolCall::default()
                };
                check.eq(format!("Wire {input}"), &json!(call.wire().to_json(true)), &c["out"]);
            }
            other => panic!("unknown fn {other}"),
        }
    }
    check.done("llmtypes");
    assert_eq!(below, 14, "the usage objects in which Go read a count below zero");
}

/// SAR-184: 1e21 tokens were the smallest number there is, so a backend stayed under every budget.
#[test]
fn a_count_of_tokens_is_never_below_zero() {
    for (count, want) in [
        ("1e21", i64::MAX),
        ("9223372036854775807", i64::MAX),
        ("-1e300", 0),
        ("-3", 0),
        ("-0.5", 0),
        ("7.9", 7),
        ("0", 0),
        ("\"1e21\"", i64::MAX),
        ("\"99999999999999999999\"", i64::MAX),
        ("\"-3\"", 0),
        ("\"NaN\"", 0),
        ("\" 12 \"", 12),
        ("true", 0),
        ("null", 0),
        ("[5]", 0),
    ] {
        let read = |doc: String| usage_from_provider(Some(&gojson::unmarshal_any(doc.as_bytes()).0));
        let u = read(format!(
            "{{\"prompt_tokens\":{count},\"completion_tokens\":{count},\"cache_creation_input_tokens\":{count},\
             \"completion_tokens_details\":{{\"reasoning_tokens\":{count}}},\"prompt_tokens_details\":{{\"cached_tokens\":{count}}}}}"
        ));
        let have = [u.input_tokens, u.output_tokens, u.cache_creation_input_tokens, u.cache_read_input_tokens, u.reasoning_tokens];
        assert_eq!(have, [want; 5], "{count}");
        assert!(u.add(&u).total() >= want, "{count}");
    }
}
