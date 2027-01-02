//! Every token of a text stays inside the table the embedding graph looks it up in: the last two ids of a text in the speech
//! tokens' (6563 rows), the others in the text tokens' (50276). Sound tags ("[chuckle]") are text tokens from 50257 on, so one
//! at the end of a sentence was past the table (SAR-8). No model is here: a small tokenizer stands in, with the model's own
//! ids for the marks and the tags; every other word gets the first id past the speech tokens'.

use sarina_voiced::engine::{text_ids, EOT};
use sarina_voiced::npy::Generator;
use sarina_voiced::text::{dress, sentences, tags_inside};
use tokenizers::Tokenizer;

const SPEECH_ROWS: i64 = 6563;
const TEXT_ROWS: i64 = 50276;
/// The tags of the model's tokenizer.json, from id 50257 on.
const TAGS: [&str; 19] = [
    "angry",
    "fear",
    "surprised",
    "whispering",
    "advertisement",
    "dramatic",
    "narration",
    "crying",
    "happy",
    "sarcastic",
    "clear throat",
    "sigh",
    "shush",
    "cough",
    "groan",
    "sniff",
    "gasp",
    "chuckle",
    "laugh",
];

fn tokenizer() -> Tokenizer {
    let marks = [("!", 0), (",", 11), (".", 13), ("?", 30), ("...", 986), ("?!", 12248), ("word", SPEECH_ROWS)];
    let tags = TAGS.iter().enumerate().map(|(i, t)| (format!("[{t}]"), 50257 + i as i64));
    let vocab: Vec<(String, i64)> = marks.iter().map(|(m, i)| (m.to_string(), *i)).chain(tags).collect();
    let words: Vec<String> = vocab.iter().map(|(w, i)| format!("{w:?}:{i}")).collect();
    let added: Vec<String> = vocab
        .iter()
        .filter(|(w, _)| w.starts_with('['))
        .map(|(w, i)| {
            format!(r#"{{"id":{i},"content":{w:?},"single_word":false,"lstrip":false,"rstrip":false,"normalized":true,"special":true}}"#)
        })
        .collect();
    let json = format!(
        r#"{{"version":"1.0","truncation":null,"padding":null,"added_tokens":[{}],"normalizer":null,"pre_tokenizer":{{"type":"Whitespace"}},
            "post_processor":null,"decoder":null,"model":{{"type":"WordLevel","vocab":{{{}}},"unk_token":"word"}}}}"#,
        added.join(","),
        words.join(",")
    );
    json.parse().expect("a tokenizer")
}

/// The ids of a text that the graph would look up past the end of a table.
fn past_the_table(tok: &Tokenizer, text: &str) -> Vec<i64> {
    let ids = text_ids(tok, text).expect("ids");
    let speech = ids.len().saturating_sub(2);
    let past = |(i, id): (usize, &i64)| *id >= if i < speech || *id == EOT as i64 { TEXT_ROWS } else { SPEECH_ROWS };
    ids.iter().enumerate().filter(|(i, id)| past((*i, id))).map(|(_, id)| *id).collect()
}

#[test]
fn a_tag_at_the_end_goes_into_the_sentence() {
    let tok = tokenizer();
    assert_eq!(past_the_table(&tok, "Very efficient. [chuckle]"), [50274], "the stand-in sees the fault");
    for (text, want) in [
        // at the end: after a mark, after a word, before the end of a pause
        ("Very efficient. [chuckle]", "Very efficient [chuckle]."),
        ("Is it? [chuckle]", "Is it [chuckle]?"),
        ("Very efficient [chuckle]", "Very efficient [chuckle]."),
        ("Well, wait... [chuckle] ", "Well, wait [chuckle]..."),
        ("It ate its own log?! [chuckle]", "It ate its own log? [chuckle]!"),
        // two tags keep their order
        ("Very efficient. [sigh] [chuckle]", "Very efficient [sigh] [chuckle]."),
        ("Very efficient![sigh][chuckle]", "Very efficient [sigh][chuckle]!"),
        // only tags: nothing to say
        ("[chuckle]", ""),
        (" [sigh] [chuckle] ", ""),
        // inside already: as it was
        ("So [chuckle] it ate its own log.", "So [chuckle] it ate its own log."),
        ("[chuckle] It ate its own log.", "[chuckle] It ate its own log."),
        ("Very efficient [chuckle].", "Very efficient [chuckle]."),
    ] {
        assert_eq!(tags_inside(text), want, "{text:?}");
        assert_eq!(past_the_table(&tok, want), [0i64; 0], "{text:?}");
    }
    for tag in TAGS {
        let text = tags_inside(&format!("Very efficient. [{tag}]"));
        assert_eq!(text, format!("Very efficient [{tag}]."));
        assert_eq!(past_the_table(&tok, &text), [0i64; 0], "{text:?}");
    }
    // brackets that are no tag of the model's are words
    assert_eq!(tags_inside("See [1]"), "See [1]");
    assert_eq!(tags_inside("See []"), "See []");
}

#[test]
fn a_joke_keeps_its_chuckle_inside_the_table() {
    let tok = tokenizer();
    let mut chuckles = 0;
    for seed in 0..40 {
        let spoken = dress("It ate its own log.", "joking", &mut Generator::new(seed));
        chuckles += spoken.contains("[chuckle]") as usize;
        assert_eq!(past_the_table(&tok, &spoken), [0i64; 0], "{spoken:?}");
    }
    assert!((15..35).contains(&chuckles), "{chuckles} of 40 jokes with a chuckle");
}

#[test]
fn what_the_service_says_is_never_empty_and_inside_the_table() {
    let tok = tokenizer();
    let table = [("haha".to_string(), "[laugh]".to_string())];
    for name in ["joking", "unsure", "urgent", "gentle", "serious"] {
        for text in ["Haha", "haha...", "Very funny, haha", "Very funny! Haha haha!", "It ate its own log. [chuckle]", "Well, wait..."] {
            let said = sentences(&format!("[{name}] {text}"), &table);
            assert_eq!(said.len(), 1, "{text:?}");
            for seed in 0..10 {
                let spoken = dress(&said[0].1, &said[0].0, &mut Generator::new(seed));
                assert!(!spoken.is_empty(), "{text:?} as {name}");
                assert_eq!(past_the_table(&tok, &spoken), [0i64; 0], "{spoken:?}");
            }
        }
    }
}
