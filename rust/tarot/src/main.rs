//! Go: `main.go`: the `sarina-tarot` program: tarot readings and lessons for Sarina, on this computer only.
//!
//! ```text
//! sarina-tarot                 the MCP server on stdin/stdout (Sarina runs it)
//! sarina-tarot status          the reading in progress and the learning progress
//! sarina-tarot card WORDS      which card some words name (to check the spoken-name parser)
//! sarina-tarot voice-prefetch  what was said, on stdin (or after `--`): the plain tarot step it asks for, as one JSON line
//! sarina-tarot begin SPREAD    start the reading for a spread picked on the menu (the tarot window runs this)
//! sarina-tarot show            open the tarot window
//! ```
//!
//! The Go program's `enable`, `disable` and `fetch-cards` are gone on purpose: the add-on file under `addons/tarot` is
//! what makes the program known to Sarina, and this program has no network code.

use sarina_tarot::learn::Progress;
use sarina_tarot::menu::begin_command;
use sarina_tarot::parse::parse_card;
use sarina_tarot::prefetch::{voice_prefetch, SAID_MAX};
use sarina_tarot::store::Store;
use sarina_tarot::tools::tool_state;
use sarina_tarot::view::tool_show;
use std::io::{Read, Write};
use std::process::ExitCode;

const USAGE: &str = "usage: sarina-tarot [serve | status | card WORDS | voice-prefetch [-- WORDS] | begin SPREAD | show]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map_or("serve", String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    if !["serve", "status", "card", "voice-prefetch", "begin", "show"].contains(&command) {
        return usage(USAGE);
    }
    if command == "card" {
        let p = parse_card(&rest.join(" "));
        return print(&match p.card {
            Some(c) => c.title(p.reversed),
            None => format!("? {}: {}", p.problem, p.candidates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")),
        });
    }
    let st = match Store::from_env() {
        Ok(st) => st,
        Err(e) => return failure(&e),
    };
    match command {
        "serve" => match sarina_tarot::mcp::serve(&st, std::io::stdin().lock(), std::io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => failure(&e.to_string()),
        },
        "status" => print(&format!("{}\n{}", tool_state(&st).0, Progress::load(&st).summary().join("\n"))),
        "voice-prefetch" => {
            let Some(said) = said(rest) else { return usage(USAGE) };
            // anything the prefetch did not act on prints nothing, and Sarina handles the turn as usual
            match voice_prefetch(&st, &said) {
                Some(ran) => print(&ran.to_json()),
                None => ExitCode::SUCCESS,
            }
        }
        "begin" => match begin_command(&st, rest) {
            Ok(out) => print(&out),
            Err(usage_line) => usage(&usage_line),
        },
        _ => {
            // it may write the view file (a stale order to close): as the one writer, like a tool call
            let _one_writer = st.lock();
            let shown = tool_show(&st).0;
            print(shown.split("\nNEXT STEP").next().unwrap_or_default())
        }
    }
}

/// One answer on standard output, with a line end. Output that cannot be written (the reader went away, the disk is
/// full) is a failure said on standard error, not a stop of the program.
fn print(text: &str) -> ExitCode {
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{text}").and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => failure(&format!("cannot write the answer: {e}")),
    }
}

/// What was said: the words after `--`, or with no arguments what standard input holds. None for any other arguments.
/// Input that is longer than a plain request, or is not text, is "" (nothing is done for it).
fn said(rest: &[String]) -> Option<String> {
    match rest {
        [] => {
            // read a little past what is acted on, so input that is too long is seen to be too long
            let most = 4 * SAID_MAX;
            let mut buf = Vec::new();
            let read = std::io::stdin().lock().take(most as u64 + 1).read_to_end(&mut buf);
            Some(read.ok().filter(|n| *n <= most).and_then(|_| String::from_utf8(buf).ok()).unwrap_or_default())
        }
        [dashes, words @ ..] if dashes == "--" => Some(words.join(" ")),
        _ => None,
    }
}

fn usage(line: &str) -> ExitCode {
    eprintln!("{line}");
    ExitCode::from(2)
}

fn failure(why: &str) -> ExitCode {
    eprintln!("sarina-tarot: {why}");
    ExitCode::FAILURE
}
