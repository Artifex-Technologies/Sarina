//! How much of an answer is spoken (ask::SPOKEN_WORDS, in ask::shorten and in the Streamer): whole sentences up to 75 words,
//! as the Python originals did. The recorded cases (tests/recorded.rs) hold answers well under and well over the limit;
//! these pin the limit itself, at the word where it turns.

use sarina_voice::ask::{shorten, Streamer, SPOKEN_WORDS};

/// A sentence of `words` words that begins with `first` (nothing in it is an offer, an announcement or a number).
fn sentence(first: &str, words: usize) -> String {
    format!("{first}{}.", " word".repeat(words - 1))
}

/// What the Streamer speaks of `reply`, fed a character at a time as a model's reply arrives.
fn spoken(reply: &str) -> Vec<String> {
    let mut st = Streamer::new("", false);
    let mut out = Vec::new();
    let mut buf = [0u8; 4];
    for ch in reply.chars() {
        out.extend(st.feed(ch.encode_utf8(&mut buf), false));
    }
    out.extend(st.finish());
    out
}

#[test]
fn the_limit_is_75_words() {
    assert_eq!(SPOKEN_WORDS, 75, "the most words that are spoken changed: change it here too, on purpose");
}

#[test]
fn an_answer_of_exactly_the_limit_is_kept_whole() {
    let (a, b, c) = (sentence("First", 25), sentence("Second", 25), sentence("Third", 25));
    let text = format!("{a} {b} {c}");
    assert_eq!(text.split_whitespace().count(), SPOKEN_WORDS);
    assert_eq!(shorten(&text, SPOKEN_WORDS), text);
    assert_eq!(spoken(&format!("{text} ")), [a, b, c]);
}

#[test]
fn one_word_over_the_limit_loses_the_sentence_that_does_not_fit() {
    let (a, b, c) = (sentence("First", 25), sentence("Second", 25), sentence("Third", 26));
    let text = format!("{a} {b} {c}");
    assert_eq!(text.split_whitespace().count(), SPOKEN_WORDS + 1);
    assert_eq!(shorten(&text, SPOKEN_WORDS), format!("{a} {b}"));
    assert_eq!(spoken(&format!("{text} ")), [a, b]);
}

#[test]
fn sentences_that_fill_the_limit_are_spoken_and_the_next_is_not() {
    let (a, b, c, d) = (sentence("First", 25), sentence("Second", 25), sentence("Third", 25), sentence("Fourth", 5));
    let text = format!("{a} {b} {c} {d}");
    assert_eq!(shorten(&text, SPOKEN_WORDS), format!("{a} {b} {c}"));
    assert_eq!(spoken(&format!("{text} ")), [a, b, c]);
}

#[test]
fn the_first_sentence_is_spoken_however_long_it_is() {
    let (a, b) = (sentence("First", SPOKEN_WORDS + 5), sentence("Second", 3));
    let text = format!("{a} {b}");
    assert_eq!(shorten(&text, SPOKEN_WORDS), a);
    assert_eq!(spoken(&format!("{text} ")), [a]);
}
