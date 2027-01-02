//! Go: `learn.go`: the course (18 lessons, built from the teaching notes and the texts below) and how well each card is
//! known (`progress.json`). Familiarity is one Leitner box per card: a right answer moves a card up a box and further
//! away in time; a wrong one sends it back to the first box, so missed cards come back soon. Box 3 or higher counts as
//! "known well".
//!
//! The lessons keep their order for good: `next_lesson` in a person's progress file is an index into them. New lessons
//! are only ever added at the end.
//!
//! A progress file is read as untrusted data: a box or a lesson index out of range is brought into range (the Go program
//! stopped on one), a count below zero is zero, and counting never runs past the largest number.

use crate::deck::{deck, titled, Card, RANKS, SUITS};
use crate::json;
use crate::methods::{spread_about, SPREAD_ORDER};
use crate::store::Store;
use sarina::gojson::Value;
use sarina::gotime::Time;
use std::collections::{BTreeMap, BTreeSet};

const DAY: i64 = 24 * 3600;
/// How long a card waits in each box before it is asked again, in seconds.
pub const BOX_WAIT: [i64; 6] = [0, DAY, 3 * DAY, 7 * DAY, 14 * DAY, 30 * DAY];
/// A card in this box or a higher one is known well.
pub const KNOWN_BOX: i64 = 3;
const LAST_BOX: i64 = BOX_WAIT.len() as i64 - 1;

/// How well one card is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardProgress {
    pub box_: i64,
    /// when it is due again, in Unix seconds
    pub due: i64,
    /// times drawn in readings
    pub seen: i64,
    pub right: i64,
    pub partly: i64,
    pub wrong: i64,
}

/// The person's progress: every card met so far, the place in the course, the quiz question waiting for an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub cards: BTreeMap<String, CardProgress>,
    pub next_lesson: usize,
    /// the card asked about ("" when no question is waiting)
    pub quiz: String,
    pub quiz_reversed: bool,
}

impl CardProgress {
    fn from_json(v: &Value) -> CardProgress {
        let n = |key: &str| json::int(v, key).unwrap_or(0);
        let count = |key: &str| n(key).max(0);
        CardProgress {
            box_: n("box").clamp(0, LAST_BOX),
            due: n("due"),
            seen: count("seen"),
            right: count("right"),
            partly: count("partly"),
            wrong: count("wrong"),
        }
    }

    fn to_json(&self) -> String {
        json::end(
            json::obj()
                .int("box", self.box_)
                .int("due", self.due)
                .int("seen", self.seen)
                .int("right", self.right)
                .int("partly", self.partly)
                .int("wrong", self.wrong),
        )
    }
}

impl Progress {
    pub fn load(st: &Store) -> Progress {
        let Some(v) = st.read_state("progress.json") else { return Progress::default() };
        let cards = json::member_or_null(&v, "cards");
        Progress {
            cards: json::members(cards).iter().map(|(id, c)| (id.clone(), CardProgress::from_json(c))).collect(),
            next_lesson: usize::try_from(json::int(&v, "next_lesson").unwrap_or(0)).unwrap_or(0),
            quiz: json::text_or_empty(&v, "quiz"),
            quiz_reversed: json::flag(&v, "quiz_reversed").unwrap_or(false),
        }
    }

    pub fn save(&self, st: &Store) -> Result<(), String> {
        let mut cards = json::obj();
        for (id, c) in &self.cards {
            cards = cards.raw(id, &c.to_json());
        }
        let o = json::obj()
            .raw("cards", &json::end(cards))
            .int("next_lesson", i64::try_from(self.next_lesson).unwrap_or(i64::MAX))
            .str_omit("quiz", &self.quiz)
            .bool_omit("quiz_reversed", self.quiz_reversed);
        st.write_state("progress.json", &json::end(o))
    }

    /// One card's progress, made when it is first met.
    pub fn card(&mut self, id: &str) -> &mut CardProgress {
        self.cards.entry(id.to_owned()).or_default()
    }

    /// Counts a card as drawn once more (in a reading or as the card of the day).
    pub fn saw(&mut self, id: &str) {
        let c = self.card(id);
        c.seen = c.seen.saturating_add(1);
    }

    /// Takes one count of [`Progress::saw`] back (a card that was not the one drawn); a card known by nothing else is as if
    /// it had never been met.
    pub fn unsaw(&mut self, id: &str) {
        let Some(c) = self.cards.get_mut(id) else { return };
        c.seen = c.seen.saturating_sub(1).max(0);
        if *c == CardProgress::default() {
            self.cards.remove(id);
        }
    }

    /// Records a quiz answer as Sarina judged it: "right", "partly" or anything else for wrong. `now` in Unix seconds.
    pub fn record(&mut self, id: &str, result: &str, now: i64) {
        let c = self.card(id);
        match result {
            "right" => {
                c.right = c.right.saturating_add(1);
                c.box_ = c.box_.saturating_add(1).clamp(0, LAST_BOX);
                c.due = now.saturating_add(BOX_WAIT[c.box_ as usize]);
            }
            "partly" => {
                // stays in its box, asked again sooner than a right answer would
                c.partly = c.partly.saturating_add(1);
                c.due = now.saturating_add(BOX_WAIT[c.box_.saturating_sub(1).clamp(0, LAST_BOX) as usize]);
            }
            _ => {
                c.wrong = c.wrong.saturating_add(1);
                c.box_ = 0;
                c.due = now.saturating_add(10 * 60);
            }
        }
    }

    /// Every card introduced by a lesson already given.
    pub fn taught(&self) -> BTreeSet<String> {
        course("").into_iter().take(self.next_lesson).flat_map(|l| l.cards).collect()
    }

    /// Picks the card to ask about: the one most overdue among cards not yet known well, preferring cards already taught
    /// or seen in readings; a card never asked comes after the overdue ones.
    pub fn quiz_card(&self, now: &Time) -> &'static Card {
        let d = deck();
        let taught = self.taught();
        let now_s = now.unix();
        let mut cs: Vec<(&'static Card, i64)> = Vec::new();
        for c in &d.cards {
            let cp = self.cards.get(&c.id);
            if cp.is_some_and(|cp| cp.box_ >= KNOWN_BOX && cp.due > now_s) {
                continue;
            }
            let mut score = match cp {
                // overdue: negative, first; not due yet: last
                Some(cp) if cp.due > 0 => cp.due.saturating_sub(now_s).saturating_add(if cp.due > now_s { 1 << 30 } else { 0 }),
                _ => 1 << 20, // never asked
            };
            if !taught.contains(&c.id) && cp.is_none_or(|cp| cp.seen == 0) {
                score = score.saturating_add(1 << 25);
            }
            cs.push((c, score));
        }
        let pick = |n: i64, len: usize| n.rem_euclid(len as i64) as usize;
        if cs.is_empty() {
            return &d.cards[pick(now_s, d.cards.len())];
        }
        cs.sort_by_key(|(_, score)| *score);
        // some variety among equally good choices
        let same = cs.iter().take_while(|(_, score)| *score == cs[0].1).count();
        let micros = now_s.wrapping_mul(1_000_000).wrapping_add(i64::from(now.nanos()) / 1000);
        cs[pick(micros, same)].0
    }

    /// The person's progress in a few sentences.
    pub fn summary(&self) -> Vec<String> {
        let d = deck();
        let (mut known, mut major_known) = (0, 0);
        let mut suit_box: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
        for c in &d.cards {
            let b = self.cards.get(&c.id).map_or(0, |cp| cp.box_);
            if b >= KNOWN_BOX {
                known += 1;
                if c.major {
                    major_known += 1;
                }
            }
            if !c.major {
                let v = suit_box.entry(c.suit).or_default();
                v.0 += b;
                v.1 += 1;
            }
        }
        let mut out = vec![format!("You know {known} of the 78 cards well ({major_known} of the 22 major arcana).")];
        let ls = course("");
        match ls.get(self.next_lesson) {
            Some(next) => out.push(format!("Lessons done: {} of {}; next: {}.", self.next_lesson, ls.len(), next.title)),
            None => out.push(format!("All {} lessons are done.", ls.len())),
        }
        let (mut weak, mut weak_v, mut strong, mut strong_v) = ("", 1e9, "", -1.0);
        for s in SUITS {
            let (sum, n) = suit_box.get(s).copied().unwrap_or((0, 1));
            let avg = sum as f64 / n as f64;
            if avg < weak_v {
                (weak, weak_v) = (s, avg);
            }
            if avg > strong_v {
                (strong, strong_v) = (s, avg);
            }
        }
        if strong_v > weak_v {
            out.push(format!("Your strongest suit is {}; the {} are your weakest.", titled(strong), titled(weak)));
        }
        let right = self.cards.values().fold(0i64, |n, c| n.saturating_add(c.right));
        let wrong = self.cards.values().fold(0i64, |n, c| n.saturating_add(c.wrong));
        if right > 0 || wrong > 0 {
            out.push(format!("Quiz answers so far: {right} right, {wrong} missed."));
        }
        out
    }
}

/// One lesson of the course: facts for Sarina to teach in a few spoken sentences and a question to check.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lesson {
    pub title: String,
    pub facts: Vec<String>,
    pub question: String,
    /// the cards this lesson introduces (quizzes prefer cards already taught)
    pub cards: Vec<String>,
}

fn lesson(title: &str, facts: &[&str], question: &str) -> Lesson {
    Lesson {
        title: title.to_owned(),
        facts: facts.iter().map(|f| (*f).to_owned()).collect(),
        question: question.to_owned(),
        cards: Vec::new(),
    }
}

fn majors_range(a: i64, b: i64) -> (Vec<String>, Vec<String>) {
    let cards = deck().cards.iter().filter(|c| c.major && c.n >= a && c.n <= b);
    cards.map(|c| (format!("{}, {}: {}. {}.", c.n, c.name, c.up, titled(&c.stage)), c.id.clone())).unzip()
}

fn suit_lesson(s: &str) -> Lesson {
    let d = deck();
    let mut facts = vec![
        d.suit(s).short.clone(),
        "The numbered cards tell the suit's story from the Ace (the seed) to the Ten (its fullest, sometimes too full).".to_owned(),
    ];
    let mut ids = Vec::new();
    for r in RANKS {
        let Some(c) = d.card(&format!("{r}-of-{s}")) else { continue };
        ids.push(c.id.clone());
        if r == "ace" || r == "five" || r == "ten" {
            facts.push(format!("{}: {}.", c.name, c.up));
        }
    }
    Lesson {
        title: format!("The suit of {}", titled(s)),
        facts,
        question: format!("Which element belongs to the {}, and what part of life do they talk about?", titled(s)),
        cards: ids,
    }
}

/// The course, in order. `deck_name` is the person's own deck when the settings name one: two facts speak of it by name,
/// and in general words when it is empty.
pub fn course(deck_name: &str) -> Vec<Lesson> {
    let d = deck();
    let mut ls = Vec::new();
    let structure = if deck_name.is_empty() {
        "Most decks sold today follow this standard structure, so any standard meanings apply to them.".to_owned()
    } else {
        format!("The {deck_name} deck follows this standard structure, so any standard meanings apply.")
    };
    ls.push(lesson(
        "How the deck is built",
        &[
            "A tarot deck has 78 cards: 22 major arcana and 56 minor arcana.",
            "The major arcana are the big themes and turning points of a life, numbered from the Fool at 0 to the World at 21.",
            "The minor arcana are everyday life, in four suits: Wands, Cups, Swords and Pentacles.",
            "Each suit has ten numbered cards, Ace to Ten, and four court cards: Page, Knight, Queen and King.",
            &structure,
        ],
        "How many cards are in the major arcana, and what are the four suits?",
    ));
    ls.push(lesson(
        "The Fool's journey",
        &[&d.journey, "Knowing where a major card sits on the journey tells you a lot about what it means."],
        "Which card starts the journey and which one ends it?",
    ));
    for (a, b, title) in [
        (0, 7, "The major arcana, part one: the outer world (0 to 7)"),
        (8, 14, "The major arcana, part two: the inner world (8 to 14)"),
        (15, 21, "The major arcana, part three: the great forces (15 to 21)"),
    ] {
        let (mut facts, cards) = majors_range(a, b);
        if a == 8 {
            facts.push(if deck_name.is_empty() {
                "Strength is 8 and Justice 11 here, as in Waite's deck; some older decks swap the two, so your own deck or another book may number them the other way.".to_owned()
            } else {
                format!("Strength is 8 and Justice 11 in your {deck_name} deck, as in Waite's; some older decks swap the two, so other books may number them the other way.")
            });
        }
        ls.push(Lesson {
            title: title.to_owned(),
            facts,
            question: format!("Pick one card from {a} to {b} and tell me what it means to you."),
            cards,
        });
    }
    ls.extend(SUITS.iter().map(|s| suit_lesson(s)));
    let nums: Vec<String> = RANKS[..10].iter().map(|r| format!("{}: {}.", titled(r), d.number(r))).collect();
    ls.push(Lesson {
        title: "What the numbers mean".to_owned(),
        facts: nums,
        question: "If the Fives are about disruption, what might the Five of Cups be about?".to_owned(),
        cards: Vec::new(),
    });
    let mut courts: Vec<String> = ["page", "knight", "queen", "king"].iter().map(|r| format!("{}: {}.", titled(r), d.court(r))).collect();
    courts.push("A court card can be another person, or a role you are playing yourself.".to_owned());
    ls.push(Lesson {
        title: "The court cards".to_owned(),
        facts: courts,
        question: "What is the difference between a Knight and a King of the same suit?".to_owned(),
        cards: Vec::new(),
    });
    ls.push(lesson(
        "Reversed cards",
        &[&d.reversals, "Read a reversed card as the same subject with its energy changed, not as its opposite."],
        "If the Sun means joy, what might the Sun reversed mean?",
    ));
    let mut spread_facts =
        vec!["A spread gives each card a place with a meaning: the same card reads differently as the past or as advice.".to_owned()];
    spread_facts.extend(SPREAD_ORDER.iter().map(|k| spread_about(k).to_owned()));
    ls.push(Lesson {
        title: "Spreads".to_owned(),
        facts: spread_facts,
        question: "In a three-card spread, what does the middle card stand for?".to_owned(),
        cards: Vec::new(),
    });
    // added later: appended, so a person's place in the course stays where it was
    ls.push(lesson(
        "Reversals are a choice",
        &[
            "Many readers never read reversed cards: they turn every card upright and let the neighbouring cards show whether its energy flows or is blocked.",
            "Others read a reversed card as its energy blocked, delayed, turned inward or overdone.",
            "Both are right; what matters is choosing one way and keeping to it. You can switch it any time: say 'stop reading reversals' or 'read reversals again'.",
        ],
        "If you do not read reversals, how can you still tell when a card's energy is blocked?",
    ));
    ls.push(lesson(
        "Elemental dignities",
        &[
            "Every card has an element: Wands fire, Cups water, Swords air, Pentacles earth; each major arcana card has one too, from its astrological sign or planet (the Tower is fire, the Moon water, the Star air, the World earth).",
            "Cards side by side act on each other through their elements.",
            "The same element strengthens: two fire cards burn brighter.",
            "Friendly elements support each other: fire with air, water with earth.",
            "Opposing elements weaken each other: fire with water, air with earth. Fire with earth and air with water are neutral.",
            "A card between two weakening neighbours speaks more quietly; between friends it speaks louder.",
        ],
        "If the Ace of Wands sits next to the Two of Cups, do they help or weaken each other, and why?",
    ));
    ls.push(lesson(
        "Numerology and the quintessence",
        &[
            "Numbers repeat their meaning across suits: two Fives in a reading double the theme of disruption.",
            "The quintessence: add up the values of all the cards (major arcana their number, the Fool 0, Ace 1 to Ten 10, and by the convention used here Page 11, Knight 12, Queen 13, King 14).",
            "If the total is over 22, add its digits until it is 22 or less; 22 counts as the Fool. The major arcana card with that number is the reading's underlying theme.",
            "For example the Tower (16) and the Three of Cups (3) make 19: the Sun.",
        ],
        "What is the quintessence of the Five of Wands and the Empress?",
    ));
    ls.push(lesson(
        "Court cards: people or parts of you",
        &[
            "A court card can be a real person in your life, often described by its suit: a Queen of Cups as someone caring and intuitive.",
            "Or it can be a side of yourself you are using or need: the Knight of Swords as your own charge-ahead thinking.",
            "Some readers always read them one way; you can choose: say 'read court cards as people', 'as parts of me', or 'either'.",
        ],
        "Who might the King of Pentacles be in a reading about your job, read both ways?",
    ));
    ls.push(lesson(
        "Keeping a tarot journal",
        &[
            "Every reading and every card of the day is saved in your journal on this computer, with the date, the cards and the overall reading.",
            "A card of the day each morning, and a short look back in the evening at how the day matched it, is how most people learn the cards for good.",
            "Later you can ask what you pulled last week, or which cards keep coming up: a card that keeps appearing is worth thinking about.",
        ],
        "Would you like to start with a card of the day tomorrow morning?",
    ));
    ls
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Scratch;
    use crate::view::lesson_visual;

    /// Go: TestTheCourseHasTheNewLessons.
    #[test]
    fn the_course_has_the_new_lessons() {
        let ls = course("");
        assert_eq!(ls.len(), 18);
        for l in &ls {
            assert!(!lesson_visual(&l.title).0.is_empty(), "no visual for {}", l.title);
        }
        assert_eq!(lesson_visual("Elemental dignities").0, "dignities");
    }

    /// The order is what `next_lesson` in a progress file points into: it never changes.
    #[test]
    fn the_lessons_keep_their_order() {
        let titles: Vec<String> = course("").into_iter().map(|l| l.title).collect();
        assert_eq!(
            titles,
            [
                "How the deck is built",
                "The Fool's journey",
                "The major arcana, part one: the outer world (0 to 7)",
                "The major arcana, part two: the inner world (8 to 14)",
                "The major arcana, part three: the great forces (15 to 21)",
                "The suit of Wands",
                "The suit of Cups",
                "The suit of Swords",
                "The suit of Pentacles",
                "What the numbers mean",
                "The court cards",
                "Reversed cards",
                "Spreads",
                "Reversals are a choice",
                "Elemental dignities",
                "Numerology and the quintessence",
                "Court cards: people or parts of you",
                "Keeping a tarot journal",
            ]
        );
        let ls = course("");
        let counts: Vec<usize> = ls.iter().map(|l| l.facts.len()).collect();
        assert_eq!(counts, [5, 2, 8, 8, 7, 5, 5, 5, 5, 10, 5, 2, 10, 3, 6, 4, 3, 3], "the Go course's fact counts");
        assert_eq!(ls[2].cards.len(), 8);
        assert_eq!(ls[5].cards.len(), 14);
        assert!(ls[5].facts[2].starts_with("Ace of Wands: ") && ls[5].question.contains("the Wands"));
        assert!(ls.iter().all(|l| !l.question.is_empty() && l.facts.iter().all(|f| !f.is_empty())));
    }

    /// The deck's name is a setting: the two facts that spoke of one deck use it, and general words without it. The
    /// number and order of lessons and facts is the same either way.
    #[test]
    fn the_deck_name_comes_from_the_setting() {
        let (plain, named) = (course(""), course("Smith-Waite"));
        assert_eq!(plain.len(), named.len());
        for (a, b) in plain.iter().zip(&named) {
            assert_eq!((a.title.as_str(), a.facts.len(), &a.question, &a.cards), (b.title.as_str(), b.facts.len(), &b.question, &b.cards));
        }
        assert_eq!(plain[0].facts[4], "Most decks sold today follow this standard structure, so any standard meanings apply to them.");
        assert_eq!(named[0].facts[4], "The Smith-Waite deck follows this standard structure, so any standard meanings apply.");
        assert!(plain[3].facts[7].starts_with("Strength is 8 and Justice 11 here, as in Waite's deck;"));
        assert!(named[3].facts[7].starts_with("Strength is 8 and Justice 11 in your Smith-Waite deck, as in Waite's;"));
        let differing = plain.iter().zip(&named).flat_map(|(a, b)| a.facts.iter().zip(&b.facts)).filter(|(a, b)| a != b).count();
        assert_eq!(differing, 2);
    }

    #[test]
    fn the_leitner_boxes() {
        let mut p = Progress::default();
        let now = 1_800_000_000;
        p.record("the-sun", "right", now);
        assert_eq!((p.cards["the-sun"].box_, p.cards["the-sun"].due), (1, now + DAY));
        p.record("the-sun", "partly", now);
        assert_eq!((p.cards["the-sun"].box_, p.cards["the-sun"].due, p.cards["the-sun"].partly), (1, now, 1));
        for _ in 0..10 {
            p.record("the-sun", "right", now);
        }
        assert_eq!((p.cards["the-sun"].box_, p.cards["the-sun"].due), (5, now + 30 * DAY), "the last box is the last");
        p.record("the-sun", "partly", now);
        assert_eq!(p.cards["the-sun"].due, now + 14 * DAY);
        p.record("the-sun", "no idea what this is", now);
        assert_eq!((p.cards["the-sun"].box_, p.cards["the-sun"].due, p.cards["the-sun"].wrong), (0, now + 600, 1));
        p.record("the-moon", "partly", now);
        assert_eq!((p.cards["the-moon"].box_, p.cards["the-moon"].due), (0, now));
    }

    #[test]
    fn the_quiz_card_is_the_most_overdue_then_taught_then_new() {
        let now = Time::from_unix(1_800_000_000, 123_456_789);
        let mut p = Progress { next_lesson: 3, ..Progress::default() };
        // nothing asked yet: a taught card (the first majors)
        let c = p.quiz_card(&now);
        assert!(c.major && c.n <= 7, "{}", c.id);
        // an overdue card that was drawn in a reading comes first
        *p.card("ten-of-swords") = CardProgress { due: now.unix() - 50, seen: 1, ..CardProgress::default() };
        *p.card("nine-of-swords") = CardProgress { due: now.unix() - 500, seen: 1, ..CardProgress::default() };
        assert_eq!(p.quiz_card(&now).id, "nine-of-swords");
        // a card known well and not due is not asked; one known well and due is
        p.card("nine-of-swords").box_ = 4;
        p.card("nine-of-swords").due = now.unix() + 500;
        assert_eq!(p.quiz_card(&now).id, "ten-of-swords");
        p.card("nine-of-swords").due = now.unix() - 500;
        assert_eq!(p.quiz_card(&now).id, "nine-of-swords");
        // every card known and not due: still a card, never a stop
        for c in &deck().cards {
            *p.card(&c.id) = CardProgress { box_: 5, due: now.unix() + 10, ..CardProgress::default() };
        }
        let _ = p.quiz_card(&now);
        let _ = p.quiz_card(&Time::from_unix(-5, 0));
    }

    #[test]
    fn progress_is_kept_in_the_go_layout() {
        let t = Scratch::new("progress");
        assert_eq!(Progress::load(&t.store), Progress::default());
        let mut p = Progress { next_lesson: 2, quiz: "the-sun".into(), quiz_reversed: true, ..Progress::default() };
        *p.card("the-tower") = CardProgress { box_: 2, due: 1_800_000_000, seen: 3, right: 2, partly: 1, wrong: 4 };
        p.card("ace-of-cups").seen = 1;
        p.save(&t.store).unwrap();
        assert_eq!(Progress::load(&t.store), p);
        let text = std::fs::read_to_string(t.store.state.join("progress.json")).unwrap();
        let want = "{\n \"cards\": {\n  \"ace-of-cups\": {\n   \"box\": 0,\n   \"due\": 0,\n   \"seen\": 1,\n   \"right\": 0,\n   \"partly\": 0,\n   \"wrong\": 0\n  },\n  \"the-tower\": {\n   \"box\": 2,\n   \"due\": 1800000000,\n   \"seen\": 3,\n   \"right\": 2,\n   \"partly\": 1,\n   \"wrong\": 4\n  }\n },\n \"next_lesson\": 2,\n \"quiz\": \"the-sun\",\n \"quiz_reversed\": true\n}";
        assert_eq!(text, want);
        // an empty progress, as the Go program wrote it
        Progress::default().save(&t.store).unwrap();
        assert_eq!(std::fs::read_to_string(t.store.state.join("progress.json")).unwrap(), "{\n \"cards\": {},\n \"next_lesson\": 0\n}");
    }

    #[test]
    fn hostile_progress_files_do_no_harm() {
        let t = Scratch::new("hostile-progress");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let path = t.store.state.join("progress.json");
        for body in ["", "7", "{\"cards\":[1,2],\"next_lesson\":\"three\"}", "{\"cards\":null}"] {
            std::fs::write(&path, body).unwrap();
            assert_eq!(Progress::load(&t.store), Progress::default(), "{body}");
        }
        std::fs::write(&path, "{\"cards\":{\"the-sun\":{\"box\":99,\"due\":-5},\"x\":{\"box\":-3,\"right\":2},\"y\":7},\"next_lesson\":-4,\"quiz\":\"no-such-card\"}").unwrap();
        let mut p = Progress::load(&t.store);
        assert_eq!((p.cards["the-sun"].box_, p.cards["x"].box_, p.next_lesson), (5, 0, 0));
        // none of these stops on the odd values
        p.record("the-sun", "partly", 100);
        p.record("x", "right", 100);
        let _ = (p.summary(), p.quiz_card(&Time::now()), p.taught());
        std::fs::write(&path, "{\"next_lesson\":9999999}").unwrap();
        let p = Progress::load(&t.store);
        assert_eq!(p.summary()[1], "All 18 lessons are done.");
        assert_eq!(p.taught().len(), 78);
    }

    /// Counts and times at the ends of the range: counting on from them, adding them up and picking a quiz card must
    /// not stop the program (these tests are built with overflow checks, so a sum that ran over would).
    #[test]
    fn counts_at_the_ends_of_the_range_do_no_harm() {
        let t = Scratch::new("progress-extreme");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let (max, min) = (i64::MAX, i64::MIN);
        let body = format!(
            "{{\"cards\":{{\"the-sun\":{{\"box\":2,\"due\":{max},\"seen\":{max},\"right\":{max},\"partly\":{max},\"wrong\":{max}}},\
             \"the-moon\":{{\"box\":{min},\"due\":{min},\"seen\":{min},\"right\":{max},\"partly\":{min},\"wrong\":{min}}},\
             \"x\":{{\"right\":{max},\"wrong\":{max}}}}},\"next_lesson\":{max},\"quiz\":\"the-sun\"}}"
        );
        std::fs::write(t.store.state.join("progress.json"), body).unwrap();
        let mut p = Progress::load(&t.store);
        assert_eq!(p.cards["the-moon"], CardProgress { due: min, right: max, ..CardProgress::default() }, "a count below zero is zero");
        assert_eq!(p.summary().last().unwrap(), &format!("Quiz answers so far: {max} right, {max} missed."));
        for result in ["right", "partly", "wrong"] {
            p.record("the-sun", result, max);
            p.record("the-moon", result, min);
        }
        p.saw("the-sun");
        p.saw("the-moon");
        let sun = &p.cards["the-sun"];
        assert_eq!((sun.seen, sun.right, sun.partly, sun.wrong, sun.due), (max, max, max, max, max));
        assert_eq!((p.cards["the-moon"].seen, p.cards["the-moon"].partly), (1, 1));
        let _ = (p.quiz_card(&Time::now()), p.quiz_card(&Time::from_unix(0, 0)), p.taught(), p.summary());
        p.save(&t.store).unwrap();
        assert_eq!(Progress::load(&t.store), p);
    }

    #[test]
    fn the_summary() {
        let mut p = Progress::default();
        assert_eq!(
            p.summary(),
            ["You know 0 of the 78 cards well (0 of the 22 major arcana).", "Lessons done: 0 of 18; next: How the deck is built."]
        );
        p.card("the-sun").box_ = 3;
        p.card("ace-of-cups").box_ = 4;
        p.card("ace-of-cups").right = 4;
        p.card("two-of-swords").wrong = 2;
        p.next_lesson = 3;
        assert_eq!(
            p.summary(),
            [
                "You know 2 of the 78 cards well (1 of the 22 major arcana).",
                "Lessons done: 3 of 18; next: The major arcana, part two: the inner world (8 to 14).",
                "Your strongest suit is Cups; the Wands are your weakest.",
                "Quiz answers so far: 4 right, 2 missed.",
            ]
        );
    }
}
