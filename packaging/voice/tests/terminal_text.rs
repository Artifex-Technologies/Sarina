//! What the programs print of a model's answer is shown on a terminal, never obeyed by it, as in the core's `sarina`
//! (rust/sarina/src/cli/screen.rs); into a pipe every byte goes as it came. (A typed question's answer is printed by
//! `sarina chat` itself.)

mod support;

use support::terminal::on_a_terminal;
use support::{quoted, World};

/// An answer that conceals what is printed after it, fills the clipboard, clears the screen (a C1 sequence) and reverses
/// the text.
const ANSWER: &str = "It is\u{1b}[8m sealed\u{1b}]52;c;aGk=\u{7} now.\u{9b}2J Ask\u{202e} a plumber.";
const SHOWN: &str = "It is\\x1b[8m sealed\\x1b]52;c;aGk=\\x07 now.\\x9b2J Ask\\u{202e} a plumber.";

#[test]
fn a_spoken_answer_is_shown_on_a_terminal_and_goes_into_a_pipe_as_it_came() {
    let w = World::new("terminal");
    w.sarina(&format!("route) printf 'chat\\n' ;;\nchat) printf '%s\\n' {} ;;", quoted(ANSWER)));
    let said = ["--voice", "Is the valve sealed?"];
    // sentence by sentence as it comes, and whole
    for stream in ["1", "0"] {
        let env = [("LABYRINTH_VOICE_STREAM", stream)];
        assert_eq!(w.ask(&said, &env), (0, format!("{ANSWER}\n")), "stream {stream}");
        assert_eq!(on_a_terminal(w.command("ask-sarina", &said, &env)), (format!("{SHOWN}\n"), Some(0)), "stream {stream}");
    }
}
