//! What is put before a spoken question that is not about the computer: the earlier moments (lines of the talk log, jokes
//! and inside jokes that vault-search found) only when they share a word with what was said (`ask::recall`), and what
//! Sarina learned about the owner (the About note) when it bears on it (`ask::relevant`). A stand-in `sarina` answers
//! vault-search with made-up lines; no model, no embeddings (the address points at a port nothing listens on), so the
//! words decide. A plain `cargo test` runs them; the last test asks the real core's vault-search instead
//! (SARINA_VOICE_TEST_CORE, as tests/real_core.rs says), because recall reads only the line it shows of a note.
//!
//! The cases the floor was chosen from: a line about the same thing shares its thing ("cat", "dinner"); the lines that
//! came for an unrelated question shared only the talk log's labels, a filler ("help") or a time ("morning", a day).

mod support;

use support::{core, quoted, World};

const SEARCH: &str = "Talks/2026-10.md  [keywords, recent]\n\
  - 2026-10-02 21:10 | they said: tell me about the moon landing | I said: Two of them walked on it.\n\
Talks/2026-11.md  [meaning]\n\
  - 2026-11-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests.\n\
Jokes/2026-10.md  [keywords]\n\
  - 2026-10-30 21:00 | they said: a joke about dinners | I said: The soup was late, it was mist.\n\
Talks/2026-12.md  [keywords]\n\
  - 2026-12-01 08:30 | they said: help me wake up this morning on a Saturday | I said: Coffee first.\n";

const MOMENTS: &str = "Earlier moments and inside jokes that may be about this";
const LEARNED: &str = "What you have learned about them that bears on this";

fn world(name: &str) -> World {
    let w = World::new(name);
    std::fs::create_dir_all(w.root.join("vault/Entities")).unwrap();
    w.sarina(&format!("route) printf 'chat\\n' ;;\nvault-search) printf '%s' {} ;;\nchat|resume) printf 'Okay.' ;;", quoted(SEARCH)));
    w
}

const ENV: [(&str, &str); 3] = [("SARINA_VAULT", "<D>/vault"), ("SARINA_OWNER_NAME", "Sam"), ("LABYRINTH_TONE", "0")];

/// The question `sarina chat` was handed for `said`.
fn prompt_for(w: &World, said: &str) -> String {
    let (code, out) = w.ask(&["--voice", said], &ENV);
    assert_eq!((code, out.as_str()), (0, "Okay.\n"), "{said}");
    let calls = w.sarina_calls("chat");
    calls.last().expect("sarina chat was asked").last().unwrap().clone()
}

#[test]
fn an_unrelated_question_gets_no_earlier_moment() {
    let w = world("recall-unrelated");
    // every line came back from vault-search; none is about a trip (the last shares only "help" and "Saturday")
    let q = prompt_for(&w, "help me plan a trip to the coast on Saturday");
    assert!(!q.contains(MOMENTS), "{q}");
    for line in ["moon landing", "cat knocked", "joke about dinners", "wake up"] {
        assert!(!q.contains(line), "{line}: {q}");
    }
}

#[test]
fn a_related_question_keeps_its_line_and_only_that() {
    let w = world("recall-related");
    let q = prompt_for(&w, "how is my cat doing these days");
    assert!(q.contains(MOMENTS), "{q}");
    assert!(q.contains("- 2026-11-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests."), "{q}");
    for line in ["moon landing", "joke about dinners", "wake up"] {
        assert!(!q.contains(line), "{line}: {q}");
    }
    // "dinner" and "dinners" are one word: the line is kept
    let q = prompt_for(&w, "what should we have for dinner");
    assert!(q.contains("a joke about dinners"), "{q}");
    assert!(!q.contains("cat knocked") && !q.contains("moon landing"), "{q}");
}

#[test]
fn a_near_miss_on_a_time_or_the_logs_own_labels_adds_nothing() {
    let w = world("recall-near-miss");
    // "morning" is in the last line, and "they said" in every line: neither is what a line is about
    for said in ["good morning, how are you", "so what was it they said"] {
        let q = prompt_for(&w, said);
        assert!(!q.contains(MOMENTS), "{said}: {q}");
    }
}

/// An About note with more than twenty observations seen more often than the one a dinner question bears on.
fn about_note() -> String {
    let mut about = String::from("# About Sam\n\n## Observations\n\n### Facts\n\n");
    for i in 0..22 {
        about += &format!("- Sam plays strategy game number {i} at night — seen {}×, last 2026-11-01.\n", 30 - i);
    }
    about += "- Sam prefers quick weeknight dinners — seen 2×, last 2026-11-20.\n";
    about += "- Sam is allergic to nuts — seen 2×, last 2026-11-02.\n";
    about + "\n## Forgotten\n\n"
}

#[test]
fn a_question_the_about_note_bears_on_gets_that_observation_and_no_other() {
    let w = world("about-bears");
    w.write("vault/Entities/About Sam.md", &about_note());
    let q = prompt_for(&w, "what should we cook for dinner on Saturday");
    assert!(q.contains(LEARNED), "{q}");
    assert!(q.contains("- Sam prefers quick weeknight dinners"), "{q}");
    assert!(!q.contains("allergic") && !q.contains("strategy game"), "only the observation it bears on: {q}");
    let q = prompt_for(&w, "tell me about the moon");
    assert!(!q.contains(LEARNED), "{q}");
}

/// A talk log whose line about the question comes third, after two that hold its words only inside other words
/// ("academy", "show", "catalogue").
const TALKS: &str = "# Talks 2026-12\n\
- 2026-12-01 08:30 | they said: move the meeting to the academy | I said: Done.\n\
- 2026-12-02 19:00 | they said: show me the catalogue | I said: Here it is.\n\
- 2026-12-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests.\n";

#[test]
fn a_talk_logs_related_line_is_recalled_through_the_real_core() {
    let Some(core) = core() else { return };
    let w = World::new("recall-real-core");
    w.write("vault/Talks/2026-12.md", TALKS);
    // only vault-search is the real core; nothing here asks a model
    w.sarina(&format!(
        "route) printf 'chat\\n' ;;\nvault-search) exec {} \"$@\" ;;\nchat|resume) printf 'Okay.' ;;",
        quoted(core.to_str().unwrap())
    ));
    let mut env = ENV.to_vec();
    env.extend([
        ("SARINA_CONTAINED_PATH", "<D>/no-lock"),
        ("SARINA_TRUST_DIR", "<D>/no-trust"),
        ("SARINA_TEST", "1"),
        ("SARINA_TEST_ROOT", "<D>"),
    ]);
    let said = "how is my cat doing these days";
    let (code, out) = w.ask(&["--voice", said], &env);
    assert_eq!((code, out.as_str()), (0, "Okay.\n"), "{said}");
    assert_eq!(w.sarina_calls("vault-search").len(), 1);
    let q = w.sarina_calls("chat").last().expect("sarina chat was asked").last().unwrap().clone();
    assert!(q.contains(MOMENTS), "{q}");
    assert!(q.contains("- 2026-12-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests."), "{q}");
    assert!(!q.contains("academy") && !q.contains("catalogue"), "{q}");
}
