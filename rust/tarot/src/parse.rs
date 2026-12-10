//! Go: `parse.go`: what was said about a card, as spoken or typed: "three of cups", "3 of cups reversed", "the hanged
//! man upside down", "queen of wands", "death", "major arcana thirteen", "XVI". Speech recognition is forgiving of
//! nothing, so near misses of the card words are accepted too ("sords", "pentacle").
//!
//! Where the Go program walked a map (whose order Go leaves to chance) the tables here are walked in the order they are
//! written, so the same words always name the same card.

use crate::deck::{deck, Card, RANKS, SUITS};
use crate::words;
use sarina::gotext;

pub(crate) const REVERSED: &[&str] = &["reversed", "reverse", "upside down", "upsidedown", "inverted", "flipped", "backwards"];
pub(crate) const UPRIGHT: &[&str] = &["upright", "right way up", "right side up", "straight"];
/// Words that say nothing about which card it is ("I just drew the ...").
const FILLER: &[&str] = &[
    "i", "ive", "just", "drew", "draw", "drawn", "got", "get", "pulled", "pull", "have", "has", "it", "its", "is", "was", "card", "cards",
    "my", "next", "one", "a", "an", "the", "of", "then", "and", "um", "uh", "okay", "ok", "so", "this", "that", "time", "tarot",
];

const NUMBER_WORDS: &[(&str, i64)] = &[
    ("zero", 0),
    ("nought", 0),
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("thirteen", 13),
    ("fourteen", 14),
    ("fifteen", 15),
    ("sixteen", 16),
    ("seventeen", 17),
    ("eighteen", 18),
    ("nineteen", 19),
    ("twenty", 20),
    ("first", 1),
    ("second", 2),
    ("third", 3),
    ("fourth", 4),
    ("fifth", 5),
    ("sixth", 6),
    ("seventh", 7),
    ("eighth", 8),
    ("ninth", 9),
    ("tenth", 10),
];

/// A small number as speech recognition may write it, where only a number can stand: before "of" and a suit ("to of
/// cups" is the Two of Cups, "won of wands" the Ace).
pub(crate) const SOUND_ALIKES: &[(&str, u8)] = &[("won", 1), ("to", 2), ("too", 2), ("for", 4), ("ate", 8)];

pub(crate) const SUIT_WORDS: &[(&str, &str)] = &[
    ("wands", "wands"),
    ("wand", "wands"),
    ("rods", "wands"),
    ("rod", "wands"),
    ("staves", "wands"),
    ("staff", "wands"),
    ("staffs", "wands"),
    ("batons", "wands"),
    ("clubs", "wands"),
    ("cups", "cups"),
    ("cup", "cups"),
    ("chalices", "cups"),
    ("chalice", "cups"),
    ("hearts", "cups"),
    ("swords", "swords"),
    ("sword", "swords"),
    ("blades", "swords"),
    ("spades", "swords"),
    ("pentacles", "pentacles"),
    ("pentacle", "pentacles"),
    ("coins", "pentacles"),
    ("coin", "pentacles"),
    ("disks", "pentacles"),
    ("discs", "pentacles"),
    ("diamonds", "pentacles"),
];

pub(crate) const RANK_WORDS: &[(&str, &str)] = &[
    ("ace", "ace"),
    ("aces", "ace"),
    ("page", "page"),
    ("princess", "page"),
    ("knave", "page"),
    ("jack", "page"),
    ("knight", "knight"),
    ("prince", "knight"),
    ("queen", "queen"),
    ("king", "king"),
];

/// Each major's spoken forms, in the deck's order.
pub(crate) const MAJOR_NAMES: &[(&str, &[&str])] = &[
    ("the-fool", &["fool"]),
    ("the-magician", &["magician", "magus", "juggler"]),
    ("the-high-priestess", &["high priestess", "priestess", "papess", "popess"]),
    ("the-empress", &["empress"]),
    ("the-emperor", &["emperor"]),
    ("the-hierophant", &["hierophant", "high priest", "pope"]),
    ("the-lovers", &["lovers", "lover"]),
    ("the-chariot", &["chariot"]),
    ("strength", &["strength", "fortitude"]),
    ("the-hermit", &["hermit"]),
    ("wheel-of-fortune", &["wheel fortune", "wheel", "fortune"]),
    ("justice", &["justice"]),
    ("the-hanged-man", &["hanged man", "hanging man", "hung man", "hangman", "hanged"]),
    ("death", &["death"]),
    ("temperance", &["temperance"]),
    ("the-devil", &["devil"]),
    ("the-tower", &["tower"]),
    ("the-star", &["star", "stars"]),
    ("the-moon", &["moon"]),
    ("the-sun", &["sun"]),
    ("judgement", &["last judgment", "last judgement", "judgement", "judgment", "judgemental"]),
    ("the-world", &["world", "universe"]),
];

const MAJOR_WORDS: &[&str] = &["major", "arcana", "trump", "trumps", "key"];
const ROMAN: &[&str] = &[
    "xxi", "xx", "xix", "xviii", "xvii", "xvi", "xv", "xiv", "xiii", "xii", "xi", "x", "ix", "viii", "vii", "vi", "v", "iv", "iii", "ii",
    "i", "0",
];
/// Before "one" these make it a pronoun ("the first one"), not the number.
const ORDINALS: &[&str] = &["first", "second", "third", "fourth", "fifth", "next", "last", "another", "this", "that", "other", "final"];

/// What a phrase names: the card, whether it is reversed, and when it cannot tell, the cards it might be.
#[derive(Debug, Default)]
pub struct Parse {
    pub card: Option<&'static Card>,
    pub reversed: bool,
    pub candidates: Vec<&'static Card>,
    /// Why no card was named ("" when one was).
    pub problem: &'static str,
}

fn number_word(w: &str) -> Option<i64> {
    NUMBER_WORDS.iter().find(|(k, _)| *k == w).map(|(_, n)| *n)
}

fn suit_word(w: &str) -> Option<&'static str> {
    SUIT_WORDS.iter().find(|(k, _)| *k == w).map(|(_, v)| *v)
}

fn rank_word(w: &str) -> Option<&'static str> {
    RANK_WORDS.iter().find(|(k, _)| *k == w).map(|(_, v)| *v)
}

/// Go's `strconv.Atoi` of a word of digits.
fn digits(w: &str) -> Option<i64> {
    if w.is_empty() || !w.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    w.parse().ok()
}

fn roman(s: &str) -> i64 {
    let val = |b: u8| match b {
        b'i' => 1,
        b'v' => 5,
        b'x' => 10,
        _ => 0,
    };
    let b = s.as_bytes();
    let mut n = 0;
    for i in 0..b.len() {
        let v = val(b[i]);
        if i + 1 < b.len() && val(b[i + 1]) > v {
            n -= v;
        } else {
            n += v;
        }
    }
    n
}

/// Every spoken form of a major with its card's id, longest name first ("high priestess" before "priestess", "wheel
/// fortune" before "wheel"); names of one length keep the deck's order.
fn aliases() -> Vec<(&'static str, &'static str)> {
    let mut al: Vec<(&str, &str)> = MAJOR_NAMES.iter().flat_map(|(id, names)| names.iter().map(move |n| (*id, *n))).collect();
    al.sort_by_key(|(_, name)| std::cmp::Reverse(name.len()));
    al
}

/// The card's own words of what was said, lowered and with everything but letters, digits and spaces turned to spaces.
fn clean(said: &str) -> String {
    let lowered = gotext::to_lower(said).replace('-', " ");
    let mut out = String::with_capacity(lowered.len());
    let mut in_run = false;
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push(' ');
            in_run = true;
        }
    }
    out
}

/// Reads a spoken card name.
pub fn parse_card(said: &str) -> Parse {
    let d = deck();
    let by_id = |id: &str| d.card(id);
    let mut p = Parse::default();
    let (s, reversed) = words::replace(&clean(said), REVERSED);
    p.reversed = reversed;
    let (s, _) = words::replace(&s, UPRIGHT);
    let words: Vec<&str> = s.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        p.problem = "no card name was given";
        return p;
    }
    let joined = format!(" {} ", words.join(" "));

    // a major by name: whole words, longest name first
    let al = aliases();
    let plain_words: Vec<&str> = words.iter().copied().filter(|w| !FILLER.contains(w)).collect();
    let plain = format!(" {} ", plain_words.join(" "));
    for (id, name) in &al {
        let spaced = format!(" {name} ");
        if plain.contains(&spaced) || joined.contains(&spaced) {
            // "the star" is the major; "star" inside a minor phrase does not occur, so no conflict
            p.card = by_id(id);
            return p;
        }
    }

    // a minor: a rank and a suit, each possibly misheard
    let (mut rank, mut suit) = ("", "");
    let mut num: i64 = -1;
    // the word right before "of <suit>" is the card's rank: "First one is Ten of Swords" is the Ten, not the Ace that
    // "one" (in "first one") would make it
    let mut i = 1;
    while i + 1 < words.len() {
        if words[i] == "of" && suit_word(words[i + 1]).is_some() {
            let w = words[i - 1];
            if let Some(r) = rank_word(w) {
                rank = r;
            } else if let Some(n) = digits(w) {
                num = n;
            } else if let Some(n) = number_word(w) {
                num = n;
            } else if let Some((_, n)) = SOUND_ALIKES.iter().find(|(k, _)| *k == w) {
                num = i64::from(*n);
            }
            break;
        }
        i += 1;
    }
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        i += 1;
        // "first one", "next one", "the last one": a pronoun, not the number one
        if w == "one" && i >= 2 && ORDINALS.contains(&words[i - 2]) {
            continue;
        }
        if let (Some(r), true) = (rank_word(w), rank.is_empty()) {
            rank = r;
            continue;
        }
        if let (Some(st), true) = (suit_word(w), suit.is_empty()) {
            suit = st;
            continue;
        }
        if let (Some(n), true) = (digits(w), num < 0) {
            num = n;
            continue;
        }
        if let (Some(mut n), true) = (number_word(w), num < 0) {
            if w == "one" && i < words.len() && words[i] == "of" {
                num = 1;
                continue;
            }
            if w == "twenty" && i < words.len() {
                if let Some(m) = number_word(words[i]).filter(|m| *m < 10) {
                    n += m;
                    i += 1;
                }
            }
            num = n;
            continue;
        }
        if ROMAN.contains(&w) && num < 0 && words.len() <= 3 {
            num = roman(w);
            continue;
        }
    }
    // near misses for the card words that were not found exactly
    if suit.is_empty() || rank.is_empty() && num < 0 {
        for w in &words {
            if suit.is_empty() {
                if let Some(st) = nearest(w, SUIT_WORDS, 2) {
                    suit = st;
                    continue;
                }
            }
            if rank.is_empty() && num < 0 {
                if let Some(r) = nearest(w, RANK_WORDS, 1) {
                    rank = r;
                }
            }
        }
    }
    if rank.is_empty() && (1..=10).contains(&num) && !suit.is_empty() {
        rank = RANKS[num as usize - 1];
    }
    let has_major_word = words.iter().any(|w| MAJOR_WORDS.contains(w));
    if !rank.is_empty() && !suit.is_empty() {
        p.card = by_id(&format!("{rank}-of-{suit}"));
    } else if suit.is_empty() && rank.is_empty() && (0..=21).contains(&num) && (num > 10 || num == 0 || has_major_word) {
        // a bare number: a major arcana by its number ("thirteen", "XIII", "major arcana 3"); up to ten without "major"
        // it could also be a minor card, so it is asked about below
        match d.major(num) {
            Some(c) => p.card = Some(c),
            None => p.problem = "no major arcana has that number",
        }
    } else if !rank.is_empty() || (1..=10).contains(&num) {
        let r = if rank.is_empty() { RANKS[num as usize - 1] } else { rank };
        p.candidates.extend(SUITS.iter().filter_map(|st| by_id(&format!("{r}-of-{st}"))));
        if (0..=21).contains(&num) && rank.is_empty() {
            p.candidates.extend(d.major(num));
        }
        p.problem = "the suit was not clear";
    } else if !suit.is_empty() {
        p.candidates.extend(RANKS.iter().filter_map(|r| by_id(&format!("{r}-of-{suit}"))));
        p.problem = "the number or court rank was not clear";
    } else {
        // last try: a misheard major name
        let (mut best, mut best_d) = ("", 3);
        for (id, name) in &al {
            for w in &words {
                let dist = lev(w, name);
                if dist < best_d && name.len() > 3 && !name.contains(' ') {
                    (best, best_d) = (*id, dist);
                }
            }
        }
        if !best.is_empty() && best_d == 1 {
            // one letter off (a speech-recognition slip): that card
            p.card = by_id(best);
        } else if !best.is_empty() {
            p.candidates.extend(by_id(best));
            p.problem = "the name sounded close to this card";
        } else {
            p.problem = "no tarot card was recognised";
        }
    }
    p
}

/// The value of the key within `max` edits of `w` (keys of four or more letters only).
fn nearest(w: &str, table: &[(&'static str, &'static str)], max: usize) -> Option<&'static str> {
    if w.len() < 4 {
        return None;
    }
    let (mut best, mut best_d) = (None, max + 1);
    for (k, v) in table {
        if k.len() < 4 {
            continue;
        }
        let d = lev(w, k);
        if d < best_d {
            (best, best_d) = (Some(*v), d);
        }
    }
    best
}

/// The edit distance between `a` and `b`.
fn lev(a: &str, b: &str) -> usize {
    let (ra, rb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=rb.len()).collect();
    let mut cur = vec![0; rb.len() + 1];
    for i in 1..=ra.len() {
        cur[0] = i;
        for j in 1..=rb.len() {
            let cost = usize::from(ra[i - 1] != rb[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[rb.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(said: &str) -> String {
        parse_card(said).card.map_or_else(|| "nothing".to_owned(), |c| c.id.clone())
    }

    /// Go: TestSpokenNames.
    #[test]
    fn spoken_names() {
        let cases = [
            ("three of cups", "three-of-cups"),
            ("3 of cups", "three-of-cups"),
            ("Three of the cups", "three-of-cups"),
            ("queen of wands reversed", "queen-of-wands"),
            ("the hanged man upside down", "the-hanged-man"),
            ("death", "death"),
            ("the wheel of fortune", "wheel-of-fortune"),
            ("wheel", "wheel-of-fortune"),
            ("ace of pentacles", "ace-of-pentacles"),
            ("one of cups", "ace-of-cups"),
            ("ten of swords", "ten-of-swords"),
            ("page of sords", "page-of-swords"),
            ("knight of pentacle", "knight-of-pentacles"),
            ("XIII", "death"),
            ("thirteen", "death"),
            ("major arcana three", "the-empress"),
            ("twenty one", "the-world"),
            ("zero", "the-fool"),
            ("strength", "strength"),
            ("fortitude", "strength"),
            ("judgment", "judgement"),
            ("the last judgement", "judgement"),
            ("seven of chalices", "seven-of-cups"),
            ("two of coins", "two-of-pentacles"),
            ("king of rods", "king-of-wands"),
            ("I drew the tower", "the-tower"),
            ("hangman", "the-hanged-man"),
            ("the Magicien", "the-magician"),
            ("the high priestess", "the-high-priestess"),
            ("the hierophant", "the-hierophant"),
            ("The Star.", "the-star"),
            ("eight of swords", "eight-of-swords"),
        ];
        for (said, want) in cases {
            assert_eq!(id(said), want, "{said:?} ({})", parse_card(said).problem);
        }
        let reversed = [
            ("queen of wands reversed", true),
            ("the hanged man upside down", true),
            ("the hermit inverted", true),
            ("the sun", false),
            ("the sun upright", false),
        ];
        for (said, rev) in reversed {
            assert_eq!(parse_card(said).reversed, rev, "{said:?}");
        }
        let p = parse_card("three");
        assert!(p.card.is_none() && p.candidates.len() == 5, "a bare three is ambiguous (four Threes or the Empress): {p:?}");
        // Strength is 8 and Justice 11, as Waite numbers them
        for (said, want) in [("major arcana eight", "strength"), ("XI", "justice"), ("eleven", "justice"), ("trump 8", "strength")] {
            assert_eq!(id(said), want, "{said:?}");
        }
        let p = parse_card("eight");
        assert!(p.card.is_none() && p.candidates.len() == 5, "a bare eight: four Eights or Strength: {}", p.candidates.len());
        let p = parse_card("queen");
        assert!(p.card.is_none() && p.candidates.len() == 4, "a queen without a suit must be asked about");
        let p = parse_card("banana");
        assert!(p.card.is_none() && !p.problem.is_empty(), "not a card");
    }

    /// Go: TestTheRankBeforeOfIsTheCard.
    #[test]
    fn the_rank_before_of_is_the_card() {
        let cases = [
            ("First one is Ten of Swords.", "ten-of-swords"),
            ("Next one is the Queen of Cups", "queen-of-cups"),
            ("The last one was three of wands", "three-of-wands"),
            ("one of pentacles", "ace-of-pentacles"),
            ("Next card was Eight of Wands.", "eight-of-wands"),
            ("the second one is 7 of cups", "seven-of-cups"),
        ];
        for (said, want) in cases {
            assert_eq!(id(said), want, "{said:?}");
        }
    }

    /// Small numbers as speech recognition writes them, directly before "of" and a suit and nowhere else.
    #[test]
    fn numbers_as_they_sound_before_of_and_a_suit() {
        let cases = [
            ("to of cups", "two-of-cups"),
            ("too of wands", "two-of-wands"),
            ("for of swords", "four-of-swords"),
            ("ate of wands", "eight-of-wands"),
            ("won of pentacles", "ace-of-pentacles"),
            ("I drew the for of coins reversed", "four-of-pentacles"),
            ("next one is to of swords", "two-of-swords"),
            // a rank that is said wins, and the word before "of" is the card's
            ("this one is for the queen of cups", "queen-of-cups"),
            ("I went to the three of wands", "three-of-wands"),
        ];
        for (said, want) in cases {
            assert_eq!(id(said), want, "{said:?} ({})", parse_card(said).problem);
        }
        for said in ["to cups", "for cups", "I ate", "won", "a cup for me", "to the cups", "for of", "to of"] {
            assert_eq!(id(said), "nothing", "{said:?}");
        }
    }

    #[test]
    fn every_card_is_named_by_its_own_name() {
        for c in &deck().cards {
            assert_eq!(id(&c.name), c.id);
            let p = parse_card(&format!("I drew {}, upside-down!", c.name));
            assert_eq!(p.card.map(|x| x.id.as_str()), Some(c.id.as_str()));
            assert!(p.reversed);
        }
    }

    #[test]
    fn hostile_and_empty_input() {
        for said in ["", "   ", "!!!", "\u{0}\u{1}", "reversed", "upright"] {
            let p = parse_card(said);
            assert!(p.card.is_none() && p.problem == "no card name was given", "{said:?}: {p:?}");
        }
        // none of these may panic or name a card
        let long = "tower".repeat(20_000);
        for said in ["99999999999999999999999 of cups", "-1", "twenty twenty", "\u{130}\u{1f0cf} of", "xxii", "22", long.as_str()] {
            let _ = parse_card(said);
        }
        assert_eq!(id("99999999999999999999999 of cups"), "nothing");
        assert_eq!(parse_card("22").problem, "no tarot card was recognised");
        assert_eq!(parse_card("of cups").problem, "the number or court rank was not clear");
        assert_eq!(parse_card("of cups").candidates.len(), 14);
        assert_eq!(parse_card("towr").card.map(|c| c.id.as_str()), Some("the-tower"), "one letter off is that card");
        let p = parse_card("towxx");
        assert!(p.card.is_none() && p.candidates.len() == 1 && p.problem == "the name sounded close to this card", "{p:?}");
        assert_eq!(roman("xiv"), 14);
        assert_eq!(roman("0"), 0);
        assert_eq!(lev("kitten", "sitting"), 3);
    }
}
