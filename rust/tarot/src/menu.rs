//! Go: `menu.go`: the spread menu. When a reading is asked for without a spread, the window shows every spread with its
//! layout, and the person picks one by clicking it (the window runs `sarina-tarot begin SPREAD`) or by saying it (the
//! voice prefetch). Then the window turns to that spread's layout, so they can lay the cards out along with Sarina.
//!
//! `begin` takes its one argument from another program: only the menu's own eight spread names are accepted, anything
//! else is refused before any file is touched.

use crate::json;
use crate::reading::{mark_active, positions, since, unix_now, Reading, STEP_SECONDS};
use crate::store::Store;
use crate::tools::{tool_begin, Args};
use crate::view::{auto_show, write_view, Shown};
use crate::words;

/// The menu's order and numbering ("number three" picks the third).
pub const MENU_ORDER: [&str; 8] = ["yesno", "three", "situation", "mbs", "relationship", "horseshoe", "celtic", "free"];

/// A menu tile's title ("" for a name that is not on the menu).
pub fn menu_title(id: &str) -> &'static str {
    match id {
        "yesno" => "Yes or no",
        "three" => "Past, present, future",
        "situation" => "Situation, action, outcome",
        "mbs" => "Mind, body, spirit",
        "relationship" => "You, them, the relationship",
        "horseshoe" => "Horseshoe",
        "celtic" => "Celtic Cross",
        "free" => "Free pull",
        _ => "",
    }
}

fn menu_about(id: &str) -> &'static str {
    match id {
        "yesno" => "One card for a simple question: upright leans yes, reversed leans no.",
        "three" => "Where you come from, where you stand, and where it is heading.",
        "situation" => "What is going on, what you can do, and where that leads. Good for a decision.",
        "mbs" => "Your thoughts, your body and daily life, and your deeper self.",
        "relationship" => "Your side, the other person's side, and what is between you.",
        "horseshoe" => "Seven cards: past, present, hidden influences, obstacles, others, advice, outcome.",
        "celtic" => "Ten cards: the classic deep reading of a situation.",
        "free" => "Draw as many as feel right; the cards speak to each other.",
        _ => "",
    }
}

/// One spread on the menu.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuItem {
    pub id: String,
    pub title: String,
    pub about: String,
    pub positions: Vec<String>,
}

/// The spread menu as the window draws it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuView {
    pub mode: String,
    pub question: String,
    pub items: Vec<MenuItem>,
}

impl MenuView {
    pub fn to_json(&self) -> String {
        let items = self
            .items
            .iter()
            .map(|i| json::end(json::obj().str("id", &i.id).str("title", &i.title).str("about", &i.about).strs("positions", &i.positions)));
        json::end(json::obj().str("mode", &self.mode).str_omit("question", &self.question).raw("items", &json::array(items)))
    }
}

pub fn menu_view(mode: &str, question: &str) -> MenuView {
    let item = |id: &&str| MenuItem {
        id: (*id).to_owned(),
        title: menu_title(id).to_owned(),
        about: menu_about(id).to_owned(),
        positions: positions(id).iter().map(|p| (*p).to_owned()).collect(),
    };
    MenuView { mode: mode.to_owned(), question: question.to_owned(), items: MENU_ORDER.iter().map(item).collect() }
}

/// What Sarina is told instead of a new reading or the menu while a reading is open with cards in it (None: there is
/// none, a new one may start).
pub fn open_with_cards(r: &Reading) -> Option<String> {
    if !r.active || r.cards.is_empty() {
        return None;
    }
    Some(format!(
        concat!(
            "NOT STARTED: a reading is already open with {} card(s) in it ({}), and it was left as it is.\n",
            "NEXT STEP: Ask the owner in one short sentence whether to finish that reading first (then call tarot_finish), ",
            "set it aside (tarot_cancel), or carry on with it. Start another only after one of the two."
        ),
        r.cards.len(),
        crate::reading::spread_name(&r.spread)
    ))
}

/// Puts the spread menu up and keeps that the person is choosing (with their mode and question for when they pick).
pub fn show_menu(st: &Store, mode: &str, question: &str) -> String {
    if let Some(asks) = open_with_cards(&Reading::load(st)) {
        return asks;
    }
    let r = Reading { mode: mode.to_owned(), question: question.to_owned(), choosing: unix_now(), ..Reading::default() };
    if let Err(e) = r.save(st) {
        return format!("Could not keep the reading: {e}");
    }
    write_view(st, &Shown::Menu(menu_view(mode, question)));
    let mut b = String::from(auto_show(st));
    b.push_str(concat!(
        "NOT STARTED YET: the spread menu is on the owner's screen; they pick a spread by tapping it or saying it, and the reading starts by itself then. ",
        "The choices: yes or no (one card); three cards as past, present, future, or situation, action, outcome, or mind, body, spirit, or you, them and the relationship; ",
        "a horseshoe of seven; a Celtic Cross of ten; or a free pull.\n",
        "NEXT STEP: In one or two short spoken sentences, say they can tap a spread on the screen or tell you which one, naming a few of the choices. ",
        "Do not ask them to draw a card yet, do not pick a spread for them and do not start a lesson."
    ));
    b
}

impl Reading {
    /// Whether the menu is up and recent (ten minutes). A time further ahead of the clock than that (a file changed by
    /// hand) is no menu: it would otherwise be up until the clock got there.
    pub fn choosing(&self) -> bool {
        let step = STEP_SECONDS * 1_000_000_000;
        !self.active && self.choosing > 0 && (1 - step..step).contains(&since(self.choosing))
    }
}

const PICK_WORDS: &[(&str, usize)] = &[
    ("one", 1),
    ("first", 1),
    ("two", 2),
    ("second", 2),
    ("three", 3),
    ("third", 3),
    ("four", 4),
    ("fourth", 4),
    ("five", 5),
    ("fifth", 5),
    ("six", 6),
    ("sixth", 6),
    ("seven", 7),
    ("seventh", 7),
    ("eight", 8),
    ("eighth", 8),
];

/// Go's `numberPickRx`, on lowered text: the word of the first "number three" / "option 3" / "the third one" in it.
/// `\b(?:number|option|choice)\s+(\d|one|...|eight)\b|\bthe\s+(first|...|eighth)\s+(?:one|option|spread)\b`
fn number_pick(s: &str) -> Option<&str> {
    const CARDINALS: [&str; 8] = ["one", "two", "three", "four", "five", "six", "seven", "eight"];
    const ORDINALS: [&str; 8] = ["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth"];
    let b = s.as_bytes();
    // the place after at least one space from `i`
    let spaced = |i: usize| Some(words::skip_spaces(s, i)).filter(|j| *j > i);
    for i in 0..b.len() {
        if !words::boundary(b, i) {
            continue;
        }
        if let Some(lead) = ["number", "option", "choice"].iter().find(|w| b[i..].starts_with(w.as_bytes())) {
            if let Some(j) = spaced(i + lead.len()) {
                if b.get(j).is_some_and(u8::is_ascii_digit) && words::boundary(b, j + 1) {
                    return Some(&s[j..=j]);
                }
                if let Some(w) = CARDINALS.iter().find(|w| words::at(s, j, w)) {
                    return Some(w);
                }
            }
        }
        if b[i..].starts_with(b"the") {
            if let Some(j) = spaced(i + 3) {
                for w in ORDINALS {
                    if !b[j..].starts_with(w.as_bytes()) {
                        continue;
                    }
                    if let Some(k) = spaced(j + w.len()) {
                        if ["one", "option", "spread"].iter().any(|last| words::at(s, k, last)) {
                            return Some(w);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Go's `\byes\s*(or|-|/)?\s*no\b`, on lowered text.
fn yes_or_no(s: &str) -> bool {
    let b = s.as_bytes();
    let mut from = 0;
    while let Some(i) = s[from..].find("yes").map(|i| i + from) {
        from = i + 1;
        if !words::boundary(b, i) {
            continue;
        }
        let j = words::skip_spaces(s, i + 3);
        let joined = ["or", "-", "/"]
            .iter()
            .any(|sep| b[j..].starts_with(sep.as_bytes()) && words::at(s, words::skip_spaces(s, j + sep.len()), "no"));
        if joined || words::at(s, j, "no") {
            return true;
        }
    }
    false
}

/// Go's `\baction\b.*\boutcome\b`, on lowered text: "outcome" after "action" on one line.
fn action_then_outcome(s: &str) -> bool {
    s.split('\n').any(|line| words::find(line, "action", 0).is_some_and(|i| words::find(line, "outcome", i + "action".len()).is_some()))
}

/// Go's `spreadSaid`: the spread whose number on the menu or whose word is anywhere in the person's words, or "". Only
/// the tests use it, to hold its two halves against Go's patterns: the program acts on [`spread_named`] and
/// [`spread_chosen`], which ask for more than one loose word.
#[cfg(test)]
fn spread_said(said: &str) -> &'static str {
    let s = words::lower(said);
    menu_number(&s).unwrap_or_else(|| spread_words(&s))
}

/// The spread whose number on the menu the lowered text says ("number three", "the third one"); None when it says no
/// number or one that is not on the menu.
fn menu_number(s: &str) -> Option<&'static str> {
    let w = number_pick(s)?;
    let n = PICK_WORDS.iter().find(|(k, _)| *k == w).map_or_else(|| w.parse().unwrap_or(0), |(_, n)| *n);
    (1..=MENU_ORDER.len()).contains(&n).then(|| MENU_ORDER[n - 1])
}

/// The spread one of whose words is in the lowered text, or "".
fn spread_words(s: &str) -> &'static str {
    if words::has(s, &["mind", "spirit"]) {
        "mbs"
    } else if words::has(s, &["situation"]) || action_then_outcome(s) {
        "situation"
    } else if words::has(s, &["relationship", "you them", "you, them"]) {
        "relationship"
    } else if words::has(s, &["past", "future"]) {
        "three"
    } else if words::has(s, &["horseshoe", "horse shoe"]) {
        "horseshoe"
    } else if words::has(s, &["celtic", "ten card", "ten cards", "cross"]) {
        "celtic"
    } else if yes_or_no(s) {
        "yesno"
    } else if words::has(s, &["free", "as many"]) {
        "free"
    } else {
        ""
    }
}

/// The spread the words name, when they name it as a spread: Go's `spreadSaid` without the menu's numbers, and not
/// from one loose word. "Mind, body, spirit" and "past, present, future" are named by two of their three words ("never
/// mind" and "what does the future hold" name none), and no spread is named by a word that is someone's own ("my
/// relationship", "our situation").
pub fn spread_named(said: &str) -> &'static str {
    let s = words::lower(said);
    let t: Vec<&str> = s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let count = |names: &[&str]| names.iter().filter(|n| t.contains(n)).count();
    let own = |name: &str| {
        t.iter().position(|w| *w == name).is_some_and(|i| i > 0 && ["my", "our", "your", "his", "her", "their"].contains(&t[i - 1]))
    };
    let sp = spread_words(&s);
    let named = match sp {
        "mbs" => count(&["mind", "body", "spirit"]) >= 2,
        "three" => count(&["past", "present", "future"]) >= 2,
        "situation" | "relationship" => !own(sp),
        _ => true,
    };
    if named {
        sp
    } else {
        ""
    }
}

/// The spread the words choose, and say nothing else: a spread that is named ([`spread_named`]), or with the menu up its
/// number on the menu ("number three", "the third one"), and around it only words that choose ("let's do", "I'd like
/// the", "please"). "What does the future hold" and "I'm thinking about my relationship" choose none.
pub fn spread_chosen(said: &str, menu_up: bool) -> &'static str {
    const AROUND: [&str; 61] = [
        "ok", "okay", "um", "uh", "oh", "so", "and", "then", "now", "well", "right", "alright", "yes", "yeah", "sarina", "actually",
        "instead", "lets", "let", "us", "do", "try", "go", "with", "for", "have", "take", "pick", "choose", "want", "like", "id", "ill",
        "i", "we", "would", "will", "can", "could", "how", "about", "make", "it", "give", "me", "the", "a", "an", "one", "spread",
        "reading", "layout", "please", "thanks", "this", "time", "pull", "card", "cards", "or", "of",
    ];
    const NAMES: [&str; 21] = [
        "yes",
        "no",
        "past",
        "present",
        "future",
        "situation",
        "action",
        "outcome",
        "mind",
        "body",
        "spirit",
        "you",
        "them",
        "relationship",
        "horseshoe",
        "horse",
        "shoe",
        "celtic",
        "cross",
        "ten",
        "free",
    ];
    const FREE: [&str; 7] = ["as", "many", "feel", "feels", "want", "like", "pull"];
    const NUMBERS: [&str; 3] = ["number", "option", "choice"];
    let s = words::lower(said).replace(['\'', '\u{2019}'], "");
    let picked = if menu_up { menu_number(&s) } else { None };
    let sp = picked.unwrap_or_else(|| spread_named(&s));
    // "as many as feel right", "as many as I like": the words after "as many" belong to the free pull's name
    let as_many = sp == "free" && words::has(&s, &["as many"]);
    let chooses = |w: &str| {
        AROUND.contains(&w)
            || NAMES.contains(&w)
            || (as_many && FREE.contains(&w))
            || (picked.is_some()
                && (NUMBERS.contains(&w) || PICK_WORDS.iter().any(|(k, _)| *k == w) || matches!(w.as_bytes(), [b'1'..=b'8'])))
    };
    if s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).all(chooses) {
        sp
    } else {
        ""
    }
}

/// Go's `readingAskRx`: whether the words ask for a reading ("let's pull some cards", "a tarot reading", "do a spread").
/// `\b(pull(ing)?|draw(ing)?|do(ing)?|lay(ing)?( out)?|read(ing)?|play(ing)?)\b.{0,30}\b(tarot|cards?)\b`
/// `|\btarot (reading|cards?|spread)\b|\b(do|start|have) (a|some) (tarot|reading|spread)\b`
pub fn asks_for_reading(said: &str) -> bool {
    const VERBS: [&str; 12] = ["pulling", "pull", "drawing", "draw", "doing", "do", "laying", "lay", "reading", "read", "playing", "play"];
    const SECOND: [&str; 18] = [
        "do a tarot",
        "do a reading",
        "do a spread",
        "do some tarot",
        "do some reading",
        "do some spread",
        "start a tarot",
        "start a reading",
        "start a spread",
        "start some tarot",
        "start some reading",
        "start some spread",
        "have a tarot",
        "have a reading",
        "have a spread",
        "have some tarot",
        "have some reading",
        "have some spread",
    ];
    let s = words::lower(said);
    if words::has(&s, &["tarot reading", "tarot card", "tarot cards", "tarot spread"]) || words::has(&s, &SECOND) {
        return true;
    }
    // a verb, then at most thirty characters on the same line, then "tarot", "card" or "cards"
    let b = s.as_bytes();
    let near = |end: usize| {
        ["tarot", "cards", "card"].iter().any(|target| {
            let mut from = end;
            while let Some(t) = words::find(&s, target, from) {
                let gap = &s[end..t];
                if gap.contains('\n') {
                    return false;
                }
                if gap.chars().count() <= 30 {
                    return true;
                }
                from = t + 1;
            }
            false
        })
    };
    for i in 0..b.len() {
        if !words::boundary(b, i) {
            continue;
        }
        for verb in VERBS {
            if !words::at(&s, i, verb) {
                continue;
            }
            let end = i + verb.len();
            if near(end) || (verb.starts_with("lay") && words::at(&s, end, " out") && near(end + 4)) {
                return true;
            }
        }
    }
    false
}

/// Go's `notReadingRx`: words that are about tarot but not about starting a reading.
pub fn not_a_reading(said: &str) -> bool {
    const WORDS: [&str; 12] = [
        "lesson",
        "quiz",
        "teach me about",
        "teach me what",
        "journal",
        "progress",
        "card of the day",
        "daily card",
        "setting",
        "settings",
        "reversal",
        "reversals",
    ];
    words::has(&words::lower(said), &WORDS)
}

/// Words that have "tarot" or "cards" after "do", "read" or "play" and still do not ask for a reading, so the menu
/// must not go up for them (not in Go, whose pattern took "how am I doing with tarot" for a request): a question about
/// tarot ("how do I read tarot cards", "what do the cards mean"), a sentence that says no ("I don't want to do tarot"),
/// and a game of cards ("let's play cards": "play" counts only with the word "tarot"). "How about", "what about" and
/// "why don't we" are ways of asking for one. The first words decide; a "let's" later in a sentence that began as a
/// question is left to Sarina, who can still start the reading with `tarot_begin`.
pub fn asks_about(said: &str) -> bool {
    const OPENERS: [&str; 17] = [
        "how", "hows", "what", "whats", "why", "when", "where", "who", "whos", "which", "whose", "is", "are", "was", "were", "does", "did",
    ];
    // "do a reading" and "have a reading" ask for one; "do you ...", "have I ..." ask about one
    const ASKED_OF: [&str; 8] = ["you", "i", "we", "they", "people", "tarot", "the", "cards"];
    const LEADS: [&str; 12] = ["ok", "okay", "so", "and", "um", "uh", "well", "hey", "oh", "sarina", "hmm", "but"];
    const NO: [&str; 13] = ["not", "dont", "didnt", "doesnt", "never", "wont", "cant", "no", "isnt", "wasnt", "without", "stop", "neither"];
    let s = words::lower(said).replace(['\'', '\u{2019}'], "");
    let tokens: Vec<&str> = s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let first = tokens.iter().position(|w| !LEADS.contains(w)).unwrap_or(tokens.len());
    let t = &tokens[first..];
    let suggests = matches!(t, ["how" | "what", "about", ..] | ["why", "dont", "we" | "you", ..] | ["why", "not", ..]);
    if suggests {
        return false;
    }
    let game = t.iter().any(|w| ["play", "playing", "played"].contains(w)) && !t.contains(&"tarot");
    let question = match t {
        ["do" | "have" | "has", second, ..] => ASKED_OF.contains(second),
        ["tell", "me", "about" | "what" | "how" | "why", ..] | ["explain", ..] => true,
        [first, ..] => OPENERS.contains(first),
        [] => false,
    };
    question || t.iter().any(|w| NO.contains(w)) || game
}

/// Starts the reading for a spread picked off the menu (clicked or said): the mode and question kept with the menu.
pub fn begin_picked(st: &Store, spread: &str) -> String {
    let r = Reading::load(st);
    let args = Args::of(&[("spread", spread), ("mode", &r.mode), ("question", &r.question), ("said", menu_title(spread))]);
    tool_begin(st, &args).0
}

/// `sarina-tarot begin SPREAD`, run by the window when a spread on the menu is clicked: what to print, or the usage line
/// for anything but one of the menu's own spread names.
pub fn begin_command(st: &Store, args: &[String]) -> Result<String, String> {
    let [spread] = args else { return Err(begin_usage()) };
    if !MENU_ORDER.contains(&spread.as_str()) {
        return Err(begin_usage());
    }
    let _one_writer = st.lock();
    let out = begin_picked(st, spread);
    mark_active(st);
    Ok(out.split("\nNEXT STEP").next().unwrap_or_default().to_owned())
}

fn begin_usage() -> String {
    format!("usage: sarina-tarot begin {}", MENU_ORDER.join("|"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Scratch;
    use crate::tools::args;
    use sarina::goregexp;

    /// Go: TestNoReadingStartsUntilASpreadIsChosen.
    #[test]
    fn no_reading_starts_until_a_spread_is_chosen() {
        let t = Scratch::new("menu-first");
        for a in [args(&[("mode", "read")]), args(&[("spread", "three"), ("said", "let's do a three card")])] {
            let (out, _) = tool_begin(&t.store, &a);
            let v = t.store.read_state("view.json").unwrap();
            let r = Reading::load(&t.store);
            let items = json::list(json::member(&v, "menu").unwrap(), "items").len();
            assert!(
                !r.active && r.choosing() && json::text(&v, "kind") == Some("menu") && items == 8 && out.contains("spread menu"),
                "{r:?}\n{out}"
            );
        }
        tool_begin(&t.store, &args(&[("spread", "mbs"), ("said", "mind body spirit please")]));
        let r = Reading::load(&t.store);
        assert!(r.active && r.spread == "mbs" && !r.choosing(), "{r:?}");
    }

    /// Go: the `spreadSaid` table of TestTheSpreadIsPickedByVoiceOrClick.
    #[test]
    fn the_spread_said() {
        // "number two" is the menu's second tile; the Go test also allowed "situation" there, which the Go program never gave
        let cases = [
            ("number two", "three"),
            ("the third one", "situation"),
            ("past present future", "three"),
            ("a yes or no", "yesno"),
            ("horseshoe", "horseshoe"),
            ("three cards", ""),
        ];
        for (said, want) in cases {
            assert_eq!(spread_said(said), want, "{said:?}");
        }
        let more = [
            ("Option 7", "celtic"),
            ("choice eight", "free"),
            ("the first spread", "yesno"),
            ("number 9", ""),
            ("number 12", ""),
            ("Let's do mind, body, spirit.", "mbs"),
            ("you, them and us", "relationship"),
            ("action and then the outcome", "situation"),
            ("outcome of the action", ""),
            ("the Celtic Cross", "celtic"),
            ("ten cards please", "celtic"),
            ("yes/no", "yesno"),
            ("yes - no", "yesno"),
            ("yes or not", ""),
            ("as many as I like", "free"),
            ("a horse shoe", "horseshoe"),
            ("three card spread", ""),
            ("", ""),
        ];
        for (said, want) in more {
            assert_eq!(spread_said(said), want, "{said:?}");
        }
    }

    /// A spread is taken only from words that name it as a choice, never from one loose word of a sentence.
    #[test]
    fn a_spread_is_chosen_only_by_words_that_choose_it() {
        let chosen = [
            ("mind, body, spirit", "mbs"),
            ("Let's do mind, body, spirit.", "mbs"),
            ("actually, let's do mind, body, spirit", "mbs"),
            ("mind and spirit", "mbs"),
            ("past, present, future", "three"),
            ("the past and future one please", "three"),
            ("situation, action, outcome", "situation"),
            ("the situation spread", "situation"),
            ("action and outcome", "situation"),
            ("the relationship spread", "relationship"),
            ("the relationship", "relationship"),
            ("I'd like the relationship one", "relationship"),
            ("you, them", "relationship"),
            ("a horseshoe please", "horseshoe"),
            ("horse shoe", "horseshoe"),
            ("the Celtic Cross", "celtic"),
            ("can we do the celtic cross", "celtic"),
            ("ten cards please", "celtic"),
            ("a yes or no", "yesno"),
            ("yes/no", "yesno"),
            ("free pull", "free"),
            ("as many as I like", "free"),
            ("okay, I'll take the horseshoe", "horseshoe"),
        ];
        for (said, want) in chosen {
            assert_eq!(spread_chosen(said, true), want, "{said:?} with the menu up");
            assert_eq!(spread_chosen(said, false), want, "{said:?}");
        }
        // the menu's numbers count only while the menu is up
        for (said, want) in
            [("number two", "three"), ("the third one", "situation"), ("Option 7", "celtic"), ("okay, number 4 please", "mbs")]
        {
            assert_eq!(spread_chosen(said, true), want, "{said:?}");
            assert_eq!(spread_chosen(said, false), "", "{said:?} with no menu up");
        }
        let not_chosen = [
            "what does the future hold",
            "what's in my past",
            "back to the future",
            "play back to the future",
            "the past is the past",
            "I'm thinking about my relationship",
            "my relationship is fine",
            "our situation",
            "the situation is bad",
            "what a situation",
            "never mind",
            "do you mind",
            "I don't mind",
            "mind the gap",
            "mind",
            "that's the spirit",
            "the spirit of christmas",
            "cross the road",
            "I'm cross with you",
            "celtic music",
            "play some celtic music",
            "free bird",
            "is it free",
            "I feel free",
            "yes no maybe",
            "number 9",
            "number one the sun",
            "three card spread",
            "the future",
            "",
        ];
        for said in not_chosen {
            assert_eq!(spread_chosen(said, true), "", "{said:?} with the menu up");
            assert_eq!(spread_chosen(said, false), "", "{said:?}");
        }
        // named with a request for a reading: the name as a spread, not someone's own situation or one loose word
        for (said, want) in [
            ("let me read the cards, a celtic cross", "celtic"),
            ("pull some cards, mind body spirit", "mbs"),
            ("do a tarot reading, situation action outcome", "situation"),
            ("a tarot reading on the relationship spread", "relationship"),
            ("draw a card, yes or no", "yesno"),
            ("can you read my cards, I'm worried about my relationship", ""),
            ("do a tarot reading about my situation at work", ""),
            ("read my cards with an open mind", ""),
            ("pull some cards about my future", ""),
        ] {
            assert_eq!(spread_named(said), want, "{said:?}");
        }
    }

    #[test]
    fn the_menu_lists_the_eight_spreads() {
        let m = menu_view("learn", "work?");
        assert_eq!(m.items.len(), 8);
        assert!(m.items.iter().all(|i| !i.title.is_empty() && !i.about.is_empty()));
        assert_eq!(m.items[1].positions, ["Past", "Present", "Future"]);
        assert!(m.items[7].positions.is_empty());
        let text = m.to_json();
        assert!(text.starts_with(r#"{"mode":"learn","question":"work?","items":[{"id":"yesno","title":"Yes or no","about":"#), "{text}");
        assert!(text.ends_with(r#""positions":[]}]}"#), "a free pull's places are an empty list, never null: {text}");
        assert_eq!(menu_title("day"), "", "the card of the day is not on the menu");
    }

    #[test]
    fn the_menu_does_not_replace_a_reading_with_cards() {
        let t = Scratch::new("menu-open");
        tool_begin(&t.store, &args(&[("spread", "free")]));
        crate::tools::tool_card(&t.store, &args(&[("card", "the sun")]));
        let before = std::fs::read(t.store.state.join("reading.json")).unwrap();
        let out = show_menu(&t.store, "read", "");
        assert!(out.starts_with("NOT STARTED: a reading is already open with 1 card(s) in it (a free pull)"), "{out}");
        assert!(out.contains("\nNEXT STEP: Ask the owner"), "{out}");
        // and the window's click on a spread (a menu left on the screen from before) does not replace it either
        let out = begin_command(&t.store, &["celtic".to_owned()]).unwrap();
        assert!(out.starts_with("NOT STARTED: a reading is already open") && !out.contains("NEXT STEP"), "{out}");
        assert_eq!(std::fs::read(t.store.state.join("reading.json")).unwrap(), before);
        assert!(Reading::load(&t.store).active);
        // one without cards may be replaced, and so may one that is over
        assert_eq!(open_with_cards(&Reading { active: true, ..Reading::default() }), None);
        assert_eq!(open_with_cards(&Reading { cards: Reading::load(&t.store).cards, ..Reading::default() }), None);
        // the menu lapses after ten minutes
        let old = Reading { choosing: unix_now() - STEP_SECONDS - 1, ..Reading::default() };
        assert!(!old.choosing() && Reading { choosing: unix_now() - 5, ..Reading::default() }.choosing());
        assert!(!Reading { active: true, choosing: unix_now(), ..Reading::default() }.choosing());
    }

    #[test]
    fn asking_about_tarot_is_not_asking_for_a_reading() {
        for said in [
            "how am I doing with tarot",
            "How's my tarot going?",
            "how do I read tarot cards",
            "what do tarot cards mean",
            "what's a tarot spread",
            "why do people read tarot cards",
            "who does tarot readings",
            "is a tarot reading any use",
            "do you know how to read tarot cards",
            "do the cards ever lie",
            "have you read tarot cards before",
            "tell me about tarot cards",
            "explain the tarot spread",
            "okay so how am i doing with tarot",
            "I don't want to do tarot",
            "I didn't draw any cards",
            "no tarot cards today",
            "never mind the tarot reading",
            "stop the tarot reading",
            "let's play cards",
            "I was playing cards with friends",
            "we played cards all night",
        ] {
            assert!(asks_about(said), "{said:?}");
        }
        for said in [
            "let's pull some cards",
            "I was thinking of pulling some tarot cards",
            "do a tarot reading",
            "do a tarot reading for me please",
            "have a tarot reading ready",
            "can you do a tarot reading for me",
            "could we do a tarot reading",
            "shall we draw some cards",
            "how about a tarot reading",
            "what about pulling some cards",
            "why don't we pull some cards",
            "why not do a tarot reading",
            "okay, let me draw a card",
            "let's play tarot cards",
            "I want a tarot reading",
            "tarot reading please",
            "",
            "sarina",
        ] {
            assert!(!asks_about(said), "{said:?}");
        }
    }

    /// Go: the click half of TestTheSpreadIsPickedByVoiceOrClick, with the hostile arguments a window could be made to pass.
    #[test]
    fn begin_takes_only_the_menus_own_names() {
        let t = Scratch::new("begin");
        show_menu(&t.store, "learn", "work");
        let out = begin_command(&t.store, &["celtic".to_owned()]).unwrap();
        assert!(out.contains("A tarot reading has started: a Celtic Cross (ten cards)") && !out.contains("NEXT STEP"), "{out}");
        let r = Reading::load(&t.store);
        assert!(r.spread == "celtic" && r.mode == "learn" && r.question == "work", "{r:?}");
        assert!(t.store.state.join(crate::reading::ACTIVE_FILE).exists(), "the window's begin writes the live marker");

        let before = std::fs::read(t.store.state.join("reading.json")).unwrap();
        let hostile: [&[&str]; 12] = [
            &["rm -rf"],
            &[],
            &["celtic", "free"],
            &["day"],
            &["Celtic"],
            &["celtic\n"],
            &[" celtic"],
            &["../../etc/passwd"],
            &["--help"],
            &["celtic; rm -rf ~"],
            &["$(reboot)"],
            &["\u{0}"],
        ];
        for bad in hostile {
            let bad: Vec<String> = bad.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(
                begin_command(&t.store, &bad).unwrap_err(),
                "usage: sarina-tarot begin yesno|three|situation|mbs|relationship|horseshoe|celtic|free",
                "{bad:?}"
            );
        }
        assert_eq!(std::fs::read(t.store.state.join("reading.json")).unwrap(), before, "a refused argument changes nothing");
    }

    /// Words from a small vocabulary, joined in every way the patterns care about: the hand-written matchers must agree
    /// with the Go patterns (compiled by the library's Go-regexp translation) on every one.
    pub(crate) fn corpus() -> Vec<String> {
        const VOCAB: [&str; 78] = [
            "pull",
            "pulling",
            "pulled",
            "draw",
            "drawing",
            "do",
            "doing",
            "lay",
            "laying",
            "out",
            "read",
            "reading",
            "readings",
            "play",
            "playing",
            "tarot",
            "tarots",
            "card",
            "cards",
            "cardboard",
            "spread",
            "start",
            "have",
            "a",
            "some",
            "the",
            "number",
            "option",
            "choice",
            "one",
            "two",
            "three",
            "eight",
            "eighteen",
            "nine",
            "1",
            "8",
            "9",
            "12",
            "first",
            "third",
            "eighth",
            "mind",
            "spirit",
            "situation",
            "action",
            "outcome",
            "relationship",
            "you",
            "them",
            "past",
            "future",
            "horseshoe",
            "horse",
            "shoe",
            "celtic",
            "ten",
            "cross",
            "yes",
            "or",
            "no",
            "not",
            "free",
            "as",
            "many",
            "lesson",
            "quiz",
            "teach",
            "me",
            "about",
            "what",
            "journal",
            "progress",
            "of",
            "day",
            "daily",
            "settings",
            "reversal",
        ];
        const SEPS: [&str; 9] = [" ", " ", " ", "  ", ", ", "\n", "-", "/", ""];
        let mut out: Vec<String> = Vec::new();
        // a small generator of its own, so the corpus is the same on every run
        let mut seed: u64 = 0x5eed_0001;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % n
        };
        for _ in 0..20_000 {
            let mut s = String::new();
            for i in 0..1 + next(7) {
                if i > 0 {
                    s.push_str(SEPS[next(SEPS.len())]);
                }
                s.push_str(VOCAB[next(VOCAB.len())]);
            }
            if next(9) == 0 {
                s = s.to_uppercase();
            }
            out.push(s);
        }
        // the gap of at most thirty characters, at its edges, with characters of more than one byte, and across a line end
        for gap in [0, 1, 28, 29, 30, 31, 32, 60] {
            out.push(format!("pull{}cards", " ".repeat(gap)));
            out.push(format!("lay out{}tarot", " ".repeat(gap)));
            out.push(format!("laying out{}tarot", "\u{e9}".repeat(gap)));
            out.push(format!("draw {}\ncards", "x".repeat(gap)));
            out.push(format!("draw {} cards and more cards", "x".repeat(gap)));
        }
        out
    }

    #[test]
    fn the_matchers_agree_with_the_go_patterns() {
        let number_pick_rx = goregexp::compile(r"(?i)\b(?:number|option|choice)\s+(\d|one|two|three|four|five|six|seven|eight)\b|\bthe\s+(first|second|third|fourth|fifth|sixth|seventh|eighth)\s+(?:one|option|spread)\b").unwrap();
        let spread_rx: Vec<(&str, _)> = [
            ("mbs", r"(?i)\bmind\b|\bspirit\b"),
            ("situation", r"(?i)\bsituation\b|\baction\b.*\boutcome\b"),
            ("relationship", r"(?i)\brelationship\b|\byou,? them\b"),
            ("three", r"(?i)\bpast\b|\bfuture\b"),
            ("horseshoe", r"(?i)\bhorse ?shoe\b"),
            ("celtic", r"(?i)\bceltic\b|\bten cards?\b|\bcross\b"),
            ("yesno", r"(?i)\byes\s*(or|-|/)?\s*no\b"),
            ("free", r"(?i)\bfree\b|\bas many\b"),
        ]
        .into_iter()
        .map(|(id, rx)| (id, goregexp::compile(rx).unwrap()))
        .collect();
        let reading_ask_rx = goregexp::compile(r"(?i)\b(pull(ing)?|draw(ing)?|do(ing)?|lay(ing)?( out)?|read(ing)?|play(ing)?)\b.{0,30}\b(tarot|cards?)\b|\btarot (reading|cards?|spread)\b|\b(do|start|have) (a|some) (tarot|reading|spread)\b").unwrap();
        let not_reading_rx = goregexp::compile(
            r"(?i)\b(lesson|quiz|teach me (about|what)|journal|progress|card of the day|daily card|settings?|reversals?)\b",
        )
        .unwrap();
        // Go's spreadSaid, with the patterns themselves
        let go_spread_said = |said: &str| -> &str {
            if let Some(m) = number_pick_rx.captures(said) {
                let w = format!("{}{}", m.get(1).map_or("", |g| g.as_str()), m.get(2).map_or("", |g| g.as_str())).to_lowercase();
                let n = PICK_WORDS
                    .iter()
                    .find(|(k, _)| *k == w)
                    .map_or_else(|| if w.len() == 1 { w.parse().unwrap_or(0) } else { 0 }, |(_, n)| *n);
                if (1..=MENU_ORDER.len()).contains(&n) {
                    return MENU_ORDER[n - 1];
                }
            }
            spread_rx.iter().find(|(_, rx)| rx.is_match(said)).map_or("", |(id, _)| id)
        };
        let corpus = corpus();
        let (mut picked, mut asked, mut not) = (0, 0, 0);
        for said in &corpus {
            assert_eq!(spread_said(said), go_spread_said(said), "spreadSaid {said:?}");
            assert_eq!(asks_for_reading(said), reading_ask_rx.is_match(said), "readingAskRx {said:?}");
            assert_eq!(not_a_reading(said), not_reading_rx.is_match(said), "notReadingRx {said:?}");
            picked += usize::from(!spread_said(said).is_empty());
            asked += usize::from(asks_for_reading(said));
            not += usize::from(not_a_reading(said));
        }
        // the corpus exercises both answers of every matcher
        for (name, hits) in [("spreadSaid", picked), ("readingAskRx", asked), ("notReadingRx", not)] {
            assert!(hits > 300 && hits < corpus.len() - 300, "{name}: {hits} of {}", corpus.len());
        }
    }

    #[test]
    fn asking_for_a_reading() {
        for said in [
            "I was thinking of pulling some tarot cards",
            "pull some tarot cards for me",
            "Let's draw a card",
            "can you read my cards",
            "a tarot reading please",
            "let's do a spread",
            "I'd like to lay out the cards",
        ] {
            assert!(asks_for_reading(said), "{said:?}");
        }
        for said in ["what does that mean?", "my graphics card is broken", "I pulled a muscle", "the reading was nice", "", "do"] {
            assert!(!asks_for_reading(said), "{said:?}");
        }
        assert!(not_a_reading("I want a tarot lesson") && not_a_reading("card of the day") && !not_a_reading("a reading"));
    }
}
