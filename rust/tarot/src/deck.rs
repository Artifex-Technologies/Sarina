//! Go: `deck.go`: the 78 cards, built once from the two data files compiled into the program. `data/teach.json` holds
//! short modern keywords and the structure of the deck (own text); `data/waite.json` holds A. E. Waite's meanings from
//! "The Pictorial Key to the Tarot" (1911, public domain). Waite's picture descriptions, which the Go program carried
//! and never read, are not in the file any more. A reversed meaning Waite does not give stays empty: none is made up.

use crate::json;
use sarina::gojson::{self, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const TEACH_JSON: &str = include_str!("../data/teach.json");
const WAITE_JSON: &str = include_str!("../data/waite.json");

pub const SUITS: [&str; 4] = ["wands", "cups", "swords", "pentacles"];
pub const RANKS: [&str; 14] =
    ["ace", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "page", "knight", "queen", "king"];

/// One of the 78.
#[derive(Debug, Default)]
pub struct Card {
    /// "the-tower", "three-of-cups"
    pub id: String,
    /// "The Tower", "Three of Cups"
    pub name: String,
    pub major: bool,
    /// major: 0 to 21; minor: 1 to 10, page 11, knight 12, queen 13, king 14
    pub n: i64,
    /// minor: "ace" ... "king"
    pub rank: &'static str,
    /// minor: "wands", "cups", "swords", "pentacles"
    pub suit: &'static str,
    /// short modern keywords, upright and reversed (teach.json)
    pub up: String,
    pub rev: String,
    /// major: its place on the Fool's journey
    pub stage: String,
    /// Waite's 1911 meanings ("" where he gives none)
    pub waite_up: String,
    pub waite_rev: String,
}

/// What a suit stands for.
#[derive(Debug, Default)]
pub struct SuitInfo {
    pub element: String,
    pub theme: String,
    pub short: String,
}

/// The deck and the teaching notes that go with it.
#[derive(Debug, Default)]
pub struct Deck {
    /// The 22 major arcana in order, then each suit from Ace to King.
    pub cards: Vec<Card>,
    index: BTreeMap<String, usize>,
    suits: BTreeMap<String, SuitInfo>,
    numbers: BTreeMap<String, String>,
    courts: BTreeMap<String, String>,
    pub reversals: String,
    pub journey: String,
}

/// "wands" as "Wands".
pub fn titled(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

fn texts(v: &Value, key: &str) -> BTreeMap<String, String> {
    let of = json::member_or_null(v, key);
    json::members(of).iter().filter_map(|(k, v)| if let Value::String(s) = v { Some((k.clone(), s.clone())) } else { None }).collect()
}

fn build(teach_json: &str, waite_json: &str) -> Result<Deck, String> {
    let teach = gojson::parse(teach_json.as_bytes()).map_err(|e| format!("teach.json: {e}"))?;
    let waite = gojson::parse(waite_json.as_bytes()).map_err(|e| format!("waite.json: {e}"))?;
    let waite_of = |id: &str| {
        let w = json::member_or_null(&waite, id);
        (json::text_or_empty(w, "upright"), json::text_or_empty(w, "reversed"))
    };
    let mut d = Deck {
        numbers: texts(&teach, "numbers"),
        courts: texts(&teach, "courts"),
        reversals: json::text_or_empty(&teach, "reversals"),
        journey: json::text_or_empty(&teach, "journey"),
        ..Deck::default()
    };
    for (name, s) in json::members(json::member_or_null(&teach, "suits")) {
        let info = SuitInfo {
            element: json::text_or_empty(s, "element"),
            theme: json::text_or_empty(s, "theme"),
            short: json::text_or_empty(s, "short"),
        };
        d.suits.insert(name.clone(), info);
    }
    for m in json::list(&teach, "majors") {
        let id = json::text_or_empty(m, "id");
        let (waite_up, waite_rev) = waite_of(&id);
        d.cards.push(Card {
            name: json::text_or_empty(m, "name"),
            major: true,
            n: json::int(m, "n").unwrap_or(-1),
            up: json::text_or_empty(m, "up"),
            rev: json::text_or_empty(m, "rev"),
            stage: json::text_or_empty(m, "stage"),
            waite_up,
            waite_rev,
            id,
            ..Card::default()
        });
    }
    let minors = json::member_or_null(&teach, "minors");
    for suit in SUITS {
        for (i, rank) in RANKS.into_iter().enumerate() {
            let id = format!("{rank}-of-{suit}");
            let keywords = json::list(minors, &id);
            let word = |i: usize| if let Some(Value::String(s)) = keywords.get(i) { s.clone() } else { String::new() };
            let (waite_up, waite_rev) = waite_of(&id);
            d.cards.push(Card {
                name: format!("{} of {}", titled(rank), titled(suit)),
                n: i as i64 + 1,
                rank,
                suit,
                up: word(0),
                rev: word(1),
                waite_up,
                waite_rev,
                id,
                ..Card::default()
            });
        }
    }
    if d.cards.len() != 78 {
        return Err(format!("the deck has {} cards", d.cards.len()));
    }
    d.index = d.cards.iter().enumerate().map(|(i, c)| (c.id.clone(), i)).collect();
    Ok(d)
}

/// The deck. The data is part of the program, so a deck that does not build is a broken build: it stops the program
/// with the reason, as the Go program's `init` did (the tests build it).
pub fn deck() -> &'static Deck {
    static DECK: OnceLock<Deck> = OnceLock::new();
    DECK.get_or_init(|| build(TEACH_JSON, WAITE_JSON).unwrap_or_else(|e| panic!("sarina-tarot's own data is broken: {e}")))
}

/// A card by its id.
pub fn card(id: &str) -> Option<&'static Card> {
    deck().card(id)
}

impl Deck {
    pub fn card(&self, id: &str) -> Option<&Card> {
        self.index.get(id).map(|&i| &self.cards[i])
    }

    /// The major arcana card with this number.
    pub fn major(&self, n: i64) -> Option<&Card> {
        self.cards.iter().find(|c| c.major && c.n == n)
    }

    /// A suit's notes (empty ones for a name that is no suit).
    pub fn suit(&self, suit: &str) -> &SuitInfo {
        static NONE: SuitInfo = SuitInfo { element: String::new(), theme: String::new(), short: String::new() };
        self.suits.get(suit).unwrap_or(&NONE)
    }

    /// What a number ("ace" to "ten") means across the suits.
    pub fn number(&self, rank: &str) -> &str {
        self.numbers.get(rank).map_or("", String::as_str)
    }

    /// What a court rank ("page" to "king") stands for.
    pub fn court(&self, rank: &str) -> &str {
        self.courts.get(rank).map_or("", String::as_str)
    }
}

impl Card {
    /// Whether the card is a page, knight, queen or king.
    pub fn court(&self) -> bool {
        !self.major && self.n > 10
    }

    /// The card's keywords for one orientation.
    pub fn meaning(&self, reversed: bool) -> &str {
        if reversed {
            &self.rev
        } else {
            &self.up
        }
    }

    /// Waite's 1911 meaning for one orientation ("" when he gives none).
    pub fn waite_meaning(&self, reversed: bool) -> &str {
        if reversed {
            &self.waite_rev
        } else {
            &self.waite_up
        }
    }

    /// The card's name, with ", reversed" when it is.
    pub fn title(&self, reversed: bool) -> String {
        if reversed {
            format!("{}, reversed", self.name)
        } else {
            self.name.clone()
        }
    }

    /// Building blocks: why the card means what it means (for learning). `deck_name` is the person's own deck when the
    /// settings name one: only the note on Strength and Justice uses it.
    pub fn blocks(&self, deck_name: &str) -> Vec<String> {
        let d = deck();
        if self.major {
            let mut b = vec![
                format!("Major arcana number {}: a big life theme rather than a day-to-day event.", self.n),
                format!("Its place on the Fool's journey: {}.", self.stage),
            ];
            if self.id == "strength" || self.id == "justice" {
                b.push(strength_and_justice(deck_name));
            }
            return b;
        }
        let s = d.suit(self.suit);
        let mut b = vec![format!("Suit: {}, element {}: {}.", titled(self.suit), s.element, s.theme)];
        if self.court() {
            b.push(format!("{}: {}.", titled(self.rank), d.court(self.rank)));
        } else {
            b.push(format!("Number {}: {}.", self.rank, d.number(self.rank)));
        }
        b
    }
}

/// The note on the two cards whose numbers differ between decks.
fn strength_and_justice(deck_name: &str) -> String {
    if deck_name.is_empty() {
        "Strength is 8 and Justice 11 here, as in Waite's deck; some older decks swap the two.".to_owned()
    } else {
        format!("In the {deck_name} deck (as in Waite's) Strength is 8 and Justice 11; some older decks swap the two.")
    }
}

/// At most `n` bytes of whole sentences of `s`.
pub fn sentences(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_owned();
    }
    // Go cut at the byte; a cut inside a character moves back to its start
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let cut = &s[..end];
    match cut.rfind(". ") {
        Some(i) if i > n / 3 => cut[..=i].to_owned(),
        _ => format!("{}...", sarina::gotext::trim_space(cut)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go: TestTheDeckIsComplete.
    #[test]
    fn the_deck_is_complete() {
        let d = deck();
        assert_eq!(d.cards.len(), 78);
        for c in &d.cards {
            assert!(!c.up.is_empty() && !c.rev.is_empty() && !c.waite_up.is_empty(), "{} lacks a meaning", c.id);
            assert!(!c.major || !c.stage.is_empty(), "{} lacks its place on the journey", c.id);
            assert_eq!(d.card(&c.id).map(|x| &x.name), Some(&c.name));
        }
        assert_eq!(card("two-of-cups").unwrap().waite_rev, "", "Waite gives no reversed Two of Cups; none should be made up");
    }

    #[test]
    fn the_order_and_the_numbers_are_the_go_ones() {
        let d = deck();
        assert_eq!(d.cards[0].id, "the-fool");
        assert_eq!(d.cards[21].id, "the-world");
        assert_eq!(d.cards[22].id, "ace-of-wands");
        assert_eq!(d.cards[77].id, "king-of-pentacles");
        assert_eq!((card("strength").unwrap().n, card("justice").unwrap().n), (8, 11));
        assert_eq!(d.major(13).unwrap().id, "death");
        assert!(d.major(22).is_none() && card("nothing").is_none());
        let page = card("page-of-cups").unwrap();
        assert!(page.court() && page.n == 11 && page.name == "Page of Cups" && !card("ten-of-cups").unwrap().court());
        assert_eq!(d.suit("cups").element, "water");
        assert_eq!(d.suit("no suit").element, "");
        assert!(!d.number("five").is_empty() && !d.court("queen").is_empty() && d.number("page").is_empty());
        assert!(!d.journey.is_empty() && !d.reversals.is_empty());
    }

    #[test]
    fn the_dead_members_are_gone_from_the_data() {
        assert!(!WAITE_JSON.contains("\"picture\""), "Waite's picture descriptions were never read");
        assert!(!TEACH_JSON.contains("\"about\""));
    }

    #[test]
    fn broken_data_is_an_error_with_a_reason() {
        assert!(build("{", "{}").unwrap_err().starts_with("teach.json: "));
        assert!(build("{}", "[").unwrap_err().starts_with("waite.json: "));
        assert_eq!(build(r#"{"majors":[{"id":"the-fool"}]}"#, "{}").unwrap_err(), "the deck has 57 cards");
    }

    #[test]
    fn blocks_and_titles() {
        let tower = card("the-tower").unwrap();
        assert_eq!(tower.title(true), "The Tower, reversed");
        assert_eq!(tower.blocks("").len(), 2);
        let strength = card("strength").unwrap().blocks("");
        assert_eq!(strength[2], "Strength is 8 and Justice 11 here, as in Waite's deck; some older decks swap the two.");
        assert!(card("justice").unwrap().blocks("Marseille")[2].starts_with("In the Marseille deck (as in Waite's) Strength is 8"));
        let four = card("four-of-cups").unwrap().blocks("");
        assert!(four[0].starts_with("Suit: Cups, element water: ") && four[1].starts_with("Number four: "));
        assert!(card("queen-of-swords").unwrap().blocks("")[1].starts_with("Queen: "));
    }

    #[test]
    fn sentences_cut_at_a_sentence_or_a_character() {
        assert_eq!(sentences("Short.", 240), "Short.");
        assert_eq!(sentences("One sentence here. Another one that is long.", 30), "One sentence here.");
        assert_eq!(sentences("No sentence end in the first part of this", 12), "No sentence...");
        // the cut never lands inside a character
        assert_eq!(sentences("aaaa\u{e9}\u{e9}\u{e9}\u{e9}", 5), "aaaa...");
        assert_eq!(titled("wands"), "Wands");
        assert_eq!(titled(""), "");
    }
}
