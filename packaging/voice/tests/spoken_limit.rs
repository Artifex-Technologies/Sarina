//! How much of an answer is spoken (ask::SPOKEN_WORDS, in ask::shorten and in the Streamer): whole sentences up to 75 words.
//! The recorded cases (tests/recorded.rs) hold answers well under and well over the limit; these pin the limit itself, at
//! the word where it turns, and what the Streamer does on purpose where the Python original did otherwise: the first
//! sentence that does not fit ends the answer (the Python left it out and spoke later, shorter ones, so a spoken
//! instruction could lose a step in the middle).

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
    assert_eq!(st.text(), out.join("\n"), "what is kept is what was spoken");
    out
}

/// The mark the core writes into the stream when it withdraws a draft.
const WITHDRAWN: &str = "\n[\u{1e}draft withdrawn\u{1e}]\n";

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

#[test]
fn nothing_is_spoken_after_the_sentence_that_does_not_fit() {
    // 34 + 35 words are spoken; the step of 13 words does not fit, and the 3 words after it would (the Python spoke them:
    // "Then format it." without the step before it)
    let (a, b) = (sentence("First", 34), sentence("Second", 35));
    let step = format!("Unplug the drive and wait{}.", " wait".repeat(8));
    assert_eq!(step.split_whitespace().count(), 13);
    let text = format!("{a} {b} {step} Then format it. Done.");
    assert_eq!(spoken(&format!("{text} ")), [a.clone(), b.clone()]);
    assert_eq!(shorten(&text, SPOKEN_WORDS), format!("{a} {b}"), "the answer that is not streamed ends at the same sentence");
}

#[test]
fn a_withdrawn_draft_after_the_limit_is_corrected_aloud() {
    let (a, b, c) = (sentence("First", 40), sentence("Second", 30), sentence("Third", 10));
    let reply = format!("{a} {b} {c} Short one. {WITHDRAWN}The right answer. And more. ");
    assert_eq!(spoken(&reply), [a.as_str(), b.as_str(), "Sorry, let me correct that.", "The right answer.", "And more."]);
}

#[test]
fn a_corrected_draft_keeps_its_first_sentence_however_long_and_ends_there() {
    // the apology is never the last thing said: the first sentence of the new draft follows it, and the limit ends the rest
    let long = sentence("Corrected", SPOKEN_WORDS + 5);
    let reply = format!("It is broken. {WITHDRAWN}{long} A short one. ");
    assert_eq!(spoken(&reply), ["It is broken.", "Sorry, let me correct that.", long.as_str()]);
}
