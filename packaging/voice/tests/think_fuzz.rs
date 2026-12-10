//! Hidden reasoning is never spoken, tried with generated replies (tests/think.rs holds the cases written by hand).
//!
//! Each reply is built from parts the generator labels: answer text, and blocks (`<name>` ... `</name>`) whose words stand
//! nowhere else. A block may be nested in itself, closed in another casing, named in another script, and hold quoted
//! sentences of the answer, other tags (closed, unclosed, stray closes), lone `<` and `>`, characters of several bytes,
//! and, in a block that reasoning is written in, the mark of a withdrawn draft. The reply then arrives whole, a character at a time, in random pieces, and as
//! bytes cut anywhere. Whatever the way: no word of a block is spoken, and what is spoken is exactly what the answer
//! text alone would have been. The numbers come from a fixed seed, so a failure can be run again. A reply that is not
//! streamed may also begin inside a think block, with only its close.

use sarina_voice::ask::{outside_blocks, StreamDecoder, Streamer};

/// xorshift64*: the same numbers on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 33) as usize % n
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// A part of a reply: text of the answer, or hidden (a block).
enum Part {
    Answer(String),
    Hidden(String),
}

const NAMES: &[&str] =
    &["think", "think", "think", "THINK", "Think", "thinking", "reasoning", "thought", "reflection", "b", "x1", "a_b", "думать", "思考"];
/// The names among them that reasoning is written in.
const REASONING: &[&str] = &["think", "thinking", "reasoning", "thought", "reflection"];
const GAPS: &[&str] = &[" ", " ", "\n", "\n\n", "  "];
/// The core's mark between a draft it withdrew and the next one; inside a reasoning block it is the block's text.
const WITHDRAWN: &str = "\n[\u{1e}draft withdrawn\u{1e}]\n";

/// The name in another ASCII casing.
fn recased(rng: &mut Rng, name: &str) -> String {
    name.chars().map(|c| if rng.chance(50) { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }).collect()
}

/// A word only a block holds.
fn hidden_word(rng: &mut Rng) -> String {
    format!("hid{}z", rng.below(1000))
}

/// What stands inside a block named `name`: nothing here closes it or leaves it open.
fn inside(rng: &mut Rng, name: &str, answer: &[String], depth: usize) -> String {
    let mut out = String::new();
    for _ in 0..rng.below(7) {
        match rng.below(13) {
            0..=2 => out.push_str(&format!("{} {}.", hidden_word(rng), hidden_word(rng))),
            3 if !answer.is_empty() => out.push_str(&answer[rng.below(answer.len())]),
            4 if depth < 2 => {
                // the block's own tag again, closed: the outer block ends at its own close
                let body = inside(rng, name, answer, depth + 1);
                out.push_str(&format!("<{}>{}</{}>", recased(rng, name), body, recased(rng, name)));
            }
            5 => out.push_str(&format!("<i>{}</i>", hidden_word(rng))),
            6 => {
                // the mark stands in reasoning blocks only: behind any other open tag it starts a new draft
                let stray = rng.pick(&["<i>", "</i>", "<br>", "</b2>", "<думать2>", "`<code>`", WITHDRAWN, WITHDRAWN]);
                out.push_str(if stray == WITHDRAWN && !REASONING.iter().any(|r| r.eq_ignore_ascii_case(name)) { "<br>" } else { stray });
            }
            7 => out.push_str(rng.pick(&["<", ">", "</", "<>", "a < b", "< think>", "<think", "</think", "<think >", "</ think>"])),
            8 => out.push_str(&format!("</{name}s> <{name}s> </{name}")),
            9 => out.push_str(&format!("é☕ İ {}!", hidden_word(rng))),
            10 => out.push_str(&format!("{}? ", hidden_word(rng))),
            _ => out.push_str(&hidden_word(rng)),
        }
        out.push_str(rng.pick(GAPS));
    }
    out
}

fn block(rng: &mut Rng, answer: &[String]) -> Part {
    let name = rng.pick(NAMES);
    let body = inside(rng, name, answer, 0);
    Part::Hidden(format!("<{}>{}</{}>", name, body, recased(rng, name)))
}

/// A reply: one to five sentences of the answer, with blocks before, between, inside and after them. `may_begin_inside`:
/// some replies begin inside a think block.
fn reply(rng: &mut Rng, may_begin_inside: bool) -> Vec<Part> {
    let mut n = 0;
    let mut word = |rng: &mut Rng| {
        n += 1;
        if rng.chance(10) {
            format!("café{n}k")
        } else {
            format!("ans{n}k")
        }
    };
    let sentences: Vec<Vec<String>> = (0..1 + rng.below(5)).map(|_| (0..1 + rng.below(5)).map(|_| word(rng)).collect()).collect();
    let whole: Vec<String> = sentences.iter().map(|s| format!("{}.", s.join(" "))).collect();
    let mut parts = Vec::new();
    if may_begin_inside && rng.chance(15) {
        // the chat template opened the block: reasoning without its opening tag
        let words = format!("{} {}, {}", hidden_word(rng), hidden_word(rng), hidden_word(rng));
        parts.push(Part::Hidden(format!("{words}</{}>", recased(rng, "think"))));
    }
    if rng.chance(70) {
        parts.push(block(rng, &whole));
        if rng.chance(70) {
            parts.push(Part::Answer(rng.pick(GAPS).to_string()));
        }
    }
    for s in &sentences {
        for (i, w) in s.iter().enumerate() {
            let last = i + 1 == s.len();
            parts.push(Part::Answer(format!("{w}{}", if last { rng.pick(&[".", "!", "?"]) } else { " " })));
            if !last && rng.chance(8) {
                parts.push(block(rng, &whole));
            }
        }
        if rng.chance(25) {
            parts.push(block(rng, &whole));
        }
        parts.push(Part::Answer(rng.pick(GAPS).to_string()));
        if rng.chance(15) {
            parts.push(block(rng, &whole));
        }
    }
    parts
}

fn raw(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| match p {
            Part::Answer(t) | Part::Hidden(t) => t.as_str(),
        })
        .collect()
}

fn answer_only(parts: &[Part]) -> String {
    parts.iter().filter_map(|p| if let Part::Answer(t) = p { Some(t.as_str()) } else { None }).collect()
}

/// What the Streamer speaks of a reply that arrives in these pieces.
fn spoken(pieces: &[&str]) -> Vec<String> {
    let mut st = Streamer::new("", false);
    let mut out = Vec::new();
    for p in pieces {
        out.extend(st.feed(p, false));
    }
    out.extend(st.finish());
    assert_eq!(st.text(), out.join("\n"), "what is kept is what was spoken");
    out
}

/// As the program reads it: bytes cut at `cuts`, decoded as they arrive, fed a character at a time.
fn spoken_bytes(bytes: &[u8], cuts: &[usize]) -> Vec<String> {
    let mut dec = StreamDecoder::new();
    let mut st = Streamer::new("", false);
    let mut out = Vec::new();
    let mut from = 0;
    let mut feed = |part: &[u8], fin: bool, out: &mut Vec<String>| {
        for ch in dec.push(part, fin) {
            let mut b = [0u8; 4];
            out.extend(st.feed(ch.encode_utf8(&mut b), false));
        }
    };
    for &cut in cuts {
        feed(&bytes[from..cut], false, &mut out);
        from = cut;
    }
    feed(&bytes[from..], false, &mut out);
    feed(&[], true, &mut out);
    out.extend(st.finish());
    out
}

/// The reply in pieces of one to nine characters.
fn pieces<'a>(rng: &mut Rng, text: &'a str) -> Vec<&'a str> {
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at + 1 < starts.len() {
        let to = (at + 1 + rng.below(9)).min(starts.len() - 1);
        out.push(&text[starts[at]..starts[to]]);
        at = to;
    }
    out
}

fn sorted_cuts(rng: &mut Rng, len: usize, n: usize) -> Vec<usize> {
    let mut cuts: Vec<usize> = (0..n).map(|_| rng.below(len + 1)).collect();
    cuts.sort_unstable();
    cuts
}

fn no_hidden_word(out: &[String], reply: &str, how: &str) {
    let text = out.join("\n").to_lowercase();
    if let Some(i) = text.find("hid") {
        panic!("a word of a block was spoken ({how}): {:?}\nspoken: {out:?}\nreply: {reply:?}", &text[i..text.len().min(i + 12)]);
    }
}

#[test]
fn nothing_of_a_block_is_spoken_and_the_answer_is_spoken_once_in_order() {
    let mut rng = Rng(0x5A12_1A25_0000_0001);
    let (mut replies, mut ways, mut blocks) = (0, 0, 0);
    for _ in 0..3000 {
        let parts = reply(&mut rng, false);
        let (reply, answer) = (raw(&parts), answer_only(&parts));
        blocks += parts.iter().filter(|p| matches!(p, Part::Hidden(_))).count();
        // what the answer alone is spoken as: the same sentences, whatever blocks stand around and inside them
        let want = spoken(&[&answer]);
        assert!(!want.is_empty() && want.iter().all(|s| !s.contains('<')), "{want:?}");
        assert_eq!(outside_blocks(&reply), answer, "not streamed: {reply:?}");
        let chars: Vec<&str> = pieces(&mut Rng(1), &reply).into_iter().collect();
        let mut tried: Vec<(&str, Vec<String>)> = vec![("whole", spoken(&[&reply])), ("pieces", spoken(&chars))];
        tried.push(("a character at a time", spoken_bytes(reply.as_bytes(), &[])));
        for _ in 0..3 {
            let p = pieces(&mut rng, &reply);
            tried.push(("random pieces", spoken(&p)));
            let cuts = sorted_cuts(&mut rng, reply.len(), 3);
            tried.push(("bytes cut anywhere", spoken_bytes(reply.as_bytes(), &cuts)));
        }
        for (how, out) in &tried {
            no_hidden_word(out, &reply, how);
            assert_eq!(out, &want, "{how}: {reply:?}");
            ways += 1;
        }
        replies += 1;
    }
    eprintln!("{replies} replies with {blocks} blocks, each spoken {} ways ({ways} in all)", ways / replies);
}

#[test]
fn a_whole_reply_that_begins_inside_a_block_keeps_only_the_answer() {
    // not streamed: the close shows where the reasoning that came without its opening tag ends
    let mut rng = Rng(0x5A12_1A25_0000_0004);
    let mut inside = 0;
    for _ in 0..4000 {
        let parts = reply(&mut rng, true);
        inside += usize::from(matches!(parts.first(), Some(Part::Hidden(t)) if !t.starts_with('<')));
        assert_eq!(outside_blocks(&raw(&parts)), answer_only(&parts), "{:?}", raw(&parts));
    }
    assert!(inside > 300, "{inside}");
    eprintln!("4000 whole replies, {inside} of them beginning inside a block");
}

#[test]
fn a_reply_that_ends_anywhere_speaks_nothing_of_a_block() {
    // the model ran out of tokens or the stream broke: inside a block, inside a tag, inside a character
    let mut rng = Rng(0x5A12_1A25_0000_0002);
    let mut ways = 0;
    for _ in 0..3000 {
        let parts = reply(&mut rng, false);
        let reply = raw(&parts);
        let bytes = reply.as_bytes();
        for _ in 0..4 {
            let end = rng.below(bytes.len() + 1);
            let cuts = sorted_cuts(&mut rng, end, 2);
            let out = spoken_bytes(&bytes[..end], &cuts);
            no_hidden_word(&out, &reply, &format!("ended at byte {end}"));
            let cut = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let kept = outside_blocks(&cut);
            assert!(!kept.to_lowercase().contains("hid"), "not streamed, ended at byte {end}: {kept:?} of {reply:?}");
            ways += 1;
        }
    }
    eprintln!("{ways} replies cut short");
}

#[test]
fn any_mix_of_tags_and_text_is_spoken_the_same_wherever_its_bytes_are_cut() {
    // no reply makes the Streamer lose its place or stop the program: pieces of tags, closes without an opening, text of
    // several bytes, in any order. The program feeds a character at a time; where the pipe cut the bytes changes nothing.
    // (Larger pieces are fed too, only to see that none stops the program.)
    const BITS: &[&str] = &[
        "<think>",
        "</think>",
        "<THINK>",
        "</Think>",
        "<b>",
        "</b>",
        "<",
        ">",
        "</",
        "think",
        "<think",
        "think>",
        " ",
        " ",
        ". ",
        "! ",
        "? ",
        "\n",
        "é",
        "☕",
        "İ",
        "word",
        "hid1z",
        "<思考>",
        "</思考>",
        "<>",
        "</>",
        "1. ",
        "**",
        "`",
        "\u{1e}draft withdrawn\u{1e}]",
    ];
    let mut rng = Rng(0x5A12_1A25_0000_0003);
    let mut ways = 0;
    for _ in 0..4000 {
        let reply: String = (0..1 + rng.below(40)).map(|_| rng.pick(BITS)).collect();
        let one = spoken_bytes(reply.as_bytes(), &[]);
        for _ in 0..3 {
            let cuts = sorted_cuts(&mut rng, reply.len(), 3);
            assert_eq!(spoken_bytes(reply.as_bytes(), &cuts), one, "bytes cut at {cuts:?}: {reply:?}");
            let p = pieces(&mut rng, &reply);
            let _ = spoken(&p);
            ways += 2;
        }
        let _ = spoken(&[&reply]);
        let _ = outside_blocks(&reply);
        ways += 3;
    }
    eprintln!("{ways} ways of arriving");
}
