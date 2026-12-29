//! What reaches the voice of an answer written as a list or with markdown: plain sentences. A list marker is never a
//! sentence of its own ("1." was handed to the voice alone when an answer began with a numbered list, after a withdrawn
//! draft, or with the marker in bold), and no mark is said: bullets, numbers, headings, stress, inline code, links and
//! table pipes. Numbers that are part of a sentence stay. The Python original spoke a bare marker and the marks it did
//! not know, so these cases are the port's own and run in a plain `cargo test`.

mod support;

use sarina_voice::ask::{clean_sentence, flatten, unmark, Streamer};
use support::{quoted, World};

/// What the Streamer speaks of `reply` when it arrives in these pieces.
fn spoken_in(pieces: &[&str]) -> Vec<String> {
    let mut st = Streamer::new("", false);
    let mut out = Vec::new();
    for p in pieces {
        out.extend(st.feed(p, false));
    }
    out.extend(st.finish());
    assert_eq!(st.text(), out.join("\n"), "what is kept is what was spoken");
    out
}

/// Every way `reply` can arrive that the tests try: whole, cut in two anywhere, and a character at a time.
fn ways(reply: &str) -> Vec<Vec<&str>> {
    let mut ways: Vec<Vec<&str>> = vec![vec![reply]];
    for i in (1..reply.len()).filter(|&i| reply.is_char_boundary(i)) {
        ways.push(vec![&reply[..i], &reply[i..]]);
    }
    ways.push(reply.char_indices().map(|(i, c)| &reply[i..i + c.len_utf8()]).collect());
    ways
}

/// A sentence that is only a list marker, or a mark that is said as a character.
fn marked(sentence: &str) -> bool {
    let t = sentence.trim();
    let bare = !t.is_empty() && (t.chars().all(|c| c.is_ascii_digit() || ".)-*•".contains(c)) || t.chars().all(|c| !c.is_alphanumeric()));
    bare || t.contains(['*', '`', '#', '|', '[', ']', '•']) || t.contains("](") || t.contains("__") || t.starts_with("- ")
}

/// `reply` in every way it can arrive speaks `want`, with no marker and no mark in it.
fn speaks(reply: &str, want: &[&str]) {
    for way in ways(reply) {
        let out = spoken_in(&way);
        assert!(!out.iter().any(|s| marked(s)), "a marker or a mark reached the voice: {out:?} (cut as {way:?})");
        assert_eq!(out, want, "cut as {way:?}");
    }
}

const MARKER: &str = "\n[\u{1e}draft withdrawn\u{1e}]\n";

#[test]
fn a_numbered_list_is_spoken_as_its_items() {
    // the timed run's shape: the answer opens with the list, so "1." stood at the reply's start, where the cut found no
    // space before it and made it a sentence
    let reply = "1. Preheat the oven to 200 degrees.\n2. Mix the flour and the sugar.\n3. Bake it for 20 minutes.";
    speaks(reply, &["Preheat the oven to 200 degrees.", "Mix the flour and the sugar.", "Bake it for 20 minutes."]);
    // items without a full stop each get one, and become sentences as their line ends (not all at the answer's end)
    let reply = "You need:\n1) flour\n2) sugar\n10. two eggs\n";
    speaks(reply, &["You need: flour.", "sugar.", "two eggs."]);
    let mut st = Streamer::new("", false);
    assert!(st.feed("1. Flour\n2. Su", false) == ["Flour."], "an item is spoken once its line has ended");
}

#[test]
fn a_marker_alone_on_its_line_is_never_a_sentence() {
    // the marker on a line of its own, the item on the next; in bold; and a marker the answer ends on
    speaks("1.\nPreheat the oven.\n2.\nBake it.", &["Preheat the oven.", "Bake it."]);
    speaks("**1.** Preheat the oven.\n**2.** Bake it.", &["Preheat the oven.", "Bake it."]);
    speaks("Preheat the oven.\n-\n3.", &["Preheat the oven."]);
    // the answer that is not streamed
    assert_eq!(flatten("1.\nPreheat the oven.\n2.\nBake it.\n3."), "Preheat the oven. Bake it.");
    assert_eq!(flatten("- \n* Mix it.\n•"), "Mix it.");
    // a marker in front of another goes too
    assert_eq!(flatten("1. - Flour\n2. • Sugar"), "Flour. Sugar.");
    speaks("1. - Flour.\n2) * Sugar.", &["Flour.", "Sugar."]);
}

#[test]
fn bullets_headings_and_marks_are_not_said() {
    let reply = "## What you need\n\n- **Flour**, two cups\n* *Sugar*, one cup\n• `butter`\n\nRead [the recipe](https://example.com/a) \
                 and ![the picture](/img/cake.png) first. Keep _calm_ and __bake__.\n\n---\n\n### Steps\nStir it.";
    speaks(
        reply,
        &[
            "What you need.",
            "Flour, two cups.",
            "Sugar, one cup.",
            "butter.",
            "Read the recipe and the picture first.",
            "Keep calm and bake.",
            "Steps.",
            "Stir it.",
        ],
    );
    assert_eq!(
        flatten(reply),
        "What you need.\nFlour, two cups. Sugar, one cup. butter.\nRead the recipe and the picture first. Keep calm and bake.\n\nSteps. Stir it."
    );
}

#[test]
fn a_table_is_said_row_by_row() {
    let reply = "| Item | Amount |\n|:-----|-------:|\n| Flour | 2 cups |\n| Milk | 1 cup |\n";
    speaks(reply, &["Item, Amount.", "Flour, 2 cups.", "Milk, 1 cup."]);
    assert_eq!(flatten(reply), "Item, Amount. Flour, 2 cups. Milk, 1 cup.");
}

#[test]
fn numbers_and_marks_that_belong_to_a_sentence_stay() {
    for (text, want) in [
        ("Version 2. Then restart it.", &["Version 2. Then restart it."][..]),
        ("Use 3.5 cups of flour.", &["Use 3.5 cups of flour."]),
        ("1.5 cups of flour is enough.", &["1.5 cups of flour is enough."]),
        ("Meet me at 5.30 tonight.", &["Meet me at 5.30 tonight."]),
        ("2026 was a good year.", &["2026 was a good year."]),
        ("10 people came.\n3 of them stayed.", &["10 people came.", "3 of them stayed."]),
        ("-5 degrees tonight.", &["-5 degrees tonight."]),
        ("Rename my_file_name to new_name now.", &["Rename my_file_name to new_name now."]),
        ("2 * 3 is 6, and 2*3*4 is 24.", &["2 * 3 is 6, and 2*3*4 is 24."]),
        ("Pipes like a | b stay inside a sentence.", &["Pipes like a | b stay inside a sentence."]),
        ("I said [joking](so it is) and [x](y) here.", &["I said [joking](so it is) and [x](y) here."]),
        ("Look at C:\\temp and the e-mail.", &["Look at C:\\temp and the e-mail."]),
    ] {
        for way in ways(text) {
            assert_eq!(spoken_in(&way), want, "cut as {way:?}");
        }
        assert_eq!(flatten(text), want.join(" "), "{text:?} as a whole answer");
    }
    // a number in the middle of a line is no marker: inline steps keep the words they had
    assert_eq!(spoken_in(&["Steps: 1. Mix it. 2. Bake it."]), ["Steps: 1. Mix it.", "Bake it."]);
    // the rest of a line after a sentence is not a line of its own: what follows " 2. " ends no sentence at the line's end,
    // and the two lines are one sentence, as the Python cut them
    for way in ways("Mix it. 2. Bake it\nServe it.") {
        assert_eq!(spoken_in(&way), ["Mix it.", "Bake it. Serve it."], "cut as {way:?}");
    }
}

/// "Dr." and "e.g." were the end of a sentence, so the voice stopped after them and began anew.
#[test]
fn an_abbreviation_does_not_end_a_sentence() {
    for short in [
        "Dr.", "Mr.", "Mrs.", "Ms.", "Prof.", "St.", "Mt.", "Jr.", "Sr.", "Sgt.", "Lt.", "Capt.", "Inc.", "Ltd.", "Dept.", "e.g.", "i.e.",
        "etc.", "vs.", "approx.", "ca.", "cf.", "p.m.", "a.m.", "U.S.", "tbsp.", "tsp.", "oz.", "lb.", "(e.g.", "E.G.", "DR.",
    ] {
        speaks(&format!("Take {short} Smith along. Then go."), &[&format!("Take {short} Smith along."), "Then go."]);
    }
    speaks("Ask **Dr.** Smith, e.g. *Mr.* Jones, etc. first. Done.", &["Ask Dr. Smith, e.g. Mr. Jones, etc. first.", "Done."]);
    // the end of a line or of the answer is a sentence's end, whatever word stands there
    speaks("Bring nails, etc.\nThen start.", &["Bring nails, etc.", "Then start."]);
    speaks("Bring nails, etc. \nThen start.", &["Bring nails, etc.", "Then start."]);
    speaks("- Flour, 2 tbsp.\n- Milk, 3 oz.\n", &["Flour, 2 tbsp.", "Milk, 3 oz."]);
    speaks("Be there at 5 p.m.", &["Be there at 5 p.m."]);
    // words that only look like one, and other ends
    speaks("Is it on? No. It is off. Plan B. Go! Mr? Yes.", &["Is it on?", "No.", "It is off.", "Plan B.", "Go!", "Mr?", "Yes."]);
}

/// A heading without a full stop ran into the line after it ("Steps Stir it.").
#[test]
fn a_heading_is_a_sentence_of_its_own() {
    speaks("## Steps\nStir it.", &["Steps.", "Stir it."]);
    speaks("# What now?\n\nStir it.\n### Notes: \nServe it.", &["What now?", "Stir it.", "Notes: Serve it."]);
    speaks("Stir it.\n## **Done**", &["Stir it.", "Done."]);
    speaks("##\nStir it.", &["Stir it."]);
}

#[test]
fn a_marker_cut_across_pieces_is_still_a_marker() {
    for pieces in [
        &["Mix it.\n1", ".\nBake it."][..],
        &["Mix it.\n1", ". Bake it."],
        &["Mix it.\n", "1", ".", " ", "Bake it."],
        &["Mix it.\n*", "*1.*", "* Bake it."],
        &["Mix it.\n- ", "\nBake it."],
    ] {
        assert_eq!(spoken_in(pieces), ["Mix it.", "Bake it."], "{pieces:?}");
    }
    // and a number that turns out to be the start of a decimal is not taken for one
    assert_eq!(spoken_in(&["Mix it.\n1", ".", "5 cups will do."]), ["Mix it.", "1.5 cups will do."]);
}

#[test]
fn a_withdrawn_draft_that_starts_a_list_again() {
    // after the marker the corrected draft starts the reply anew: its "1." stood at the start, and was a sentence
    let reply = format!("1. Wrong step.\n{MARKER}1. Right step.\n2. Next step.");
    let want = ["Wrong step.", "Sorry, let me correct that.", "Right step.", "Next step."];
    assert_eq!(spoken_in(&reply.chars().map(String::from).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>()), want);
    for way in ways(&reply) {
        let out = spoken_in(&way);
        assert!(!out.iter().any(|s| marked(s)), "a marker reached the voice: {out:?} (cut as {way:?})");
        assert_eq!(out[out.len() - 2..], ["Right step.", "Next step."], "cut as {way:?}");
    }
}

#[test]
fn the_text_keeps_where_each_part_came_from() {
    // every place a sentence ends in the unmarked text is a place in the reply, so the Streamer reads on from there
    let text = "**1.** Mix [it](https://x.y/z).\n| a | b |\n- c";
    let (out, ends) = unmark(text, true, true);
    assert_eq!(out, "Mix it.\na, b.\nc.");
    assert_eq!(ends.len(), out.len() + 1);
    assert_eq!(&text[..ends[out.find('.').unwrap() + 1]], "**1.** Mix [it](https://x.y/z).");
    assert_eq!(&text[..ends[out.find("b.").unwrap() + 2]], "**1.** Mix [it](https://x.y/z).\n| a | b");
    assert!(ends.windows(2).all(|w| w[0] <= w[1]), "the places only move on");
    // the rest of a line already begun is not read as a line's start
    assert_eq!(unmark(" 2. Then", false, true).0, " 2. Then");
    assert_eq!(unmark("2. Then", true, true).0, "Then.");
}

#[test]
fn a_sentence_said_alone_keeps_its_cleaning() {
    assert_eq!(clean_sentence("**1.** Preheat the *hot* oven"), "Preheat the hot oven.");
    assert_eq!(clean_sentence("1."), "");
}

fn chat_answers(reply: &str) -> String {
    format!("chat|resume) printf '%s' {} ;;", quoted(reply))
}

#[test]
fn a_list_question_is_answered_in_sentences_streamed_or_not() {
    let reply = "Here is a simple pancake recipe:\n\n1. **Mix** 1.5 cups of flour with 2 eggs.\n2. Add a cup of milk.\n\
                 3. Fry each one for 2 minutes.\n\nEnjoy!";
    let want = "Here is a simple pancake recipe: Mix 1.5 cups of flour with 2 eggs.\nAdd a cup of milk.\n\
                Fry each one for 2 minutes.\nEnjoy!\n";
    let w = World::new("list");
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers(reply)));
    let (code, out) = w.ask(&["--voice", "how do I make pancakes"], &[]);
    assert_eq!((code, out.as_str()), (0, want));
    // not streamed (a joke, or LABYRINTH_VOICE_STREAM=0): one text, the same words
    let w = World::new("list-whole");
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers(reply)));
    let (code, out) = w.ask(&["--voice", "how do I make pancakes"], &[("LABYRINTH_VOICE_STREAM", "0")]);
    assert_eq!(
        (code, out.as_str()),
        (0, "Here is a simple pancake recipe:\nMix 1.5 cups of flour with 2 eggs. Add a cup of milk. Fry each one for 2 minutes. Enjoy!\n")
    );
}
