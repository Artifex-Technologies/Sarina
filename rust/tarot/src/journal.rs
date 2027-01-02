//! Go: `journal.go`: the journal, every finished reading and every card of the day, one JSON object per line in
//! `journal.jsonl` in the data folder, on this computer only; and the two tools over it (`tarot_daily`, `tarot_journal`).
//! The file is small (a line per reading) and is written back whole on each change.
//!
//! Dates are local time, as the Go program wrote them (through the `sarina` library's Go time zone code): the card of the
//! day is "today's" by the local calendar day.
//!
//! The journal holds free text (a question, a summary, a reflection) that was once said or written by a model: it is
//! only ever given back inside a tool's answer, which Sarina labels as untrusted data. An entry whose cards are not among
//! the 78 is kept as it is and simply has no card to show (the Go program stopped on one).

use crate::deck::{deck, sentences};
use crate::json;
use crate::learn::Progress;
use crate::methods::Settings;
use crate::parse::parse_card;
use crate::reading::{spread_name, Drawn};
use crate::store::{self, Store};
use crate::tools::{Args, Reply};
use crate::view::{auto_show, daily_view, journal_view, write_view, Shown};
use sarina::gojson::{self, Value};
use sarina::gotext;
use sarina::gotime::Time;
use std::collections::BTreeMap;

/// One line of the journal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JournalEntry {
    pub id: String,
    /// "reading" or "daily"
    pub kind: String,
    /// RFC 3339, local time
    pub date: String,
    pub question: String,
    pub spread: String,
    pub mode: String,
    pub cards: Vec<Drawn>,
    /// Sarina's overall reading, as said
    pub summary: String,
    /// the person's look back (daily card)
    pub reflection: String,
}

impl JournalEntry {
    fn from_json(v: &Value) -> JournalEntry {
        JournalEntry {
            id: json::text_or_empty(v, "id"),
            kind: json::text_or_empty(v, "type"),
            date: json::text_or_empty(v, "date"),
            question: json::text_or_empty(v, "question"),
            spread: json::text_or_empty(v, "spread"),
            mode: json::text_or_empty(v, "mode"),
            cards: json::list(v, "cards").iter().map(Drawn::from_json).collect(),
            summary: json::text_or_empty(v, "summary"),
            reflection: json::text_or_empty(v, "reflection"),
        }
    }

    fn to_json(&self) -> String {
        json::end(
            json::obj()
                .str("id", &self.id)
                .str("type", &self.kind)
                .str("date", &self.date)
                .str_omit("question", &self.question)
                .str_omit("spread", &self.spread)
                .str_omit("mode", &self.mode)
                .raw("cards", &json::array(self.cards.iter().map(Drawn::to_json)))
                .str_omit("summary", &self.summary)
                .str_omit("reflection", &self.reflection),
        )
    }
}

fn journal_path(st: &Store) -> std::path::PathBuf {
    st.data.join("journal.jsonl")
}

/// The journal, oldest entry first (a line that is not an entry is left out).
pub fn load_journal(st: &Store) -> Vec<JournalEntry> {
    let Ok(body) = std::fs::read(journal_path(st)) else { return Vec::new() };
    let lines = body.split(|b| *b == b'\n').filter_map(|line| gojson::parse(line).ok());
    lines.filter(|v| matches!(v, Value::Object(_))).map(|v| JournalEntry::from_json(&v)).filter(|e| !e.id.is_empty()).collect()
}

/// Writes the whole journal back.
pub fn save_journal(st: &Store, es: &[JournalEntry]) -> Result<(), String> {
    let mut body = String::new();
    for e in es {
        body.push_str(&e.to_json());
        body.push('\n');
    }
    store::write_private(&journal_path(st), body.as_bytes())
}

pub fn add_journal(st: &Store, e: JournalEntry) -> Result<(), String> {
    let mut es = load_journal(st);
    es.push(e);
    save_journal(st, &es)
}

// ---- Go's time.Format for the layouts the journal uses, in the time's own zone

/// `t.Format(time.RFC3339)`.
pub fn rfc3339(t: &Time) -> String {
    let (y, m, d, hh, mm, ss, _) = t.civil();
    let zone = match t.offset() / 60 {
        0 => "Z".to_owned(),
        minutes => format!("{}{:02}:{:02}", if minutes < 0 { '-' } else { '+' }, minutes.abs() / 60, minutes.abs() % 60),
    };
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}{zone}")
}

/// `t.Format("2006-01-02")`.
pub fn day(t: &Time) -> String {
    let (y, m, d, ..) = t.civil();
    format!("{y:04}-{m:02}-{d:02}")
}

/// A new entry's id: `t.Format("20060102-150405.000")`.
pub fn new_id(t: &Time) -> String {
    let (y, m, d, hh, mm, ss, _) = t.civil();
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}.{:03}", t.nanos() / 1_000_000)
}

/// `t.Format("15:04")`.
pub fn time_of_day(t: &Time) -> String {
    let (_, _, _, hh, mm, ..) = t.civil();
    format!("{hh:02}:{mm:02}")
}

/// `t.Format("Monday 2 January 2006")`.
pub fn long_day(t: &Time) -> String {
    format!("{} {:04}", weekday_day_month(t), t.civil().0)
}

/// `t.Format("Monday 2 January")`.
fn weekday_day_month(t: &Time) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (_, m, d, _, _, _, weekday) = t.civil();
    format!("{} {d} {}", DAYS[weekday % 7], MONTHS[(m as usize + 11) % 12])
}

/// An entry in one line: when, what kind, the cards, the question.
pub fn entry_title(e: &JournalEntry) -> String {
    // a date that does not parse is Go's zero time, as the Go program showed it
    let when = weekday_day_month(&Time::parse_rfc3339(&e.date).unwrap_or_default());
    let cards: Vec<String> = e.cards.iter().filter_map(|d| Some(deck().card(&d.id)?.title(d.reversed))).collect();
    if e.kind == "daily" {
        return format!("{when}, card of the day: {}", cards.join(", "));
    }
    let mut s = format!("{when}, {}: {}", spread_name(&e.spread), cards.join("; "));
    if !e.question.is_empty() {
        s.push_str(&format!(" (question: {})", e.question));
    }
    s
}

/// Today's card of the day, if one was drawn: its place in `es`.
fn today_daily(es: &[JournalEntry], now: &Time) -> Option<usize> {
    let today = day(now);
    es.iter().rposition(|e| e.kind == "daily" && e.date.starts_with(&today))
}

/// `tarot_daily`: the card of the day: draw it (`card`), read it back (no arguments), or keep the look back on the day
/// (`reflection`).
pub fn tool_daily(st: &Store, args: &Args) -> Reply {
    let now = Time::now_local();
    let (card, reflection) = (args.text("card"), args.text("reflection"));
    let mut es = load_journal(st);
    let today = today_daily(&es, &now);
    if !reflection.is_empty() {
        let Some(i) = today else {
            return ("No card of the day was drawn today, so there is nothing to look back on.\nNEXT STEP: Say so briefly and offer to draw one now.".to_owned(), false);
        };
        es[i].reflection = reflection;
        if let Err(e) = save_journal(st, &es) {
            return (format!("Could not keep the reflection: {e}"), true);
        }
        if let Some(v) = daily_view(st, &es[i]) {
            write_view(st, &Shown::Daily(v));
        }
        return (
            format!(
                "Kept in the journal with today's card ({}).\nNEXT STEP: In two or three spoken sentences, connect what they said about their day with the card's meaning, kindly, and say it is saved in their journal.",
                entry_title(&es[i])
            ),
            false,
        );
    }
    if card.is_empty() {
        let drawn = today.and_then(|i| Some((i, es[i].cards.first()?))).and_then(|(i, d)| Some((i, deck().card(&d.id)?, d.reversed)));
        let Some((i, c, reversed)) = drawn else {
            return ("No card of the day yet today.\nNEXT STEP: Invite the owner to draw one card for the day and tell you what it is; then call tarot_daily with it.".to_owned(), false);
        };
        if let Some(v) = daily_view(st, &es[i]) {
            write_view(st, &Shown::Daily(v));
        }
        return (
            format!(
                "Today's card: {}: {}.\nNEXT STEP: Remind them of the card in one sentence and ask how their day matched it; when they answer, call tarot_daily with their words as reflection.",
                c.title(reversed),
                c.meaning(reversed)
            ),
            false,
        );
    }
    let p = parse_card(&card);
    let Some(c) = p.card else {
        return (format!("Not recorded: {} (they said {}).\nNEXT STEP: Ask which card it is.", p.problem, gotext::quote(&card)), false);
    };
    let s = Settings::load(st);
    let reversed = p.reversed && s.reversals;
    let drawn = vec![Drawn { id: c.id.clone(), reversed, position: "The card for the day".to_owned(), guess: String::new() }];
    let i = match today {
        Some(i) => {
            es[i].cards = drawn;
            i
        }
        None => {
            es.push(JournalEntry {
                id: new_id(&now),
                kind: "daily".to_owned(),
                date: rfc3339(&now),
                spread: "day".to_owned(),
                cards: drawn,
                ..JournalEntry::default()
            });
            es.len() - 1
        }
    };
    if let Err(e) = save_journal(st, &es) {
        return (format!("Could not keep the card: {e}"), true);
    }
    let mut pr = Progress::load(st);
    pr.saw(&c.id);
    let _ = pr.save(st);
    if let Some(v) = daily_view(st, &es[i]) {
        write_view(st, &Shown::Daily(v));
    }
    let mut b = String::from(auto_show(st));
    b.push_str(&format!("Card of the day: {}. Meaning: {}.\n", c.title(reversed), c.meaning(reversed)));
    if p.reversed && !s.reversals {
        b.push_str("Reversals are off, so it is read upright.\n");
    }
    b.push_str(&format!("Why: {}\n", c.blocks(&s.deck_name).join(" ")));
    b.push_str("NEXT STEP: In two or three spoken sentences, give the card as a theme to notice today (not a prediction), and say that this evening they can tell you how the day matched it.");
    (b, false)
}

/// `tarot_journal`: the newest entries and the cards that keep coming up, or every time one card came up (`card`).
pub fn tool_journal(st: &Store, args: &Args) -> Reply {
    let es = load_journal(st);
    if es.is_empty() {
        return (
            "The tarot journal is empty: readings and cards of the day are kept here once they are finished.\nNEXT STEP: Say so briefly."
                .to_owned(),
            false,
        );
    }
    let mut b = String::new();
    let q = args.text("card");
    if !q.is_empty() {
        let p = parse_card(&q);
        let Some(c) = p.card else {
            return (format!("No card matched {} ({}).\nNEXT STEP: Ask which card they mean.", gotext::quote(&q), p.problem), false);
        };
        let hits: Vec<&JournalEntry> = es.iter().filter(|e| e.cards.iter().any(|d| d.id == c.id)).collect();
        b.push_str(&format!("{} came up {} time(s) in the journal.\n", c.name, hits.len()));
        for e in hits.iter().rev().take(5) {
            b.push_str(&format!("- {}\n", entry_title(e)));
        }
        write_view(st, &Shown::Journal(journal_view(st, &es, &c.id)));
        b.push_str("NEXT STEP: Tell the owner in two or three spoken sentences when it came up and what that might say.");
        return (b, false);
    }
    b.push_str("Recent entries (newest first):\n");
    for e in es.iter().rev().take(5) {
        b.push_str(&format!("- {}", entry_title(e)));
        if !e.summary.is_empty() {
            b.push_str(&format!(". Summary: {}", sentences(&e.summary, 200)));
        }
        if !e.reflection.is_empty() {
            b.push_str(&format!(". Their reflection: {}", sentences(&e.reflection, 160)));
        }
        b.push('\n');
    }
    let rec = recurring(&es);
    if !rec.is_empty() {
        b.push_str(&format!("Cards that keep coming up: {}.\n", rec.join(", ")));
    }
    write_view(st, &Shown::Journal(journal_view(st, &es, "")));
    b.push_str("NEXT STEP: Summarise in two to four spoken sentences: the latest readings and any card that keeps coming up.");
    (b, false)
}

/// The cards drawn more than once in the journal, most often first (at most five).
pub fn recurring(es: &[JournalEntry]) -> Vec<String> {
    let mut n: BTreeMap<&str, usize> = BTreeMap::new();
    for d in es.iter().flat_map(|e| &e.cards) {
        *n.entry(d.id.as_str()).or_default() += 1;
    }
    // by count, most first; cards of one count by id (the map's order, which the stable sort keeps)
    let mut all: Vec<(&str, usize)> = n.into_iter().filter(|(_, count)| *count >= 2).collect();
    all.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    all.iter().filter_map(|(id, count)| Some(format!("{} ({count} times)", deck().card(id)?.name))).take(5).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Scratch;
    use crate::tools::args;

    /// Go: TestDailyCardAndReflection.
    #[test]
    fn daily_card_and_reflection() {
        let t = Scratch::new("daily");
        assert!(tool_daily(&t.store, &Args::none()).0.contains("No card of the day yet"));
        let (out, _) = tool_daily(&t.store, &args(&[("card", "the star")]));
        assert!(out.contains("Card of the day: The Star"), "{out}");
        let (out, _) = tool_daily(&t.store, &Args::none());
        assert!(out.contains("Today's card: The Star"), "{out}");
        tool_daily(&t.store, &args(&[("reflection", "a calm day, things felt hopeful")]));
        let es = load_journal(&t.store);
        assert!(es.len() == 1 && es[0].kind == "daily" && !es[0].reflection.is_empty(), "{es:?}");
    }

    #[test]
    fn the_daily_card_can_be_replaced_and_is_one_a_day() {
        let t = Scratch::new("daily-replace");
        let (out, _) = tool_daily(&t.store, &args(&[("reflection", "a long day")]));
        assert!(out.contains("nothing to look back on"), "{out}");
        tool_daily(&t.store, &args(&[("card", "the star")]));
        let (out, _) = tool_daily(&t.store, &args(&[("card", "the moon reversed")]));
        assert!(out.contains("Card of the day: The Moon, reversed"), "{out}");
        let es = load_journal(&t.store);
        assert_eq!(es.len(), 1);
        assert_eq!(
            es[0].cards,
            vec![Drawn { id: "the-moon".into(), reversed: true, position: "The card for the day".into(), guess: String::new() }]
        );
        assert!(es[0].date.starts_with(&day(&Time::now_local())) && es[0].spread == "day");
        assert_eq!(Progress::load(&t.store).cards["the-star"].seen, 1);
        let (out, _) = tool_daily(&t.store, &args(&[("card", "banana")]));
        assert!(out.starts_with("Not recorded: no tarot card was recognised (they said \"banana\")."), "{out}");
        // reversals off: read upright, and said
        Settings { reversals: false, ..Settings::default() }.save(&t.store).unwrap();
        let (out, _) = tool_daily(&t.store, &args(&[("card", "the sun reversed")]));
        assert!(out.contains("Card of the day: The Sun.") && out.contains("Reversals are off, so it is read upright."), "{out}");
        // yesterday's card is not today's
        let mut es = load_journal(&t.store);
        es[0].date = "2001-02-03T04:05:06Z".into();
        save_journal(&t.store, &es).unwrap();
        assert!(tool_daily(&t.store, &Args::none()).0.contains("No card of the day yet"));
        let view = t.store.read_state("view.json").unwrap();
        assert_eq!(json::text(&view, "kind"), Some("daily"));
    }

    #[test]
    fn the_journal_file_is_the_go_one() {
        let t = Scratch::new("journal-file");
        // a line as the Go program wrote it, one this program does not know the members of, and rubbish between
        let go_line = r#"{"id":"20261026-210455.123","type":"reading","date":"2026-10-26T21:04:55+01:00","question":"work","spread":"three","mode":"read","cards":[{"id":"the-tower","reversed":false,"position":"Past"},{"id":"eight-of-pentacles","reversed":true,"position":"Present","guess":"effort"}],"summary":"A shake-up \u0026 a start."}"#;
        std::fs::create_dir_all(&t.store.data).unwrap();
        std::fs::write(
            journal_path(&t.store),
            format!("{go_line}\nnot json\n\n[1]\n{{\"type\":\"reading\"}}\n{{\"id\":\"x\",\"cards\":null}}\n"),
        )
        .unwrap();
        let es = load_journal(&t.store);
        assert_eq!(es.len(), 2, "{es:?}");
        assert_eq!((es[0].question.as_str(), es[0].cards.len(), es[0].summary.as_str()), ("work", 2, "A shake-up & a start."));
        assert_eq!(es[0].cards[1].guess, "effort");
        assert_eq!(
            entry_title(&es[0]),
            "Monday 26 October, a three-card spread (past, present, future): The Tower; Eight of Pentacles, reversed (question: work)"
        );
        // written back, the Go line is byte for byte what it was
        save_journal(&t.store, &es).unwrap();
        let text = std::fs::read_to_string(journal_path(&t.store)).unwrap();
        assert_eq!(text, format!("{go_line}\n{{\"id\":\"x\",\"type\":\"\",\"date\":\"\",\"cards\":[]}}\n"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(journal_path(&t.store)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn hostile_journal_entries_do_no_harm() {
        let t = Scratch::new("hostile-journal");
        let today = rfc3339(&Time::now_local());
        let es = vec![
            JournalEntry { id: "a".into(), kind: "daily".into(), date: today.clone(), ..JournalEntry::default() },
            JournalEntry {
                id: "b".into(),
                kind: "daily".into(),
                date: "not a date".into(),
                cards: vec![Drawn { id: "no-such-card".into(), ..Drawn::default() }],
                ..JournalEntry::default()
            },
            JournalEntry {
                id: "c".into(),
                kind: "reading".into(),
                date: today,
                spread: "no-spread".into(),
                cards: vec![Drawn { id: "x".into(), ..Drawn::default() }, Drawn { id: "x".into(), ..Drawn::default() }],
                ..JournalEntry::default()
            },
        ];
        save_journal(&t.store, &es).unwrap();
        // today's daily entry holds no card: it reads as none drawn, and a reflection is still kept without a view
        assert!(tool_daily(&t.store, &Args::none()).0.contains("No card of the day yet"));
        assert!(tool_daily(&t.store, &args(&[("reflection", "fine")])).0.starts_with("Kept in the journal"));
        assert_eq!(entry_title(&es[1]), "Monday 1 January, card of the day: ");
        assert!(recurring(&es).is_empty(), "a card that is not one of the 78 has no name to list");
        let (out, err) = tool_journal(&t.store, &Args::none());
        assert!(!err && out.contains("Recent entries"), "{out}");
        let (out, _) = tool_journal(&t.store, &args(&[("card", "queen")]));
        assert!(out.starts_with("No card matched \"queen\" (the suit was not clear)."), "{out}");
        assert_eq!(load_journal(&t.store).len(), 3, "nothing was lost");
    }

    #[test]
    fn go_time_layouts() {
        // 2026-10-26 21:04:55.123 UTC, a Monday
        let t = Time::from_unix(1_793_048_695, 123_000_000);
        assert_eq!(rfc3339(&t), "2026-10-26T21:04:55Z");
        assert_eq!(new_id(&t), "20261026-210455.123");
        assert_eq!(day(&t), "2026-10-26");
        assert_eq!(weekday_day_month(&t), "Monday 26 October");
        let plus = Time::parse_rfc3339("2026-03-01T00:30:00+05:30").unwrap();
        assert_eq!(rfc3339(&plus), "2026-03-01T00:30:00+05:30");
        assert_eq!(weekday_day_month(&plus), "Sunday 1 March");
        let minus = Time::parse_rfc3339("2026-12-31T23:59:59-08:00").unwrap();
        assert_eq!(rfc3339(&minus), "2026-12-31T23:59:59-08:00");
        assert_eq!((day(&minus), weekday_day_month(&minus)), ("2026-12-31".to_owned(), "Thursday 31 December".to_owned()));
        assert_eq!(weekday_day_month(&Time::default()), "Monday 1 January");
    }

    #[test]
    fn the_journal_tool_on_an_empty_journal() {
        let t = Scratch::new("journal-empty");
        assert!(tool_journal(&t.store, &Args::none()).0.starts_with("The tarot journal is empty"));
        assert!(!t.store.state.join("view.json").exists());
    }

    #[test]
    fn recurring_cards_most_often_first() {
        let entry = |ids: &[&str]| JournalEntry {
            id: "e".into(),
            cards: ids.iter().map(|id| Drawn { id: (*id).to_owned(), ..Drawn::default() }).collect(),
            ..JournalEntry::default()
        };
        let es =
            [entry(&["the-sun", "the-moon", "death"]), entry(&["the-sun", "the-moon"]), entry(&["the-sun", "ace-of-cups", "ace-of-cups"])];
        assert_eq!(recurring(&es), ["The Sun (3 times)", "Ace of Cups (2 times)", "The Moon (2 times)"]);
    }
}
