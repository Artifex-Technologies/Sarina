//! Not in Go (SAR-150): what a command prints on a terminal. Much of it is somebody else's text: a model's answer, a
//! tool's name, the error a server wrote, a saved conversation, a file, an add-on. A terminal obeys the control
//! characters in it, so such a text could hide the question that waits for a yes (`ESC[8m` in front of it), write over
//! it, fill the clipboard or rename the window. No command prints one of its own, so [`Screen`] writes every one out as
//! text (`\x1b`), whatever printed it. All output passes [`Env::flush`](super::Env::flush), where this is done; what goes
//! into a pipe or a file is passed on byte for byte.

use std::io::{IsTerminal, Write};

use crate::gotext::written_out;

/// Whether a terminal obeys the character instead of showing it: a control character other than a line break and a tab
/// (the C1 range too: U+009B starts a sequence as `ESC [` does), or one that sets the direction of the text around it.
/// A carriage return is one unless it ends a line with the line break after it.
fn obeyed(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Standard output or standard error, where it is a terminal.
#[derive(Default)]
pub struct Screen {
    /// a carriage return was the last character, and is held back: a line break may follow it
    cr: bool,
}

/// The process's own standard output and standard error: a [`Screen`] for the one that is a terminal.
pub fn of_process() -> [Option<Screen>; 2] {
    [std::io::stdout().is_terminal(), std::io::stderr().is_terminal()].map(|terminal| terminal.then(Screen::default))
}

/// A line for standard error where no command's [`Env`](super::Env) is at hand.
pub fn error_line(line: &str) {
    let [_, screen] = of_process();
    let line = format!("{line}\n").into_bytes();
    let shown = screen.map(|mut s| s.show(&line)).unwrap_or(line);
    let _ = std::io::stderr().write_all(&shown);
}

impl Screen {
    /// What the terminal is given for `b`. A byte that belongs to no character is written out too: one of the C1 range
    /// alone is obeyed by a terminal that is not set to UTF-8.
    pub fn show(&mut self, b: &[u8]) -> Vec<u8> {
        let mut out = String::with_capacity(b.len() + 16);
        for part in b.utf8_chunks() {
            for c in part.valid().chars() {
                if std::mem::take(&mut self.cr) {
                    out.push_str(if c == '\n' { "\r" } else { "\\x0d" });
                }
                match c {
                    '\r' => self.cr = true,
                    c if obeyed(c) => out.push_str(&written_out(c)),
                    c => out.push(c),
                }
            }
            for &x in part.invalid() {
                if std::mem::take(&mut self.cr) {
                    out.push_str("\\x0d");
                }
                out.push_str(&written_out(x.into()));
            }
        }
        out.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(b: &[u8]) -> String {
        String::from_utf8(Screen::default().show(b)).unwrap()
    }

    #[test]
    fn what_a_terminal_would_obey_is_written_out_and_the_rest_stays() {
        for (text, want) in [
            // concealed, moved, cleared; the clipboard (OSC 52) and the title; C1's one-byte sequences; the bell, a backspace
            ("a\u{1b}[8mb\u{1b}[2J\u{1b}[1;1H", "a\\x1b[8mb\\x1b[2J\\x1b[1;1H"),
            ("\u{1b}]52;c;aGk=\u{7}\u{1b}]0;title\u{1b}\\", "\\x1b]52;c;aGk=\\x07\\x1b]0;title\\x1b\\"),
            ("\u{9b}8m\u{9d}0;x\u{9c}\u{80}\u{9f}\u{85}", "\\x9b8m\\x9d0;x\\x9c\\x80\\x9f\\x85"),
            ("\0\u{7}\u{8}\u{b}\u{c}\u{e}\u{1f}\u{7f}", "\\x00\\x07\\x08\\x0b\\x0c\\x0e\\x1f\\x7f"),
            // a carriage return that ends no line
            ("Send it?\rGone    \r\r\n", "Send it?\\x0dGone    \\x0d\r\n"),
            // the direction reversed, embedded and isolated
            (
                "\u{202e}on\u{202c} \u{202a}\u{202b}\u{202d}\u{2066}\u{2067}\u{2068}\u{2069}",
                "\\u{202e}on\\u{202c} \\u{202a}\\u{202b}\\u{202d}\\u{2066}\\u{2067}\\u{2068}\\u{2069}",
            ),
            // text: line breaks, tabs, backslashes of its own, other alphabets, a family and a flag in several characters
            ("one\r\ntwo\n\tthree \\x1b \\n", "one\r\ntwo\n\tthree \\x1b \\n"),
            (
                "Zażółć \u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{200f} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{2764}\u{fe0f}\u{a0}\u{ad}",
                "Zażółć \u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{200f} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{2764}\u{fe0f}\u{a0}\u{ad}",
            ),
            ("", ""),
        ] {
            assert_eq!(shown(text.as_bytes()), want, "{text:?}");
        }
        // bytes that are no UTF-8: a one-byte CSI, a Latin-1 name, a character cut short
        assert_eq!(shown(b"\x9b8m caf\xe9 \xe2\x82"), "\\x9b8m caf\\xe9 \\xe2\\x82");
    }

    #[test]
    fn a_line_end_of_two_characters_may_come_in_two_parts() {
        let mut s = Screen::default();
        let mut say = |b: &[u8]| String::from_utf8(s.show(b)).unwrap();
        assert_eq!(say(b"one\r"), "one");
        assert_eq!(say(b""), "");
        assert_eq!(say(b"\ntwo\r"), "\r\ntwo");
        assert_eq!(say(b"three\r"), "\\x0dthree");
        assert_eq!(say(b"\xff\r"), "\\x0d\\xff");
        assert_eq!(say(b"\r\n"), "\\x0d\r\n");
    }
}
