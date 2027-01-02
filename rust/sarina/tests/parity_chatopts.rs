//! testdata/parity/chatopts.json: chat's and resume's flags (Go's `newOpts`) and `build` (the model and runtime
//! configuration, the allowlist) on a fresh run and on stored sessions, one's own and another account's; the usage on -h
//! and the parse errors. The access tier is the one Go read for the case.
//!
//! The ten cases with a stored session hold sarina-rs's answer, changed by hand from the one Go wrote (docs/RUST_PORT.md,
//! "A resumed session gets what a new chat gets now"): a session file grants nothing, whoever it belongs to, so the
//! cases' `foreign` input (Go's switch for another account's file) is not read any more.

mod common;

use sarina::cli::chatopts::ChatOpts;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Go's sentences that are worded anew, the longer ones first (one can be a part of another).
const WORDS: [(&str, &str); 34] = [
    (
        "add the claude_cli tier: hand a run to the local claude CLI when the local backend fails or is under resource pressure",
        "add the claude_cli tier: hand the task to the claude CLI when the local backend fails or your computer is low on resources",
    ),
    (
        "resume: allow a session file that belongs to another account (its history is then whatever that account wrote)",
        "resume: open a session file that belongs to another account (that account could have written anything into it)",
    ),
    (
        "compact with the heuristic digest only, never a summarising model call (env SARINA_LLM_COMPACTION=0)",
        "shorten history without asking the model for a summary (env SARINA_LLM_COMPACTION=0)",
    ),
    (
        "also load skills from <cwd>/.sarina/skills (off by default: a repository must not inject prompts)",
        "also load skills from <cwd>/.sarina/skills (off by default, because files in a project could then steer Sarina)",
    ),
    (
        "backend_error or resource_exhausted: which conditions may hand off (repeatable; default both)",
        "when to hand a task over: backend_error or resource_exhausted (repeatable; default both)",
    ),
    (
        "do not clear old bulky tool outputs as the context fills (env SARINA_CLEAR_TOOL_OUTPUTS=0)",
        "don't clear old, long tool output as the context fills up (env SARINA_CLEAR_TOOL_OUTPUTS=0)",
    ),
    (
        "also load MCP server definitions from files in <cwd> (off by default: they start programs)",
        "also load MCP server definitions from files in <cwd> (off by default, because they start programs)",
    ),
    (
        "do not review the session for memory proposals when an interactive conversation ends",
        "don't look for things worth remembering when a conversation ends",
    ),
    (
        "refresh session notes every N tool-using turns (default 6; env SARINA_NOTES_EVERY)",
        "update the session notes after every N turns that use tools (default 6; env SARINA_NOTES_EVERY)",
    ),
    (
        "do not ask the backend for its context window (env SARINA_CONTEXT_DISCOVERY=0)",
        "don't ask the backend for its context window (env SARINA_CONTEXT_DISCOVERY=0)",
    ),
    (
        "path of the claude executable (env CLAUDE_CODE_CLI_PATH; default claude)",
        "path of the claude program (env CLAUDE_CODE_CLI_PATH; default claude)",
    ),
    ("do not keep running session notes (env SARINA_SESSION_NOTES=0)", "don't keep notes during the session (env SARINA_SESSION_NOTES=0)"),
    ("API key (env OPENAI_API_KEY); never written to session files", "API key (env OPENAI_API_KEY); never saved in session files"),
    ("never move up a tier because of memory, CPU or GPU pressure", "never move up a tier because memory, the CPU, or the GPU is busy"),
    ("scratchpad root (default <cwd>/.port_sessions/scratchpad)", "where temporary files go (default <cwd>/.port_sessions/scratchpad)"),
    ("session directory (default <cwd>/.port_sessions/agent)", "where sessions are saved (default <cwd>/.port_sessions/agent)"),
    ("snip old bulky messages above this many tokens", "shorten old, long messages above this many tokens"),
    ("recent messages kept verbatim when compacting", "recent messages to keep word for word when history is summarized"),
    ("hold a conversation even if a prompt is given", "keep the conversation going even when a prompt is given"),
    ("stream the model's reply as it is produced", "show the reply while it's being written"),
    ("compact history above this many tokens", "summarize older history above this many tokens"),
    ("extra working directory (repeatable)", "another folder Sarina can work in (repeatable)"),
    ("permit destructive shell commands", "let Sarina run shell commands that could cause damage"),
    ("offer the model no tools at all", "give the model no tools at all"),
    ("ask for strict schema adherence", "ask the model to follow the schema strictly"),
    ("comma-separated tool allowlist", "the only tools the model can use, separated by commas"),
    ("model turns allowed per call", "model turns allowed for each message"),
    ("permit file-writing tools", "let Sarina change files"),
    ("skip CLAUDE.md discovery", "don't read CLAUDE.md files"),
    ("workspace directory", "the folder Sarina works in"),
    ("per-request timeout", "seconds to wait for each request"),
    ("permit shell tools", "let Sarina run shell commands"),
    ("cannot read schema file: ", "couldn't read the schema file: "),
    ("schema file is not a JSON object: ", "the schema file isn't a JSON object: "),
];

#[test]
fn chat_options_match_go() {
    let cases = common::cases("chatopts");
    let mut check = common::Check::new();
    let tmp = std::env::temp_dir().join(format!("sarina-parity-chatopts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("ws")).unwrap();
    let top = String::from_utf8(sarina::gopath::eval_symlinks(tmp.to_str().unwrap().as_bytes()).unwrap()).unwrap();
    std::fs::write(format!("{top}/schema.json"), r#"{"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"]}"#)
        .unwrap();
    std::fs::write(format!("{top}/array.json"), "[1,2]").unwrap();
    std::fs::write(format!("{top}/broken.json"), r#"{"a":"#).unwrap();
    std::env::set_current_dir(&top).unwrap();
    let hide = |s: &str| s.replace(&top, "$BASE");
    let unhide = |s: &str| s.replace("$BASE", &top);
    for c in &cases {
        let input = &c["in"];
        let env: HashMap<String, String> = input["env"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect())
            .unwrap_or_default();
        let getenv = move |k: &str| env.get(k).cloned().unwrap_or_default();
        let args: Vec<String> =
            input["args"].as_array().map(|a| a.iter().map(|x| unhide(x.as_str().unwrap())).collect()).unwrap_or_default();
        let mut o = ChatOpts::new("chat", &getenv);
        let mut stderr = Vec::new();
        let mut out = serde_json::Map::new();
        match sarina::flagx::parse(&mut o.fs, &args, &mut stderr) {
            Err(e) => {
                out.insert("parse_error".into(), json!(e));
            }
            Ok(positional) => {
                out.insert("positional".into(), if positional.is_empty() { Value::Null } else { json!(positional) });
                let stored_text = unhide(input["stored"].as_str().unwrap());
                let stored = if stored_text.is_empty() { None } else { Some(sarina::session::parse(stored_text.as_bytes()).unwrap()) };
                match o.build(&getenv, stored.as_ref(), input["tier"].as_i64().unwrap()) {
                    Err(e) => {
                        out.insert("error".into(), json!(hide(&e)));
                    }
                    Ok((m, rt, allow)) => {
                        out.insert("model".into(), common::text(hide(&m.to_json(true).unwrap_or_default()).as_bytes()));
                        out.insert("api_key".into(), json!(m.api_key));
                        out.insert("runtime".into(), common::text(hide(&rt.to_json(true).unwrap_or_default()).as_bytes()));
                        out.insert("allow".into(), allow.map_or(Value::Null, |a| json!(a)));
                        if let Some(eo) = o.escalation() {
                            out.insert(
                                "escalation".into(),
                                json!({"cli_path": eo.cli_path, "triggers": if eo.triggers.is_empty() { Value::Null } else { json!(eo.triggers) },
                                       "disable_resource_check": eo.disable_resource_check}),
                            );
                        }
                    }
                }
            }
        }
        out.insert("stderr".into(), common::text(hide(&String::from_utf8_lossy(&stderr)).as_bytes()));
        check.eq(c["fn"].as_str().unwrap(), &Value::Object(out), &common::reworded(&c["out"], &WORDS));
    }
    let _ = std::fs::remove_dir_all(&tmp);
    check.done("chatopts");
}
