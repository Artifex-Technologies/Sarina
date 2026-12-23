//! What these programs and the helpers (packaging/helpers) print of somebody else's text: a model's answer, a saved
//! conversation, an error. A terminal obeys the control characters in it, so such a text could hide what is printed after
//! it, write over it, fill the clipboard or rename the window: there they are written out as text (`\x1b`), by the rule of
//! the core's `sarina` (rust/sarina/src/cli/screen.rs). Not in the Python. A pipe or a file gets every byte as it came.

use std::borrow::Cow;
use std::io::{self, IsTerminal, Write};

/// `text` and a line break on standard output or error, out at once.
pub fn say(to: &mut (impl Write + IsTerminal), text: &str) -> io::Result<()> {
    let line = if to.is_terminal() { shown(text) } else { text.into() };
    to.write_all(line.as_bytes())?;
    to.write_all(b"\n")?;
    to.flush()
}

/// Whether a terminal obeys the character instead of showing it: a control character other than a line break and a tab
/// (the C1 range too), or one that sets the direction of the text around it.
fn obeyed(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A line's text (without the line break after it) as a terminal is given it. A carriage return that ends a line stays.
fn shown(text: &str) -> Cow<'_, str> {
    if !text.contains(obeyed) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends_line = c == '\r' && chars.peek().is_none_or(|&next| next == '\n');
        match c as u32 {
            _ if ends_line || !obeyed(c) => out.push(c),
            u if u < 0x100 => out.push_str(&format!("\\x{u:02x}")),
            u => out.push_str(&format!("\\u{{{u:04x}}}")),
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_would_obey_is_written_out_and_the_rest_stays() {
        for (text, want) in [
            ("a\u{1b}[8mb\u{1b}]52;c;aGk=\u{7}", "a\\x1b[8mb\\x1b]52;c;aGk=\\x07"),
            ("\0\u{8}\u{b}\u{7f}\u{80}\u{9b}2J\u{9f}", "\\x00\\x08\\x0b\\x7f\\x80\\x9b2J\\x9f"),
            ("\u{202a}\u{202e}on\u{2066}\u{2069}", "\\u{202a}\\u{202e}on\\u{2066}\\u{2069}"),
            // a carriage return ends a line with the break that follows it, the caller's after the last one too
            ("one\r\ntwo\rover\r", "one\r\ntwo\\x0dover\r"),
            (
                "Zażółć\u{a0}\u{5e9}\u{200f}\t\u{1f468}\u{200d}\u{1f469}\n\\x1b",
                "Zażółć\u{a0}\u{5e9}\u{200f}\t\u{1f468}\u{200d}\u{1f469}\n\\x1b",
            ),
        ] {
            assert_eq!(shown(text), want, "{text:?}");
        }
    }
}
