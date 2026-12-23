//! The Streamer reads each piece of a reply once, however long the reply goes on without a sentence's end. It read
//! everything after the last sentence again with every piece: 40 KB of it, a character at a time as the program feeds it,
//! took 51 s in a release build. What it says, and at which piece, is what it was: `ReadAgain` is the reading of before, kept to compare
//! with on made-up replies cut at random places.

use sarina_voice::ask::{clean_sentence, unmark, Streamer, SPOKEN_WORDS};
use sarina_voice::rx;
use std::time::{Duration, Instant};

/// xorshift64*: the same numbers on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

/// What is said of a reply, worked out with every piece from everything after the last finished sentence.
#[derive(Default)]
struct ReadAgain {
    raw: String,
    pos: usize,
    words: usize,
    full: bool,
}

impl ReadAgain {
    fn feed(&mut self, piece: &str, fin: bool) -> Vec<String> {
        self.raw.push_str(piece);
        let (seen, ends) = without_blocks(&self.raw[self.pos..]);
        let seen = &seen[..rx::open_tag(&seen).unwrap_or(seen.len())];
        let (text, from) = unmark(seen, self.pos == 0, fin);
        let mut parts = rx::split_sentences_not_numbers(&text);
        if !fin {
            // the last one is still being written
            parts.pop();
        }
        let (mut said, mut used) = (Vec::new(), 0);
        for p in parts.into_iter().filter(|p| !sarina_voice::py::strip(p).is_empty()) {
            used = ends[from[p.as_ptr() as usize - text.as_ptr() as usize + p.len()]];
            said.extend(self.say(p));
        }
        self.pos = if fin { self.raw.len() } else { self.pos + used };
        said
    }

    fn say(&mut self, sentence: &str) -> Option<String> {
        let sentence = clean_sentence(sentence);
        // nothing but a long row of dots or the like is not said first
        let empty = self.words == 0 && sentence.chars().count() > 12 && !sentence.chars().any(rx::is_py_word);
        if self.full || sentence.is_empty() || empty {
            return None;
        }
        let n = sarina_voice::py::split_ws(&sentence).len();
        self.full = self.words > 0 && self.words + n > SPOKEN_WORDS;
        self.words += n;
        (!self.full).then_some(sentence)
    }
}

/// `text` without its closed `<name>...</name>` blocks, and where in it each byte of the result ends.
fn without_blocks(text: &str) -> (String, Vec<usize>) {
    let (mut out, mut ends, mut at) = (String::new(), vec![0], 0);
    while let Some(c) = text[at..].chars().next() {
        if let Some(n) = block(&text[at..]) {
            at += n;
            continue;
        }
        at += c.len_utf8();
        out.push(c);
        ends.resize(out.len() + 1, at);
    }
    (out, ends)
}

/// The length of the block `text` starts with, if it starts with one that is closed.
fn block(text: &str) -> Option<usize> {
    let name = tag(text)?;
    let (mut depth, mut at) = (1, name.len() + 2);
    while let Some(f) = text[at..].find('<') {
        at += f;
        if tag(&text[at..]).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            depth += 1;
        } else if text[at..].strip_prefix("</").and_then(|r| r.split_once('>')).is_some_and(|(n, _)| n.eq_ignore_ascii_case(name)) {
            depth -= 1;
            if depth == 0 {
                return Some(at + name.len() + 3);
            }
        }
        at += 1;
    }
    None
}

/// The name of the tag `text` starts with.
fn tag(text: &str) -> Option<&str> {
    let (name, _) = text.strip_prefix('<')?.split_once('>')?;
    (!name.is_empty() && name.chars().all(rx::is_py_word)).then_some(name)
}

/// A made-up reply: words and ends of sentences, with the marks, lists, tables, links, numbers, blocks and line breaks
/// that change where a sentence ends.
fn reply(rng: &mut Rng) -> String {
    const PLAIN: &[&str] = &["a", "word", "é", "²", "3", "12", "0.5", "x_y", ":", ",", "-", " ", " ", " ", " ", "\n", "."];
    const ENDS: &[&str] = &[". ", ".", "? ", "!", "...", " 1. ", " 12. ", " 100. ", "a. ", "x.\n", "é! "];
    const MARKS: &[&str] =
        &["*", "*", "**", "_", "_", "__", "`", "[", "![", "](/u)", "](/u) ", "]", "(", ")", "*a", "a*", "_b", "b_", ".*", "*."];
    const LINES: &[&str] = &[
        "\n", "\n\n", "\n- ", "\n* ", "\n1. ", "\n2) ", "\n# ", "\n---\n", "\n| ", " | ", "|", "|---|", ":\n", "- ", "1. ", "| ", "#",
        "\t", "\r", "\u{b}",
    ];
    const TAGS: &[&str] = &["<b>", "</b>", "<b>a. b</b>", "<think>", "</think>", "<", ">", "</", "<b", "<é>", "</é>"];
    // most replies hold a few kinds of these, so that each kind meets each other one and plain text alone is common too
    let kinds: Vec<&[&str]> = [ENDS, MARKS, LINES, TAGS].into_iter().filter(|_| rng.below(2) == 0).collect();
    let mut out = String::new();
    for _ in 0..1 + rng.below(30) {
        let kind = kinds.get(rng.below(2 * kinds.len() + 1)).copied().unwrap_or(PLAIN);
        out.push_str(kind[rng.below(kind.len())]);
    }
    out
}

/// `text` in pieces of one to `most` characters.
fn pieces<'a>(rng: &mut Rng, text: &'a str, most: usize) -> Vec<&'a str> {
    let mut rest = text;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let n = rest.char_indices().nth(1 + rng.below(most)).map_or(rest.len(), |(i, _)| i);
        let (piece, after) = rest.split_at(n);
        out.push(piece);
        rest = after;
    }
    out
}

/// Feeds the pieces to both: the same must be said at each. How many sentences came before the reply's end.
fn same(cut: &[&str]) -> usize {
    let (mut st, mut again) = (Streamer::new("", false), ReadAgain::default());
    let mut said = 0;
    for (i, p) in cut.iter().enumerate() {
        let (got, want) = (st.feed(p, false), again.feed(p, false));
        assert_eq!(got, want, "at piece {i} of {cut:?}");
        said += got.len();
    }
    assert_eq!(st.finish(), again.feed("", true), "at the end of {cut:?}");
    said
}

#[test]
fn the_same_sentences_come_at_the_same_piece_as_from_reading_everything_again() {
    let mut rng = Rng(0x5A12_1A25_0000_0223);
    let mut said = 0;
    for _ in 0..2_000 {
        let reply = reply(&mut rng);
        said += [1, 2, 9, 60].map(|most| same(&pieces(&mut rng, &reply, most))).iter().sum::<usize>();
    }
    assert!(said > 8_000, "only {said} sentences were said before a reply's end");
}

#[test]
fn what_comes_later_may_end_a_sentence_too() {
    // the next word of a table's cell, also behind marks that are not said
    same(&["| a.", " ", "b"]);
    same(&["| a. ", "**", "\u{a0}", "b"]);
    same(&["| a. **", "b"]);
    same(&["|[a. ](/u)", "b"]);
    // a mark that is paired after the space, or no longer when another character follows it
    same(&["a.[ b", "](/u)", " c"]);
    same(&["_a.*_ b", "*", " c"]);
    same(&["a *1. b*", "c"]);
    // a link's text that is behind a mark which may still open, and one across a line break that is not "\n"
    same(&["a.* b![", " c _d", "*e.](/u)", "__", " ", "f"]);
    same(&["[- a\u{b}b", "](/u)", " c"]);
    // a list's marker behind a block that a line starts with
    same(&["a. \n <b", ">c</b>- d", "\n", "e"]);
}

#[test]
fn a_reply_without_a_sentence_end_is_read_in_time() {
    // each of them is 40 KB in which no sentence ends, as a model that repeats itself may write it. In a release build
    // the first took 51 s
    let bound = Duration::from_secs(if cfg!(debug_assertions) { 10 } else { 1 });
    for part in [
        "word ",
        "a",
        " ",
        "\n",
        "a_b = c[d](e) * f; ",
        "let a_b = c[d](e) * f;\n",
        "- part:\n",
        "1. ",
        "**1.** ",
        "version 2. ",
        "note.* ",
        "note.[ ",
        "*a _b [c ",
        "a* b_ ",
        "| ... ",
        "|---",
        "a < b ",
        "<b>x</b> ",
        "<b>",
    ] {
        let text = part.repeat(40 * 1024 / part.len() + 1);
        let mut st = Streamer::new("", false);
        let start = Instant::now();
        for (i, c) in text.char_indices() {
            assert_eq!(st.feed(&text[i..i + c.len_utf8()], false), [""; 0], "{part:?}, at byte {i}");
        }
        st.finish();
        let took = start.elapsed();
        assert!(took < bound, "40 KB of {part:?} took {took:?}");
    }
}
