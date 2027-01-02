//! `sarina reflect` keeps the About note within what the vault lets a note hold (not Go's behaviour; docs/RUST_PORT.md
//! "Differences from Go"): the weakest observations go, the owner's lines and Forgotten list stay, and the place in the
//! talk log moves on. The vault, home and state file are made up; `sarina-rs` runs against a loopback stand-in for the
//! model, under the test guard.

mod common;

use std::time::{Duration, Instant};

use common::{model, sarina, shown, Top};
use sarina::insight::reflect::{parse_note, Note as About, Observation, Proposal as Seen};
use sarina::insight::Line;

fn observation(i: usize, seen: i64, last: &str) -> Observation {
    Observation {
        text: format!("Sam keeps thing number {i:05} in mind for a reason that takes a good many words to write down in full here"),
        seen,
        last: last.into(),
        evidence: vec![format!("these are my own words about thing number {i:05} and they go on for a while")],
        kind: "habit".into(),
    }
}

fn body_of(note: &str) -> &str {
    let rest = note.strip_prefix("---\n").expect("front matter");
    let end = rest.find("\n---").expect("front matter's end");
    rest[end + 4..].trim_start_matches('\n')
}

#[test]
fn reflect_keeps_a_full_about_note_within_the_bound_and_moves_on() {
    let top = Top::new("reflect");
    let vault = top.dir("vault");
    let mut about = About::default();
    for i in 0..80 {
        about.observations.push(observation(i, 1, &format!("2026-01-{:02}", 1 + i % 28)));
    }
    about.forgotten.push("Sam likes rain".into());
    let before = about.render();
    assert!(before.chars().count() > 13_000, "the made-up note must be over the bound: {}", before.chars().count());
    top.write("vault/Entities/About sam.md", format!("---\ncreated: 2026-01-01\nsource: sarina\n---\n\n{before}"));
    top.write(
        "vault/Talks/2026-11.md",
        "# Talks 2026-11\n\n- 2026-11-20 10:00 | they said: I really love my cat Pixel so much | I said: Pixel sounds lovely\n",
    );
    let addr = model(r#"{"observation": "Sam has a cat named Pixel", "quote": "I really love my cat Pixel", "kind": "fact"}"#);
    let state = top.s("state/reflect.json");
    let args = ["reflect", "--force", "--path", vault.to_str().unwrap(), "--state", &state];
    let base = format!("http://{addr}/v1");
    let env = [("OPENAI_BASE_URL", base.as_str()), ("OPENAI_MODEL", "made-up-model")];

    // a dry run shows the note that would be written, and writes nothing
    let mut dry = args.to_vec();
    dry.push("--dry-run");
    let out = sarina(&top, &dry, &env).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", shown(&out.stderr));
    let dry_out = shown(&out.stdout);
    assert!(dry_out.contains("removed, because the note is full"), "{dry_out}");
    assert!(dry_out[dry_out.find("\n# About").unwrap() + 1..].chars().count() <= 12_000);
    assert!(std::fs::metadata(&state).is_err());

    let out = sarina(&top, &args, &env).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stdout: {}\nstderr: {}", shown(&out.stdout), shown(&out.stderr));
    let said = shown(&out.stdout);
    assert!(said.contains("lines read: 1, new observations: 1, seen again: 0"), "{said}");
    // the oldest of those seen once went first, and each is named
    assert!(
        said.contains("removed, because the note is full and this was seen least or longest ago: \"Sam keeps thing number 00000 "),
        "{said}"
    );
    let note = std::fs::read_to_string(top.0.join("vault/Entities/About sam.md")).unwrap();
    let body = body_of(&note);
    assert!(body.chars().count() <= 12_000, "{} characters", body.chars().count());
    assert!(body.contains("- Sam has a cat named Pixel — seen 1×, last 2026-11-20. Evidence: \"I really love my cat Pixel\""), "{body}");
    assert!(body.contains("\n## Forgotten\n\n- Sam likes rain\n"));
    assert!(!body.contains("thing number 00000 "));
    assert!(body.contains("thing number 00027 "), "the newest of the old ones stay");
    // the place in the talk log moved on: the next run has nothing to ask the model
    assert!(std::fs::read_to_string(&state).unwrap().contains("2026-11-20T10:00:00"));
    let out = sarina(&top, &args, &env).output().unwrap();
    assert_eq!((out.status.code(), shown(&out.stdout).trim()), (Some(0), "There's nothing new in the talks."));
}

#[test]
fn reflect_does_not_prune_the_owners_forgotten_list() {
    let top = Top::new("reflect-forgotten");
    let vault = top.dir("vault");
    let mut about = About::default();
    about.observations.push(observation(1, 3, "2026-02-02"));
    for i in 0..200 {
        about.forgotten.push(format!("something number {i:04} the owner asked me to forget, written out at some length"));
    }
    let before = format!("---\ncreated: 2026-01-01\nsource: sarina\n---\n\n{}", about.render());
    assert!(before.chars().count() > 13_000);
    let note = top.write("vault/Entities/About sam.md", &before);
    top.write(
        "vault/Talks/2026-11.md",
        "- 2026-11-20 10:00 | they said: I really love my cat Pixel so much | I said: Pixel sounds lovely\n",
    );
    let addr = model(r#"{"observation": "Sam has a cat named Pixel", "quote": "I really love my cat Pixel", "kind": "fact"}"#);
    let state = top.s("state/reflect.json");
    let base = format!("http://{addr}/v1");
    let out = sarina(
        &top,
        &["reflect", "--force", "--path", vault.to_str().unwrap(), "--state", &state],
        &[("OPENAI_BASE_URL", base.as_str()), ("OPENAI_MODEL", "made-up-model")],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", shown(&out.stdout));
    assert!(shown(&out.stderr).contains("characters; at most 12000"), "{}", shown(&out.stderr));
    assert!(!shown(&out.stdout).contains("pruned"));
    assert_eq!(std::fs::read_to_string(note).unwrap(), before);
    assert!(std::fs::metadata(&state).is_err(), "the state must not move past lines that were not learned");
}

#[test]
fn fit_drops_the_weakest_and_keeps_what_the_owner_wrote() {
    let mut n = About::default();
    n.observations.push(Observation { text: "a line the owner wrote by hand".into(), seen: 1, ..Observation::default() });
    n.observations.push(observation(1, 1, "2026-03-01"));
    n.observations.push(observation(2, 5, "2025-01-01"));
    n.observations.push(observation(3, 1, "2026-01-01"));
    n.observations.push(observation(4, 2, "2024-01-01"));
    n.forgotten.push("never again".into());
    let whole = n.clone();
    assert!(n.fit(whole.render().chars().count()).is_empty());
    assert_eq!(n, whole);
    // one character too many: one observation goes, the one seen once longest ago
    let gone = n.fit(whole.render().chars().count() - 1);
    assert_eq!(gone.iter().map(|o| o.text.as_str()).collect::<Vec<_>>(), [whole.observations[3].text.as_str()]);
    // room for the heading and little else: by times seen, then by date; the hand-written line last of all
    let mut n = whole.clone();
    let room = About { observations: whole.observations[..1].to_vec(), forgotten: whole.forgotten.clone() }.render().chars().count() + 40;
    let gone = n.fit(room);
    let order: Vec<&str> = gone.iter().map(|o| &o.text[..28]).collect();
    assert_eq!(
        order,
        ["Sam keeps thing number 00003", "Sam keeps thing number 00001", "Sam keeps thing number 00004", "Sam keeps thing number 00002"]
    );
    assert_eq!(n.observations.len(), 1);
    assert_eq!(n.observations[0].text, "a line the owner wrote by hand");
    assert_eq!(n.forgotten, whole.forgotten);
    assert!(n.render().chars().count() <= room);
    // not even the heading and the Forgotten list fit: nothing is taken out
    let mut n = whole.clone();
    assert!(n.fit(100).is_empty());
    assert_eq!(n, whole);
}

#[test]
fn a_line_the_owner_wrote_by_hand_is_written_back_as_it_was() {
    let text = "# About sam\n\n## Observations\n\n### Facts\n\n\
        - Sam has a cat named Pixel — seen 3×, last 2026-12-01. Evidence: \"my cat Pixel is lazy\"\n\
        - Sam is left-handed\n\
        - Sam plays the cello — seen 1×, last . — seen 1×, last .\n\n\
        ## Forgotten\n\n- the old flat\n";
    let once = parse_note(text);
    let by_hand: Vec<&str> = once.observations.iter().filter(|o| o.last.is_empty()).map(|o| o.text.as_str()).collect();
    assert_eq!(by_hand, ["Sam is left-handed", "Sam plays the cello"], "what earlier writes added to a line is taken off");
    // any number of writes later the note is the same, each hand-written line as its owner wrote it
    let first = once.render();
    assert!(first.contains("\n- Sam is left-handed\n") && first.contains("\n- Sam plays the cello\n"), "{first}");
    assert!(first.contains("- Sam has a cat named Pixel — seen 3×, last 2026-12-01. Evidence: \"my cat Pixel is lazy\"\n"));
    let mut n = once.clone();
    for _ in 0..5 {
        n = parse_note(&n.render());
    }
    assert_eq!(n, once);
    assert_eq!(n.render(), first);
    // seen again in a talk, it gets its count and date like any other
    let lines = [Line { when: Some(1_779_969_600), said: "you know I am left-handed in everything".into(), me: String::new() }];
    let seen = Seen { observation: "Sam is left-handed".into(), quote: "I am left-handed in everything".into(), kind: "fact".into() };
    assert_eq!(n.merge(&[seen], &lines, None), (0, 1, vec![]));
    let again = n.render();
    assert!(again.contains("\n- Sam is left-handed — seen 2×, last 2026-05-2"), "{again}");
    assert!(again.contains(". Evidence: \"I am left-handed in everything\"\n"), "{again}");
}

#[test]
fn a_note_as_large_as_may_be_read_is_fitted_quickly() {
    let mut text = String::from("# About sam\n\n## Observations\n\n### Habits and routines\n\n");
    let mut i = 0;
    while text.len() < 4 << 20 {
        text += &format!(
            "- Sam keeps thing number {i:05} in mind for a long reason — seen {}×, last 2026-01-{:02}. Evidence: \"my words about thing {i:05}\"\n",
            1 + i % 3,
            1 + i % 28
        );
        i += 1;
    }
    let started = Instant::now();
    let mut n = parse_note(&text);
    assert_eq!(n.observations.len(), i);
    let lines = [Line { when: Some(1_795_000_000), said: "I really love my cat Pixel so much".into(), me: "lovely".into() }];
    let seen = [Seen { observation: "Sam has a cat named Pixel".into(), quote: "I really love my cat Pixel".into(), kind: "fact".into() }];
    assert_eq!(n.merge(&seen, &lines, None).0, 1);
    let gone = n.fit(12_000);
    assert!(n.render().chars().count() <= 12_000);
    assert!(gone.len() > i - 200 && !n.observations.is_empty());
    assert!(n.observations.iter().all(|o| o.seen == 3), "those seen most stay");
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

#[test]
fn a_quote_is_kept_no_longer_than_the_talk_log_writes_one() {
    let said = format!("I really love {}", "my cat Pixel and ".repeat(200));
    let lines = [Line { when: Some(1_795_000_000), said: said.clone(), me: "lovely".into() }];
    let seen = [Seen { observation: "Sam has a cat named Pixel".into(), quote: said, kind: "fact".into() }];
    let mut n = About::default();
    assert_eq!(n.merge(&seen, &lines, None), (1, 0, vec![]));
    assert_eq!(n.observations[0].evidence[0].chars().count(), 240);
    // the same words again are still the same evidence
    assert_eq!(n.merge(&seen, &lines, None), (0, 0, vec![]));
    assert_eq!((n.observations[0].seen, n.observations[0].evidence.len()), (1, 1));
}
