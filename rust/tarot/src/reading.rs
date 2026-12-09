//! Go: `reading.go`: the spreads, the reading in progress (kept on disk in `reading.json`, because every spoken turn
//! starts this program anew), and what the cards say together. The spreads the Go program added later in methods.go's
//! `init` are in the one table here.
//!
//! Also here, with no Go counterpart: the live marker ([`mark_active`]), the file that tells Sarina's core until when
//! tarot is in the middle of something.
//!
//! A reading file is the person's own, but it is still read as untrusted data: a card id that is not one of the 78 is
//! left out (the Go program stopped with a nil pointer there).

use crate::deck::{self, deck, titled, RANKS, SUITS};
use crate::json;
use crate::store::{self, Store};
use sarina::gojson::Value;
use sarina::gotime::Time;
use std::collections::BTreeMap;

const SECOND: i64 = 1_000_000_000;
/// A reading left open this long is over.
pub const READING_OPEN_SECONDS: i64 = 24 * 3600;
/// How long after any tarot step the next thing said still belongs to tarot.
pub const STEP_SECONDS: i64 = 10 * 60;
/// The live marker's file name in the state folder.
pub const ACTIVE_FILE: &str = "active";

/// A spread: a free pull has no places and no end; the others name each place and end when full.
pub struct Spread {
    pub id: &'static str,
    pub name: &'static str,
    pub positions: &'static [&'static str],
}

pub const SPREADS: &[Spread] = &[
    Spread { id: "free", name: "a free pull", positions: &[] },
    Spread { id: "three", name: "a three-card spread (past, present, future)", positions: &["Past", "Present", "Future"] },
    Spread {
        id: "celtic",
        name: "a Celtic Cross (ten cards)",
        positions: &[
            "The present situation",
            "The challenge crossing it",
            "The foundation, the distant past",
            "The recent past",
            "The best that can come, what you aim for",
            "The near future",
            "You, how you meet it",
            "Your surroundings, other people",
            "Hopes and fears",
            "The outcome",
        ],
    },
    Spread { id: "day", name: "one card for the day", positions: &["The card for the day"] },
    Spread {
        id: "situation",
        name: "a three-card spread (situation, action, outcome)",
        positions: &["The situation", "The action to take", "The outcome"],
    },
    Spread { id: "mbs", name: "a three-card spread (mind, body, spirit)", positions: &["Mind", "Body", "Spirit"] },
    Spread {
        id: "relationship",
        name: "a three-card spread (you, them, the relationship)",
        positions: &["You", "Them", "The relationship"],
    },
    Spread {
        id: "horseshoe",
        name: "a horseshoe (seven cards)",
        positions: &["The past", "The present", "Hidden influences", "Obstacles", "Other people", "Advice", "The outcome"],
    },
    Spread { id: "yesno", name: "a yes-or-no card", positions: &["The answer"] },
];

/// A spread by its id.
pub fn spread(id: &str) -> Option<&'static Spread> {
    SPREADS.iter().find(|s| s.id == id)
}

/// A spread's places (none for a free pull or a name that is no spread).
pub fn positions(id: &str) -> &'static [&'static str] {
    spread(id).map_or(&[], |s| s.positions)
}

/// A spread's spoken name ("" for a name that is no spread).
pub fn spread_name(id: &str) -> &'static str {
    spread(id).map_or("", |s| s.name)
}

/// The clock, in Unix seconds.
pub fn unix_now() -> i64 {
    Time::now().unix()
}

/// Go's `time.Since(time.Unix(sec, 0))`, in nanoseconds. `sec` comes from a state file and may be any number: the answer
/// stops at the ends of the range, as Go's does, and no time is built from it.
pub fn since(sec: i64) -> i64 {
    let now = Time::now();
    now.unix().saturating_sub(sec).saturating_mul(SECOND).saturating_add(i64::from(now.nanos()))
}

/// One card in a reading.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    pub id: String,
    pub reversed: bool,
    pub position: String,
    pub guess: String,
}

impl Drawn {
    pub fn from_json(v: &Value) -> Drawn {
        Drawn {
            id: json::text_or_empty(v, "id"),
            reversed: json::flag(v, "reversed").unwrap_or(false),
            position: json::text_or_empty(v, "position"),
            guess: json::text_or_empty(v, "guess"),
        }
    }

    pub fn to_json(&self) -> String {
        json::end(
            json::obj()
                .str("id", &self.id)
                .bool("reversed", self.reversed)
                .str_omit("position", &self.position)
                .str_omit("guess", &self.guess),
        )
    }
}

/// The reading in progress.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub active: bool,
    /// "read" (Sarina reads) or "learn" (the person reads first, Sarina teaches)
    pub mode: String,
    pub spread: String,
    pub question: String,
    pub cards: Vec<Drawn>,
    /// when it started, in Unix seconds
    pub started: i64,
    /// the person was told once that reversals are off
    pub rev_noted: bool,
    /// when the spread menu went up (0: not choosing); a reading starts once a spread is picked
    pub choosing: i64,
}

impl Reading {
    /// The reading on disk (an empty one when there is none). One left open for more than a day is over; so is one whose
    /// start is more than a day ahead of the clock (a file changed by hand), which would otherwise stay open for good.
    pub fn load(st: &Store) -> Reading {
        let Some(v) = st.read_state("reading.json") else { return Reading::default() };
        let mut r = Reading {
            active: json::flag(&v, "active").unwrap_or(false),
            mode: json::text_or_empty(&v, "mode"),
            spread: json::text_or_empty(&v, "spread"),
            question: json::text_or_empty(&v, "question"),
            cards: json::list(&v, "cards").iter().map(Drawn::from_json).filter(|d| deck::card(&d.id).is_some()).collect(),
            started: json::int(&v, "started").unwrap_or(0),
            rev_noted: json::flag(&v, "rev_noted").unwrap_or(false),
            choosing: json::int(&v, "choosing").unwrap_or(0),
        };
        let open_for = since(r.started);
        if r.active && !(-READING_OPEN_SECONDS * SECOND..=READING_OPEN_SECONDS * SECOND).contains(&open_for) {
            r.active = false;
        }
        r
    }

    pub fn save(&self, st: &Store) -> Result<(), String> {
        let o = json::obj()
            .bool("active", self.active)
            .str("mode", &self.mode)
            .str("spread", &self.spread)
            .str_omit("question", &self.question)
            .raw("cards", &json::array(self.cards.iter().map(Drawn::to_json)))
            .int("started", self.started)
            .bool_omit("rev_noted", self.rev_noted)
            .int_omit("choosing", self.choosing);
        st.write_state("reading.json", &json::end(o))
    }

    /// The name of the place the next card goes ("" for a free pull), and whether the spread is already full.
    pub fn next_position(&self) -> (&'static str, bool) {
        let pos = positions(&self.spread);
        if pos.is_empty() {
            return ("", false);
        }
        match pos.get(self.cards.len()) {
            Some(p) => (p, false),
            None => ("", true),
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.cards.iter().any(|d| d.id == id)
    }

    /// What the cards say together, for the overall reading.
    pub fn patterns(&self) -> Vec<String> {
        let d = deck();
        let mut out = Vec::new();
        let cards: Vec<(&deck::Card, bool)> = self.cards.iter().filter_map(|x| Some((d.card(&x.id)?, x.reversed))).collect();
        let n = cards.len();
        if n == 0 {
            return out;
        }
        let (mut majors, mut courts, mut rev) = (0, 0, 0);
        let mut suit_n: BTreeMap<&str, usize> = BTreeMap::new();
        let mut rank_n: BTreeMap<&str, usize> = BTreeMap::new();
        let mut major_ns = Vec::new();
        for (c, reversed) in &cards {
            if *reversed {
                rev += 1;
            }
            if c.major {
                majors += 1;
                major_ns.push(c.n);
                continue;
            }
            *suit_n.entry(c.suit).or_default() += 1;
            if c.court() {
                courts += 1;
            } else {
                *rank_n.entry(c.rank).or_default() += 1;
            }
        }
        let count = |m: &BTreeMap<&str, usize>, k: &str| m.get(k).copied().unwrap_or(0);
        out.push(format!("{majors} major arcana and {} minor arcana.", n - majors));
        if n >= 3 && majors * 2 >= n {
            out.push("Many major arcana: big life themes and turning points, more than everyday events.".to_owned());
        } else if n >= 3 && majors == 0 {
            out.push("No major arcana: everyday matters, things within your own hands.".to_owned());
        }
        let (mut best, mut best_n, mut tie) = ("", 0, false);
        for s in SUITS {
            let have = count(&suit_n, s);
            if have > best_n {
                (best, best_n, tie) = (s, have, false);
            } else if have == best_n && best_n > 0 {
                tie = true;
            }
        }
        if best_n >= 2 && !tie {
            let si = d.suit(best);
            out.push(format!("Most cards are {} ({best_n} of {n}): {}, element {}.", titled(best), si.theme, si.element));
        }
        if n >= 5 {
            let missing: Vec<String> = SUITS.iter().filter(|s| count(&suit_n, s) == 0).map(|s| titled(s)).collect();
            if !missing.is_empty() && missing.len() < 4 {
                out.push(format!("No {} at all: that side of life is quiet in this reading.", missing.join(" or ")));
            }
        }
        let mut reps = Vec::new();
        for rk in &RANKS[..10] {
            let have = count(&rank_n, rk);
            if have >= 2 {
                let plural = if rk.ends_with('x') { format!("{rk}es") } else { format!("{rk}s") };
                reps.push(format!("{have} {plural}: {}", d.number(rk)));
            }
        }
        if !reps.is_empty() {
            out.push(format!("Repeated numbers: {}.", reps.join("; ")));
        }
        if courts >= 2 {
            out.push(format!("{courts} court cards: other people, or roles you are playing, matter here."));
        }
        if n >= 3 && rev * 2 >= n {
            out.push(format!("{rev} of {n} reversed: much is blocked, delayed or turned inward."));
        }
        if major_ns.len() >= 2 {
            major_ns.sort_unstable();
            out.push(format!("On the Fool's journey the major cards run from {} to {}.", major_ns[0], major_ns[major_ns.len() - 1]));
        }
        out
    }
}

/// Until when tarot is in the middle of something, for the state on disk at `now`: a day from its start while a reading
/// is open (never more than a day ahead and never before the Unix epoch, whatever the file says), else ten minutes from
/// now.
pub fn active_until(r: &Reading, now: i64) -> i64 {
    if r.active {
        r.started.saturating_add(READING_OPEN_SECONDS).min(now.saturating_add(READING_OPEN_SECONDS)).max(0)
    } else {
        now.saturating_add(STEP_SECONDS)
    }
}

/// Writes the live marker: the file `active` in the state folder, holding the Unix time (decimal digits, nothing else)
/// until which the next thing said belongs to tarot. Called from every way in that opens or continues something: a tool
/// call, the voice prefetch when it acted, and the window's `begin`. A marker that cannot be written is not an error: the
/// step it follows has already happened.
pub fn mark_active(st: &Store) {
    let until = active_until(&Reading::load(st), unix_now());
    let _ = store::write_private(&st.state.join(ACTIVE_FILE), until.to_string().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Scratch;
    use std::os::unix::fs::PermissionsExt;

    fn drawn(id: &str, reversed: bool) -> Drawn {
        Drawn { id: id.to_owned(), reversed, ..Drawn::default() }
    }

    /// Go: TestPatterns.
    #[test]
    fn patterns() {
        let r = Reading {
            spread: "free".into(),
            cards: vec![
                drawn("three-of-swords", true),
                drawn("three-of-cups", true),
                drawn("the-moon", true),
                drawn("queen-of-swords", false),
                drawn("king-of-swords", false),
            ],
            ..Reading::default()
        };
        let got = r.patterns().join("\n");
        for want in ["Most cards are Swords (3 of 5)", "2 threes", "2 court cards", "3 of 5 reversed", "No Wands or Pentacles"] {
            assert!(got.contains(want), "patterns lack {want:?}:\n{got}");
        }
    }

    /// Go: TestNewSpreadsHavePlacesAndExplanations (the half about this file's table; the explanations are in methods.rs).
    #[test]
    fn the_spreads_have_places() {
        assert_eq!(positions("horseshoe").len(), 7);
        assert_eq!(positions("situation")[1], "The action to take");
        assert_eq!(positions("celtic").len(), 10);
        assert!(positions("free").is_empty() && positions("no spread").is_empty());
        assert!(spread("free").is_some() && spread("no spread").is_none());
        assert_eq!(spread_name("yesno"), "a yes-or-no card");
    }

    #[test]
    fn more_patterns() {
        let of =
            |ids: &[&str]| Reading { cards: ids.iter().map(|id| drawn(id, false)).collect(), ..Reading::default() }.patterns().join("\n");
        assert!(Reading::default().patterns().is_empty());
        assert!(of(&["the-fool", "the-world", "ace-of-cups"]).contains("Many major arcana"));
        assert!(of(&["the-fool", "the-world", "ace-of-cups"]).contains("run from 0 to 21"));
        assert!(of(&["two-of-cups", "six-of-wands", "six-of-swords"]).contains("No major arcana"));
        assert!(of(&["two-of-cups", "six-of-wands", "six-of-swords"]).contains("2 sixes: "));
        // a tie between suits names none
        assert!(!of(&["two-of-cups", "three-of-cups", "six-of-wands", "seven-of-wands"]).contains("Most cards are"));
    }

    #[test]
    fn a_reading_is_kept_and_read_back() {
        let t = Scratch::new("reading");
        assert_eq!(Reading::load(&t.store), Reading::default());
        let r = Reading {
            active: true,
            mode: "learn".into(),
            spread: "three".into(),
            question: "work & <home>".into(),
            cards: vec![Drawn { id: "the-tower".into(), reversed: true, position: "Past".into(), guess: "a \"shock\"".into() }],
            started: unix_now(),
            rev_noted: true,
            choosing: 0,
        };
        r.save(&t.store).unwrap();
        assert_eq!(Reading::load(&t.store), r);
        assert_eq!(r.next_position(), ("Present", false));
        assert!(r.has("the-tower") && !r.has("the-moon"));
        let text = std::fs::read_to_string(t.store.state.join("reading.json")).unwrap();
        assert!(text.starts_with("{\n \"active\": true,\n \"mode\": \"learn\",\n \"spread\": \"three\",\n \"question\": "), "{text}");
        assert!(!text.contains("choosing"), "a zero is left out, as Go's omitempty does");
    }

    /// The Go program's files load: its own layout, a null card list, and members this program does not know.
    #[test]
    fn a_file_written_by_the_go_program_loads() {
        let t = Scratch::new("go-reading");
        let started = unix_now() - 60;
        let body = format!(
            "{{\n \"active\": true,\n \"mode\": \"read\",\n \"spread\": \"celtic\",\n \"question\": \"move house?\",\n \"cards\": [\n  {{\n   \"id\": \"the-moon\",\n   \"reversed\": false,\n   \"position\": \"The present situation\"\n  }}\n ],\n \"started\": {started},\n \"rev_noted\": true,\n \"later\": 1\n}}"
        );
        std::fs::create_dir_all(&t.store.state).unwrap();
        std::fs::write(t.store.state.join("reading.json"), body).unwrap();
        let r = Reading::load(&t.store);
        assert!(r.active && r.spread == "celtic" && r.question == "move house?" && r.rev_noted && r.started == started);
        assert_eq!(r.cards, vec![Drawn { id: "the-moon".into(), position: "The present situation".into(), ..Drawn::default() }]);
        assert_eq!(r.next_position(), ("The challenge crossing it", false));

        std::fs::write(
            t.store.state.join("reading.json"),
            "{\"active\":false,\"mode\":\"read\",\"spread\":\"\",\"cards\":null,\"started\":0,\"choosing\":5}",
        )
        .unwrap();
        let r = Reading::load(&t.store);
        assert!(!r.active && r.cards.is_empty() && r.choosing == 5);
    }

    #[test]
    fn hostile_reading_files_do_no_harm() {
        let t = Scratch::new("hostile-reading");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let path = t.store.state.join("reading.json");
        for body in
            ["", "null", "[1,2]", "{\"active\":\"yes\",\"cards\":{\"id\":1},\"started\":\"now\"}", "{\"cards\":[1,null,{\"id\":7}]}"]
        {
            std::fs::write(&path, body).unwrap();
            assert_eq!(Reading::load(&t.store), Reading::default(), "{body}");
        }
        // a card that is not one of the 78 is left out, and the patterns do not stop on one either
        std::fs::write(
            &path,
            "{\"active\":true,\"spread\":\"free\",\"started\":99999999999,\"cards\":[{\"id\":\"../../x\"},{\"id\":\"the-sun\"}]}",
        )
        .unwrap();
        let r = Reading::load(&t.store);
        assert_eq!(r.cards.len(), 1);
        let odd = Reading { cards: vec![drawn("no-such-card", true), drawn("the-sun", false)], ..Reading::default() };
        assert_eq!(odd.patterns()[0], "1 major arcana and 0 minor arcana.");
        // a spread that is none has no places and is never full
        assert_eq!(Reading { spread: "x".into(), ..Reading::default() }.next_position(), ("", false));
    }

    #[test]
    fn a_reading_left_open_for_a_day_is_over() {
        let t = Scratch::new("day");
        let mut r = Reading {
            active: true,
            mode: "read".into(),
            spread: "free".into(),
            started: unix_now() - READING_OPEN_SECONDS - 5,
            ..Reading::default()
        };
        r.save(&t.store).unwrap();
        assert!(!Reading::load(&t.store).active);
        r.started = unix_now() - READING_OPEN_SECONDS + 60;
        r.save(&t.store).unwrap();
        assert!(Reading::load(&t.store).active);
    }

    #[test]
    fn the_marker_holds_a_time_ahead() {
        let t = Scratch::new("marker");
        let read = || std::fs::read_to_string(t.store.state.join(ACTIVE_FILE)).unwrap().parse::<i64>().unwrap();
        // nothing open: ten minutes from now
        let before = unix_now();
        mark_active(&t.store);
        let until = read();
        assert!((before + STEP_SECONDS..=unix_now() + STEP_SECONDS).contains(&until), "{until}");
        let meta = std::fs::symlink_metadata(t.store.state.join(ACTIVE_FILE)).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        // a reading open: a day from its start
        let started = unix_now() - 3600;
        Reading { active: true, spread: "free".into(), started, ..Reading::default() }.save(&t.store).unwrap();
        mark_active(&t.store);
        assert_eq!(read(), started + READING_OPEN_SECONDS);
        // the menu up, or a reading that lapsed: ten minutes again
        Reading { choosing: unix_now(), ..Reading::default() }.save(&t.store).unwrap();
        let before = unix_now();
        mark_active(&t.store);
        assert!((before + STEP_SECONDS..=unix_now() + STEP_SECONDS).contains(&read()));
        Reading { active: true, spread: "free".into(), started: unix_now() - 2 * READING_OPEN_SECONDS, ..Reading::default() }
            .save(&t.store)
            .unwrap();
        let before = unix_now();
        mark_active(&t.store);
        assert!((before + STEP_SECONDS..=unix_now() + STEP_SECONDS).contains(&read()));
    }

    #[test]
    fn the_marker_is_never_more_than_a_day_ahead() {
        let now = 1_800_000_000;
        let open = |started| Reading { active: true, started, ..Reading::default() };
        assert_eq!(active_until(&open(now - 100), now), now - 100 + READING_OPEN_SECONDS);
        // a start time in the future (a wrong clock, a changed file) cannot push the marker past a day from now
        assert_eq!(active_until(&open(now + 999_999_999), now), now + READING_OPEN_SECONDS);
        assert_eq!(active_until(&Reading::default(), now), now + STEP_SECONDS);
        // the ends of the range: no overflow, and never a minus sign in the marker
        assert_eq!(active_until(&open(i64::MAX), now), now + READING_OPEN_SECONDS);
        assert_eq!(active_until(&open(i64::MIN), now), 0);
        assert_eq!(active_until(&open(0), i64::MAX), READING_OPEN_SECONDS);
    }

    /// Times in a reading file are numbers anyone could have written: the largest and the smallest must neither stop the
    /// program nor put anything but digits in the marker.
    #[test]
    fn times_at_the_ends_of_the_range_do_no_harm() {
        assert_eq!(since(i64::MIN), i64::MAX);
        assert!(since(i64::MAX) < i64::MIN + SECOND);
        assert!((0..2 * SECOND).contains(&since(unix_now())));
        let t = Scratch::new("reading-extreme-times");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let path = t.store.state.join("reading.json");
        for started in [i64::MAX, i64::MIN, -1, 0] {
            for choosing in [i64::MAX, i64::MIN, 0] {
                std::fs::write(&path, format!("{{\"active\":true,\"spread\":\"free\",\"started\":{started},\"choosing\":{choosing}}}"))
                    .unwrap();
                let r = Reading::load(&t.store);
                assert!(!r.active && !r.choosing(), "{started} {choosing}");
                mark_active(&t.store);
                let marker = std::fs::read_to_string(t.store.state.join(ACTIVE_FILE)).unwrap();
                assert!(!marker.is_empty() && marker.bytes().all(|b| b.is_ascii_digit()), "{marker:?}");
                assert!(marker.parse::<i64>().unwrap() <= unix_now() + READING_OPEN_SECONDS);
            }
        }
        // a clock that was set back a little leaves a reading open and a menu up; a time further ahead than either lasts
        // does not keep them for good
        let now = unix_now();
        let open = |started| Reading { active: true, spread: "free".into(), started, ..Reading::default() };
        open(now + 3600).save(&t.store).unwrap();
        assert!(Reading::load(&t.store).active);
        open(now + 2 * READING_OPEN_SECONDS).save(&t.store).unwrap();
        assert!(!Reading::load(&t.store).active);
        assert!(Reading { choosing: now + 60, ..Reading::default() }.choosing());
        assert!(!Reading { choosing: now + 2 * STEP_SECONDS, ..Reading::default() }.choosing());
        assert!(!Reading { choosing: i64::MAX, ..Reading::default() }.choosing());
    }
}
