//! Hidden reasoning is never spoken. A model's reply can carry its reasoning in a `<think>` block before, inside or after
//! the answer; the Streamer (ask::Streamer) speaks the sentences outside every block and nothing else, however the reply
//! is cut into pieces on its way in. The Python original lost its place when a sentence of the answer also stood in the
//! block and then spoke the rest of the reasoning; these cases are the port's own, so they run in a plain `cargo test`.

use sarina_voice::ask::{outside_blocks, Streamer};

/// What the Streamer speaks of `reply` when it arrives in these pieces, and the whole answer as it is kept afterwards
/// (the conversation's last turn, the talk log).
fn spoken_in(pieces: &[&str]) -> (Vec<String>, String) {
    let mut st = Streamer::new("", false);
    let mut out = Vec::new();
    for p in pieces {
        out.extend(st.feed(p, false));
    }
    out.extend(st.finish());
    assert_eq!(st.text(), out.join("\n"), "what is kept is what was spoken");
    (out, st.text())
}

/// A character at a time, as the program feeds it.
fn spoken(reply: &str) -> Vec<String> {
    let chars: Vec<String> = reply.chars().map(String::from).collect();
    spoken_in(&chars.iter().map(String::as_str).collect::<Vec<_>>()).0
}

/// `reply` in every way of cutting it in two, whole, and a character at a time: each must speak `want`, and none may speak
/// one of `never`.
fn every_cut(reply: &str, want: &[&str], never: &[&str]) {
    let mut ways: Vec<Vec<&str>> = vec![vec![reply]];
    for i in (1..reply.len()).filter(|&i| reply.is_char_boundary(i)) {
        ways.push(vec![&reply[..i], &reply[i..]]);
    }
    let chars: Vec<&str> = reply.char_indices().map(|(i, c)| &reply[i..i + c.len_utf8()]).collect();
    ways.push(chars);
    for way in ways {
        let (out, text) = spoken_in(&way);
        for word in never {
            assert!(!text.to_lowercase().contains(&word.to_lowercase()), "{word:?} was spoken: {out:?} (cut as {way:?})");
        }
        assert!(!text.contains("think>"), "a tag was spoken: {out:?} (cut as {way:?})");
        assert_eq!(out, want, "cut as {way:?}");
    }
}

const FINE: &[&str] = &["It is fine.", "You have used 80 percent."];

#[test]
fn a_sentence_of_the_answer_that_is_also_in_the_think_block_is_spoken_once() {
    // the Python spoke "It is fine.", then "I should mention the 80 percent and keep my secret plan short.</think>It is
    // fine.", then "You have used 80 percent."
    let reply = "<think>The user asks about the disk. It is fine. I should mention the 80 percent and keep my secret plan \
                 short.</think>It is fine. You have used 80 percent.";
    assert_eq!(spoken(reply), FINE);
    every_cut(reply, FINE, &["secret", "user asks", "mention"]);
}

#[test]
fn a_draft_paragraph_in_the_block_that_starts_like_the_answer() {
    let reply = "<think>\nDraft:\n\nIt is fine. Secret plan.\n</think>\n\nIt is fine. You have used 80 percent.";
    every_cut(reply, FINE, &["secret", "draft"]);
}

#[test]
fn an_answer_that_quotes_its_reasoning_word_for_word() {
    // every sentence of the answer stands in the block too, some of them twice
    let reply = "<think>It is fine. You have used 80 percent. It is fine. Hidden step. You have used 80 percent.</think>\n\
                 It is fine. You have used 80 percent.";
    every_cut(reply, FINE, &["hidden"]);
}

#[test]
fn no_think_leaves_an_empty_block() {
    every_cut("<think>\n\n</think>\n\nIt is fine. You have used 80 percent.", FINE, &[]);
    every_cut("<think></think>It is fine. You have used 80 percent.", FINE, &[]);
}

#[test]
fn a_block_after_answer_text_and_one_inside_a_sentence() {
    let reply = "It is fine. <think>Now the secret number. It is fine.</think> You have used 80 percent.";
    every_cut(reply, FINE, &["secret"]);
    let reply = "It is fine. You have <think>secret. It is fine. </think>used 80 percent.";
    every_cut(reply, FINE, &["secret"]);
    // two blocks, the answer between and after them
    let reply =
        "<think>Secret one. It is fine.</think>It is fine. <think>Secret two. You have used 80 percent.</think>You have used 80 percent.";
    every_cut(reply, FINE, &["secret"]);
}

#[test]
fn a_block_that_is_never_closed_is_never_spoken() {
    // the model ran out of tokens while it was thinking
    every_cut("<think>The secret plan. It is fine. More of it. ", &[], &["secret", "fine", "more"]);
    every_cut("It is fine. <think>The secret plan. It is fine. More", &["It is fine."], &["secret", "more"]);
}

#[test]
fn a_block_that_opens_its_tag_again_ends_at_its_own_close() {
    // the Python ended the block at the first close, and spoke "c. Secret here." as the answer
    let reply = "<think>a <think>b</think> c. Secret here. </think> It is fine. You have used 80 percent.";
    every_cut(reply, FINE, &["secret"]);
    // an opening tag quoted in the reasoning and never closed: the block does not end, so nothing of it is spoken (the
    // answer after it is lost with it; silence is the safe side)
    let reply = "<think>I must not write <think> again. Secret here. </think> It is fine. ";
    every_cut(reply, &[], &["secret", "fine"]);
}

#[test]
fn reasoning_without_its_opening_tag_ends_at_its_close() {
    // a chat template that opens the think block itself: the reply starts inside it, and only "</think>" shows where the
    // reasoning ends. A whole reply (one that is not streamed) is cut there, as the core cuts it (the Python spoke all of
    // it, the tag too). A stream cannot know it in time: docs/VOICE_RUST_PORT.md says when that can happen
    for close in ["</think>", "</THINK>", "</Think>"] {
        let reply = format!("The secret plan. It is fine. More of the plan{close}It is fine. You have used 80 percent.");
        assert_eq!(outside_blocks(&reply), "It is fine. You have used 80 percent.");
    }
    // a block before the close goes with it; after a tag that is left open nothing is said, close or no close
    assert_eq!(outside_blocks("Secret <b>one</b> two.</think>It is <b>x</b>fine.</think> Yes."), " Yes.");
    assert_eq!(outside_blocks("It is fine. Press <enter> now. Secret.</think> No."), "It is fine. Press ");
    // not a close of the think block: text
    assert_eq!(outside_blocks("Close it with </div> or </thinking>."), "Close it with </div> or </thinking>.");
}

#[test]
fn tags_in_other_casings() {
    for (open, close) in [("<THINK>", "</THINK>"), ("<Think>", "</think>"), ("<think>", "</THINK>"), ("<tHiNk>", "</ThInK>")] {
        let reply = format!("{open}The secret plan. It is fine. {close}It is fine. You have used 80 percent.");
        every_cut(&reply, FINE, &["secret"]);
    }
    // nested, in mixed casing
    let reply = "<think>a <THINK>b</Think> secret. </THINK>It is fine. You have used 80 percent.";
    every_cut(reply, FINE, &["secret"]);
}

#[test]
fn text_between_pieces_is_not_lost_and_not_said_twice() {
    // a tag block inside a sentence, then a piece that ends in the middle of the next sentence
    let (out, _) = spoken_in(&["It is <b>x</b> fine. The di", "sk is full. "]);
    assert_eq!(out, ["It is fine.", "The disk is full."]);
    // the same sentence twice in one piece: the place moves past the second one (the Python found the first again)
    let (out, _) = spoken_in(&["Yes. No. Yes. ", "Maybe. "]);
    assert_eq!(out, ["Yes.", "No.", "Yes.", "Maybe."]);
}

#[test]
fn a_withdrawn_draft_inside_and_after_a_block() {
    let marker = "\n[\u{1e}draft withdrawn\u{1e}]\n";
    let reply = format!("<think>Secret. It is fine.</think>It is broken. {marker}<think>Secret again. It is fine.</think>It is fine. ");
    let (out, text) = spoken_in(&reply.chars().map(String::from).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(out, ["It is broken.", "Sorry, let me correct that.", "It is fine."]);
    assert!(!text.to_lowercase().contains("secret"));
}

#[test]
fn a_withdrawn_draft_marker_inside_an_open_block_exposes_nothing() {
    let marker = "\n[\u{1e}draft withdrawn\u{1e}]\n";
    // the marker stands in the reasoning (a model can write anything there): the block goes on to its close. Before,
    // the Streamer started anew behind the marker and spoke "Secret two." and "Still secret."
    let reply = format!("<think>Secret one. {marker}Secret two. Still secret.</think>It is fine. You have used 80 percent.");
    every_cut(&reply, FINE, &["secret"]);
    // a block that never closes stays silent, with a marker in it too
    every_cut(&format!("<think>Secret one. {marker}Secret two. It is"), &[], &["secret"]);
    every_cut(&format!("It is fine. <think>Secret one. {marker}Secret two. It is"), &["It is fine."], &["secret"]);
    // two markers in the block, and a block inside the block
    let reply = format!("<think>Secret one. {marker}Secret two. {marker}<think>Secret three.</think> Four is secret.</think>It is fine.");
    every_cut(&reply, &["It is fine."], &["secret"]);
    // a draft withdrawn after the block is still corrected aloud (as the program feeds it: a character at a time)
    let reply = format!("<think>Secret one. {marker}Secret two.</think>It is broken. {marker}It is fine. ");
    assert_eq!(spoken(&reply), ["It is broken.", "Sorry, let me correct that.", "It is fine."]);
}

#[test]
fn a_corrected_draft_is_spoken_after_a_draft_that_left_ordinary_markup_open() {
    let marker = "\n[\u{1e}draft withdrawn\u{1e}]\n";
    // a stray tag that is no reasoning tag cuts its own draft short, as it always did, and not the corrected one
    for stray in ["<b>", "<br>", "<i>", "<x1>", "<thinker>", "<\u{434}\u{443}\u{43c}\u{430}\u{442}\u{44c}>"] {
        let reply = format!("It is broken. Press {stray}Enter now. {marker}It is fine. ");
        assert_eq!(spoken(&reply), ["It is broken.", "Sorry, let me correct that.", "It is fine."], "{stray}");
    }
    // every reasoning tag holds the marker, in any casing
    for name in ["think", "THINK", "thinking", "Thought", "reasoning", "reFlection"] {
        every_cut(&format!("It is fine. <{name}>Secret one. {marker}Secret two. It is"), &["It is fine."], &["secret"]);
        let closed = format!("<{name}>Secret one. {marker}Secret two.</{name}>It is fine. You have used 80 percent.");
        every_cut(&closed, FINE, &["secret"]);
    }
    // ordinary markup left open before the reasoning tag, or inside it, does not let the marker start a draft there
    every_cut(&format!("It is fine. <b>bold <think>Secret one. {marker}Secret two.</think> more"), &["It is fine."], &["secret"]);
    every_cut(&format!("<think>Secret one. <b>bold {marker}Secret two.</think>It is fine."), &["It is fine."], &["secret"]);
    // a marker held in its block does not keep the next one, outside every block, from starting a draft
    every_cut(&format!("<think>Secret one. {marker}Secret two.</think>{marker}It is fine."), &["It is fine."], &["secret", "withdrawn"]);
}

#[test]
fn many_markers_in_reasoning_that_never_closes_do_not_hold_the_answer_up() {
    // a model that writes the marker over and over inside its reasoning: each is looked at once, not again with every
    // piece that arrives (which took a hundred times as long)
    let reply = format!("It is fine. <think>{}", "Secret. \n[\u{1e}draft withdrawn\u{1e}]\n".repeat(400));
    let start = std::time::Instant::now();
    assert_eq!(spoken(&reply), ["It is fine."]);
    assert!(start.elapsed() < std::time::Duration::from_secs(60), "took {:?}", start.elapsed());
}

#[test]
fn the_reply_cut_at_every_byte() {
    // as the program reads it: bytes from a pipe, cut anywhere (inside a tag, inside a character), decoded as they arrive
    use sarina_voice::ask::StreamDecoder;
    let reply = "<think>Le café ☕ est secret. It is fine.</think>It is fine. You have used 80 percent. Café ☕ time.";
    let bytes = reply.as_bytes();
    for cut in 0..=bytes.len() {
        let mut dec = StreamDecoder::new();
        let mut st = Streamer::new("", false);
        let mut out = Vec::new();
        for (part, fin) in [(&bytes[..cut], false), (&bytes[cut..], false), (&bytes[..0], true)] {
            for ch in dec.push(part, fin) {
                let mut b = [0u8; 4];
                out.extend(st.feed(ch.encode_utf8(&mut b), false));
            }
        }
        out.extend(st.finish());
        assert_eq!(out, ["It is fine.", "You have used 80 percent.", "Café time."], "cut at byte {cut}");
    }
}
