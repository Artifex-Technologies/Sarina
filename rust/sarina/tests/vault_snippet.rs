//! The line `sarina vault-search` shows for a keyword hit (`vault::search`'s snippet): the line that holds the most of
//! the query's words as whole words, the earliest of equals, so that a talk log shows the line the query is about and
//! not the first line that holds a query word inside another ("my" in "academy"); with no whole word in any line, Go's
//! choice (the first line holding a word anywhere, else the first line). The spoken-question program keeps an earlier
//! moment only when the line shown shares a word with what was said, so the line shown decides whether the note is
//! recalled (packaging/voice tests/recall_floor.rs). Made-up vaults under a made-up home.

mod common;

use std::process::{Command, Stdio};

use common::Top;
use sarina::vault::{self, Vault};

/// A talk log whose related line comes third, after two lines that hold the query's words only inside other words
/// ("academy", "show", "catalogue").
const TALKS: &str = "# Talks 2026-12\n\
- 2026-12-01 08:30 | they said: move the meeting to the academy | I said: Done.\n\
- 2026-12-02 19:00 | they said: show me the catalogue | I said: Here it is.\n\
- 2026-12-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests.\n";

const RELATED: &str = "- 2026-12-03 20:00 | they said: my cat knocked the mug over | I said: Gravity tests.";

/// A made-up vault with `files` (path, text) and one note that has nothing to do with the queries.
fn vault(top: &Top, files: &[(&str, &str)]) -> Vault {
    let root = top.dir("vault");
    top.write("vault/Home.md", "# Home\nnothing here about pets\n");
    for (rel, text) in files {
        top.write(&format!("vault/{rel}"), text);
    }
    Vault::open(root.to_str().unwrap()).unwrap()
}

/// The snippet of the hit at `path` for `query`.
fn snippet(v: &Vault, query: &str, path: &str) -> String {
    let hits = vault::search(&v.notes(), query, 8);
    hits.into_iter().find(|h| h.path == path).unwrap_or_else(|| panic!("{path} was not found for {query:?}")).snippet
}

#[test]
fn a_talk_log_shows_the_line_the_query_is_about() {
    let top = Top::new("snippet-talks");
    let v = vault(&top, &[("Talks/2026-12.md", TALKS)]);
    assert_eq!(snippet(&v, "how is my cat", "Talks/2026-12.md"), RELATED);
    // the same through the command the spoken-question program runs
    if !cfg!(feature = "testhook") {
        panic!("this test gives Sarina a made-up Heimdall lock, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
    }
    let home = top.dir("home");
    let out = Command::new(env!("CARGO_BIN_EXE_sarina-rs"))
        .args(["vault-search", "--path", top.0.join("vault").to_str().unwrap(), "--", "how is my cat"])
        .current_dir(&home)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("SARINA_CONTAINED_PATH", top.0.join("no-lock"))
        .env("SARINA_TRUST_DIR", top.0.join("no-trust"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains(&format!("Talks/2026-12.md  [keywords, recent]\n  {RELATED}\n")), "{text}");
}

#[test]
fn of_lines_holding_as_many_words_the_earliest_is_shown() {
    let top = Top::new("snippet-tie");
    // the first line holds "cat" only inside "catalogue"; the second and third one whole word each
    let note = "# Pets\nthe catalogue came\nthe cat slept all day\nthe dog barked at noon\nnothing else\n";
    let v = vault(&top, &[("Pets.md", note)]);
    assert_eq!(snippet(&v, "cat dog", "Pets.md"), "the cat slept all day");
    // a line holding both words is shown before either
    let v = vault(&top, &[("Pets.md", &format!("{note}the cat and the dog played\n"))]);
    assert_eq!(snippet(&v, "cat dog", "Pets.md"), "the cat and the dog played");
    // of as many words the one that fewer notes hold tells more, wherever its line stands
    let others = [("Pets.md", note), ("Cats.md", "a cat\n"), ("More.md", "one more cat\n")];
    let v = vault(&top, &others);
    assert_eq!(snippet(&v, "cat dog", "Pets.md"), "the dog barked at noon");
    let v = vault(&top, &[("Pets.md", "# Pets\nthe dog and the cat\nthe dog and the parrot\n"), others[1], others[2]]);
    assert_eq!(snippet(&v, "cat dog parrot", "Pets.md"), "the dog and the parrot");
    std::fs::remove_file(top.0.join("vault/Cats.md")).unwrap();
    std::fs::remove_file(top.0.join("vault/More.md")).unwrap();
    // a word counts once however often a line holds it
    let note = "# Pets\ncat cat cat\nthe dog and the cat\n";
    let v = vault(&top, &[("Pets.md", note)]);
    assert_eq!(snippet(&v, "the cat and the dog", "Pets.md"), "the dog and the cat");
}

#[test]
fn with_no_whole_word_in_any_line_the_choice_is_gos() {
    let top = Top::new("snippet-fallback");
    // found by its title; in the body "cat" is only inside other words: the first such line, as Go showed
    let v = vault(&top, &[("Cat.md", "# Cat\nnothing here\nthe catalogue arrived\nconcatenated later\n")]);
    assert_eq!(snippet(&v, "cat", "Cat.md"), "the catalogue arrived");
    // not even inside a word: the first line that is not a heading
    let v = vault(&top, &[("Cat.md", "# Cat\n\nnothing here\nsecond line\n")]);
    assert_eq!(snippet(&v, "cat", "Cat.md"), "nothing here");
    // the line shown is still cut at 200 characters
    let long = format!("the cat {}", "x".repeat(300));
    let v = vault(&top, &[("Cat.md", &format!("# Cat\nfirst line\n{long}\n"))]);
    assert_eq!(snippet(&v, "cat", "Cat.md"), format!("{}…", &long[..200]));
}
