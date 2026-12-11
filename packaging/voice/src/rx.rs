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

/// re.split(r"(?<=[.!?])\s+", text): split at each run of whitespace that follows ".", "!" or "?".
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
        if m.start() > 0 && splits(&text[..m.start()]) {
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

/// A reply without its <tag>...</tag> blocks (a think block): the Python's re.sub(r"<(\w+)>.*?</\1>", "", text, flags=re.S),
/// with two differences on purpose, so that hidden reasoning stays hidden: a block that opens its own tag again inside
/// itself ends at the close that matches the outer one (the Python ended it at the first close, and what followed was
/// treated as the answer), and a close in another casing (`<Think>` ... `</think>`) ends its block.
///
/// With it, where each part of the result comes from: `ends[k]` is the offset in `text` just after the first `k`
/// bytes of the result (`k` at a character boundary), before any block that follows them. The streamer moves through the
/// reply by these offsets, never by searching the reply for a sentence again: the same words can stand inside a block.
pub fn strip_tag_blocks_map(text: &str) -> (String, Vec<usize>) {
    strip(text, false)
}

/// The reply without its blocks, for a reply that is complete. A `</think>` (in any casing) outside every block, with no tag left
/// open before it, closes a block that was never opened: a model whose chat template opens the think block itself sends
/// its reasoning without the opening tag. What stands before that close is reasoning and is not in the result (the core
/// reads a whole reply the same way, llm/normalize.rs). After a tag that is still open the close is left alone: the
/// callers drop what follows an open tag.
pub fn strip_tag_blocks_whole(text: &str) -> String {
    strip(text, true).0
}

fn strip(text: &str, unopened_close: bool) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut ends = Vec::with_capacity(text.len() + 1);
    ends.push(0);
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = tag_block_at(text, i) {
            i = end;
            continue;
        }
        if unopened_close && closes(&text[i..], REASONING) && open_tag(&out).is_none() {
            i += REASONING.len() + 3;
            out.clear();
            ends.clear();
            ends.push(i);
            continue;
        }
        let c = text[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
        ends.extend(std::iter::repeat_n(i, c.len_utf8()));
    }
    (out, ends)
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

/// A block that is open in a reply still arriving, read as far as the reply goes, so that each new piece is read once: by
/// [`OpenBlock::closed`], which tells what [`strip_tag_blocks_map`] would of the whole reply so far.
pub struct OpenBlock {
    name: String,
    depth: usize,
    next: usize,
}

impl OpenBlock {
    /// The block whose tag opens at `i` of `text`, when it is not closed in `text`; None when no tag opens there, or it is
    /// closed.
    pub fn at(text: &str, i: usize) -> Option<OpenBlock> {
        let name = open_name(&text[i..])?;
        match scan_block(text, name, 1, i + name.len() + 2, true) {
            Ok(_) => None,
            Err((depth, next)) => Some(OpenBlock { name: name.to_string(), depth, next }),
        }
    }

    /// Whether the block is closed in `text`: the text it was found in, with more appended since.
    pub fn closed(&mut self, text: &str) -> bool {
        match scan_block(text, &self.name, self.depth, self.next, true) {
            Ok(_) => true,
            Err((depth, next)) => {
                (self.depth, self.next) = (depth, next);
                false
            }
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
