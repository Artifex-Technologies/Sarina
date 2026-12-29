//! Regular expressions with Python's meaning. The patterns are written with these spellings of Python's classes, because the
//! regex crate's \s and \w are not quite Python's: Python's \s also matches the separators \x1c-\x1f (one of which marks a
//! withdrawn draft), and Python's \w is a letter, a number or "_" (no combining marks).
//!
//! Python's look-behinds and back-references (the regex crate has neither) are done by hand below.

use regex::Regex;
use std::sync::LazyLock;

/// Python's \s
#[macro_export]
macro_rules! S {
    () => {
        r"[\s\x1c-\x1f]"
    };
}

/// A compiled pattern, made on first use.
#[macro_export]
macro_rules! rx {
    ($name:ident, $pat:expr) => {
        static $name: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new($pat).unwrap());
    };
}

static ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").unwrap());
static RUST_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\w$").unwrap());

/// The text as the regex crate must see it for a case-insensitive pattern with \b to match where Python's re matched:
/// - "ı" and "İ" become "i" (Python's re.IGNORECASE matches both to i; the regex crate's case folding does not);
/// - a character Python counts as a word character and the regex crate does not (a number like "²") becomes "中";
/// - one the regex crate counts and Python does not (a combining mark, U+FE0F, the joiner U+200D, "‿") becomes "·".
///
/// One character for one, so a position found in the result is the same character's position in the text. The patterns
/// this is used for name only ASCII letters, spaces and punctuation, so the stand-ins never match anything themselves.
pub fn pyb(s: &str) -> std::borrow::Cow<'_, str> {
    if s.is_ascii() {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        if c == 'ı' || c == 'İ' {
            out.push('i');
            continue;
        }
        let mut b = [0u8; 4];
        let py = c == '_' || ALNUM.is_match(c.encode_utf8(&mut b));
        let rs = RUST_WORD.is_match(c.encode_utf8(&mut b));
        out.push(match (py, rs) {
            (true, false) => '中',
            (false, true) => '·',
            _ => c,
        });
    }
    std::borrow::Cow::Owned(out)
}
static UNPRINTABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{C}\p{Z}]$").unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(S!(), "+")).unwrap());

pub fn is_py_alnum(c: char) -> bool {
    let mut b = [0u8; 4];
    ALNUM.is_match(c.encode_utf8(&mut b))
}

/// Python's \w for one character.
pub fn is_py_word(c: char) -> bool {
    c == '_' || crate::py::is_alnum(c)
}

/// str.isprintable() for one character.
pub fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    let mut b = [0u8; 4];
    !UNPRINTABLE.is_match(c.encode_utf8(&mut b))
}

/// Words that are written with a full stop within a sentence, without it. Only such as hardly ever end one: "no" is an answer.
const SHORT: &[&str] = &[
    "approx", "ca", "capt", "cf", "dept", "dr", "etc", "inc", "jr", "lb", "lt", "ltd", "mr", "mrs", "ms", "mt", "oz", "prof", "sgt", "sr",
    "st", "tbsp", "tsp", "vs",
];

/// Whether the full stop `before` ends with belongs to its last word: "Dr.", "approx.", or single letters as in "e.g." and "p.m.".
/// (Where such a word does end a sentence, that one and the next are said as one, which nobody hears.)
pub fn is_short(before: &str) -> bool {
    let word = before.rsplit(crate::py::is_space).next().unwrap_or_default();
    let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    let Some(word) = word.strip_suffix('.') else { return false };
    let mut letters = word.split('.').map(|part| part.chars().count() == 1 && part.chars().all(char::is_alphabetic));
    (word.contains('.') && letters.all(|one| one)) || SHORT.contains(&word.to_lowercase().as_str())
}

/// re.split(r"(?<=[.!?])\s+", text): split at each run of whitespace that follows ".", "!" or "?". (The Python also split after "Dr.".)
pub fn split_sentences(text: &str) -> Vec<&str> {
    split_at_runs(text, |before| before.ends_with(['.', '!', '?']))
}

/// The streamer's split, r"(?<=[.!?])(?<!\s\d\.)(?<!\s\d\d\.)\s+": as above, but " 1." and " 12." (a list number) do not end a sentence.
pub fn split_sentences_not_numbers(text: &str) -> Vec<&str> {
    split_at_runs(text, |before| {
        if !before.ends_with(['.', '!', '?']) {
            return false;
        }
        let tail: Vec<char> = before.chars().rev().take(4).collect(); // last chars, newest first
        let ws = |c: char| crate::py::is_space(c);
        let digit = |c: char| c.is_ascii_digit() || (!c.is_ascii() && is_unicode_decimal(c));
        if tail.len() >= 3 && tail[0] == '.' && digit(tail[1]) && ws(tail[2]) {
            return false;
        }
        if tail.len() >= 4 && tail[0] == '.' && digit(tail[1]) && digit(tail[2]) && ws(tail[3]) {
            return false;
        }
        true
    })
}

fn split_at_runs(text: &str, splits: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for m in SPACES.find_iter(text) {
        let before = &text[..m.start()];
        // (a line's end is a sentence's, whatever it ends with)
        if m.start() > 0 && splits(before) && (m.as_str().contains(crate::ask::is_line_break) || !is_short(before)) {
            out.push(&text[start..m.start()]);
            start = m.end();
        }
    }
    out.push(&text[start..]);
    out
}

static DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d$").unwrap());

/// \d for a non-ASCII character (Unicode decimal digits).
pub fn is_unicode_decimal(c: char) -> bool {
    let mut b = [0u8; 4];
    DECIMAL.is_match(c.encode_utf8(&mut b))
}

/// The value of a non-ASCII decimal digit: digits come in runs of ten from a zero, so walk back to the start of the run.
pub fn unicode_digit_value(c: char) -> u32 {
    let mut start = c as u32;
    while start > 0 {
        match char::from_u32(start - 1) {
            Some(p) if is_unicode_decimal(p) => start -= 1,
            _ => break,
        }
    }
    (c as u32 - start) % 10
}

/// A complete reply without its <tag>...</tag> blocks (a think block): the Python's
/// re.sub(r"<(\w+)>.*?</\1>", "", text, flags=re.S), with two differences on purpose, so that hidden reasoning stays
/// hidden: a block that opens its own tag again inside itself ends at the close that matches the outer one (the Python
/// ended it at the first close, and what followed was treated as the answer), and a close in another casing (`<Think>` ...
/// `</think>`) ends its block.
///
/// A `</think>` (in any casing) outside every block, with no tag left open before it, closes a block that was never
/// opened: a model whose chat template opens the think block itself sends its reasoning without the opening tag. What
/// stands before that close is reasoning and is not in the result (the core reads a whole reply the same way,
/// llm/normalize.rs). After a tag that is still open the close is left alone: the callers drop what follows an open tag.
pub fn strip_tag_blocks_whole(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = tag_block_at(text, i) {
            i = end;
            continue;
        }
        if closes(&text[i..], REASONING) && open_tag(&out).is_none() {
            i += REASONING.len() + 3;
            out.clear();
            continue;
        }
        let c = text[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// The tag a model's hidden reasoning stands in.
const REASONING: &str = "think";

/// Whether `rest` starts with the close of `name` (`</name>`, the name in any ASCII casing).
fn closes(rest: &str, name: &str) -> bool {
    rest.strip_prefix("</").is_some_and(|r| {
        r.len() > name.len()
            && r.is_char_boundary(name.len())
            && r[..name.len()].eq_ignore_ascii_case(name)
            && r[name.len()..].starts_with('>')
    })
}

/// The name of the tag `rest` starts with (`<name>`, the name one or more of Python's \w), or None.
fn open_name(rest: &str) -> Option<&str> {
    let inner = rest.strip_prefix('<')?;
    let n: usize = inner.chars().take_while(|&c| is_py_word(c)).map(|c| c.len_utf8()).sum();
    (n > 0 && inner[n..].starts_with('>')).then(|| &inner[..n])
}

/// Where the block that opens at `i` ends (just after its close), or None: no tag opens there, or it is not closed (yet).
fn tag_block_at(text: &str, i: usize) -> Option<usize> {
    let name = open_name(&text[i..])?;
    scan_block(text, name, 1, i + name.len() + 2, false).ok()
}

/// The block of `name` read on from `j` with `depth` of its tags open: Ok(just after the close that ends it), or
/// Err((depth, where to read on)) when the text ends first. `partial`: the text is still arriving, so a `<` too near
/// its end to tell what it is (a close or the tag opened again, cut short) is left for the next look, which starts there.
fn scan_block(text: &str, name: &str, mut depth: usize, mut j: usize, partial: bool) -> Result<usize, (usize, usize)> {
    while let Some(f) = text[j..].find('<') {
        let at = j + f;
        if partial && at + name.len() + 3 > text.len() {
            return Err((depth, at));
        }
        let rest = &text[at..];
        if open_name(rest).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            depth += 1;
            j = at + name.len() + 2;
            continue;
        }
        if closes(rest, name) {
            depth -= 1;
            j = at + name.len() + 3;
            if depth == 0 {
                return Ok(j);
            }
            continue;
        }
        j = at + 1;
    }
    Err((depth, text.len()))
}

/// What stands outside the blocks (as in [`strip_tag_blocks_whole`]) of a reply that is still arriving, up to a tag that is
/// still open. Each piece is read once.
pub struct Outside {
    pub text: String,
    /// where each part of `text` comes from: `ends[k]` is the offset in the reply just after the first `k` bytes of it
    /// (`k` at a character boundary), before any block that follows them. The streamer moves through the reply by these
    /// offsets, never by searching the reply for a sentence again: the same words can stand inside a block
    pub ends: Vec<usize>,
    /// how far the reply has been read
    at: usize,
    after: After,
}

/// What follows the text that is outside every block so far.
enum After {
    /// more of it
    Text,
    /// the block of this tag, with so many of its tags open
    Block(String, usize),
    /// nothing: a block taken out joined what was around it to a tag, which no close ends
    Nothing,
}

impl Outside {
    /// The reply read from `at` on, a place outside every block.
    pub fn from(at: usize) -> Outside {
        Outside { text: String::new(), ends: vec![at], at, after: After::Text }
    }

    /// Reads on to the end of `reply` (the reply read so far, with more appended). How much of `text` is as it was before:
    /// what follows that place is new.
    pub fn read(&mut self, reply: &str) -> usize {
        let mut same = self.text.len();
        loop {
            match &mut self.after {
                After::Text => {}
                After::Block(name, depth) => match scan_block(reply, name, *depth, self.at, true) {
                    Ok(end) => (self.at, self.after) = (end, After::Text),
                    Err((open, next)) => {
                        (*depth, self.at) = (open, next);
                        return same;
                    }
                },
                After::Nothing => return same,
            }
            let Some(c) = reply[self.at..].chars().next() else { return same };
            self.at += c.len_utf8();
            self.text.push(c);
            self.ends.resize(self.text.len() + 1, self.at);
            if c != '>' {
                continue;
            }
            // the tag that ends here, if one does: its "<" is one byte, and so is its ">"
            let name = &self.text[..self.text.len() - 1];
            let name = &name[name.trim_end_matches(is_py_word).len()..];
            let open = self.text.len() - 1 - name.len();
            if name.is_empty() || !self.text[..open].ends_with('<') {
                continue;
            }
            let whole = self.at - self.ends[open] == name.len() + 1;
            self.after = if whole { After::Block(name.to_string(), 1) } else { After::Nothing };
            self.text.truncate(open - 1);
            self.ends.truncate(open);
            same = same.min(open - 1);
        }
    }
}

/// re.search(r"<(\w+)>", text).start()
pub fn open_tag(text: &str) -> Option<usize> {
    let mut i = 0;
    while let Some(f) = text[i..].find('<') {
        let at = i + f;
        if open_name(&text[at..]).is_some() {
            return Some(at);
        }
        i = at + 1;
    }
    None
}
