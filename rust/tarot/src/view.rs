//! Go: `view.go`: what the tarot window shows. The tools write `view.json` in the state folder and the window
//! (`sarina-tarot-window`, another package's program) redraws when the file changes. It is a display only: nothing in it
//! is ever read back as an instruction. The file's exact shape is written down in `rust/tarot/VIEW.md`, because the
//! window's repository reads it; a change here is a change to that contract.
//!
//! Opening and closing the window is here too, and differs from the Go program on purpose. The only program ever started
//! is the one named `sarina-tarot-window` in the folder of this program's own executable: nothing is looked up in `PATH`
//! or in the home folder, and no environment variable names another. "The window is open" means the process whose id is
//! in `window.pid` runs exactly that file. Nothing is signalled: closing the window is a view of kind `close`, which the
//! window obeys itself, and no window manager is talked to. Without the window program everything works by voice alone.

use crate::deck::{deck, Card, SUITS};
use crate::journal::{entry_title, recurring, JournalEntry};
use crate::json;
use crate::learn::{Progress, KNOWN_BOX};
use crate::menu::{menu_view, MenuView};
use crate::methods::{yes_no, Settings};
use crate::reading::{positions, spread_name, Reading};
use crate::store::Store;
use crate::tools::Reply;
use sarina::gotime::Time;
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One card as the window draws it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardView {
    pub id: String,
    pub name: String,
    pub reversed: bool,
    pub position: String,
    pub keywords: String,
    pub element: String,
    pub suit: String,
    pub rank: String,
    pub major: bool,
    pub n: i64,
    /// the card's picture, when the data folder has one (`cards/<id>.png`)
    pub image: String,
}

impl CardView {
    pub fn to_json(&self) -> String {
        json::end(
            json::obj()
                .str("id", &self.id)
                .str("name", &self.name)
                .bool("reversed", self.reversed)
                .str_omit("position", &self.position)
                .str("keywords", &self.keywords)
                .str("element", &self.element)
                .str_omit("suit", &self.suit)
                .str_omit("rank", &self.rank)
                .bool("major", self.major)
                .int("n", self.n)
                .str_omit("image", &self.image),
        )
    }
}

fn cards_json(cards: &[CardView]) -> String {
    json::array(cards.iter().map(CardView::to_json))
}

fn counts_json(counts: &BTreeMap<String, i64>) -> String {
    let mut o = json::obj();
    for (k, n) in counts {
        o = o.int(k, *n);
    }
    json::end(o)
}

/// A reading, in progress or finished.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadingView {
    pub spread: String,
    pub spread_title: String,
    pub positions: Vec<String>,
    pub question: String,
    pub mode: String,
    pub cards: Vec<CardView>,
    /// the index of the newest card (-1 before the first)
    pub last: i64,
    pub finished: bool,
    pub summary: String,
    pub patterns: Vec<String>,
    pub techniques: Vec<String>,
    pub suits: BTreeMap<String, i64>,
    pub elements: BTreeMap<String, i64>,
    pub quintessence: Option<CardView>,
    pub yes_no: String,
}

impl ReadingView {
    pub fn to_json(&self) -> String {
        let mut o = json::obj()
            .str("spread", &self.spread)
            .str("spread_title", &self.spread_title)
            .strs("positions", &self.positions)
            .str_omit("question", &self.question)
            .str("mode", &self.mode)
            .raw("cards", &cards_json(&self.cards))
            .int("last", self.last)
            .bool("finished", self.finished)
            .str_omit("summary", &self.summary);
        if !self.patterns.is_empty() {
            o = o.strs("patterns", &self.patterns);
        }
        if !self.techniques.is_empty() {
            o = o.strs("techniques", &self.techniques);
        }
        if !self.suits.is_empty() {
            o = o.raw("suits", &counts_json(&self.suits));
        }
        if !self.elements.is_empty() {
            o = o.raw("elements", &counts_json(&self.elements));
        }
        if let Some(q) = &self.quintessence {
            o = o.raw("quintessence", &q.to_json());
        }
        json::end(o.str_omit("yes_no", &self.yes_no))
    }
}

/// A lesson: its facts and the picture that goes with it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LessonView {
    pub index: i64,
    pub total: i64,
    pub title: String,
    pub facts: Vec<String>,
    pub question: String,
    pub visual: String,
    /// the major arcana to light up, from and to (-1, -1: none)
    pub highlight: [i64; 2],
}

impl LessonView {
    pub fn to_json(&self) -> String {
        json::end(
            json::obj()
                .int("index", self.index)
                .int("total", self.total)
                .str("title", &self.title)
                .strs("facts", &self.facts)
                .str("question", &self.question)
                .str("visual", &self.visual)
                .raw("highlight", &format!("[{},{}]", self.highlight[0], self.highlight[1])),
        )
    }
}

/// A quiz question, before or after the answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuizView {
    pub card: CardView,
    pub answered: bool,
    pub result: String,
    pub meaning: String,
}

impl QuizView {
    pub fn to_json(&self) -> String {
        json::end(
            json::obj()
                .raw("card", &self.card.to_json())
                .bool("answered", self.answered)
                .str_omit("result", &self.result)
                .str_omit("meaning", &self.meaning),
        )
    }
}

/// How well each of the 78 cards is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProgressView {
    pub known: i64,
    /// id, name and box of every card, in the deck's order
    pub cards: Vec<(String, String, i64)>,
    pub summary: Vec<String>,
}

impl ProgressView {
    pub fn to_json(&self) -> String {
        let cards = self.cards.iter().map(|(id, name, b)| json::end(json::obj().str("id", id).str("name", name).int("box", *b)));
        json::end(json::obj().int("known", self.known).raw("cards", &json::array(cards)).strs("summary", &self.summary))
    }
}

/// The card of the day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DailyView {
    pub card: CardView,
    pub date: String,
    pub reflection: String,
}

impl DailyView {
    pub fn to_json(&self) -> String {
        json::end(json::obj().raw("card", &self.card.to_json()).str("date", &self.date).str_omit("reflection", &self.reflection))
    }
}

/// The journal's newest entries (all of them, or the ones with one card).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JournalView {
    /// each entry's title and cards
    pub entries: Vec<(String, Vec<CardView>)>,
    pub recurring: Vec<String>,
    /// the card looked for, by name ("" for the whole journal)
    pub card: String,
}

impl JournalView {
    pub fn to_json(&self) -> String {
        let entries = self.entries.iter().map(|(title, cards)| json::end(json::obj().str("title", title).raw("cards", &cards_json(cards))));
        let mut o = json::obj().raw("entries", &json::array(entries));
        if !self.recurring.is_empty() {
            o = o.strs("recurring", &self.recurring);
        }
        json::end(o.str_omit("card", &self.card))
    }
}

/// What the window is to show: the view's kind with what belongs to it.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// nothing in progress
    Idle,
    /// the window is to close itself
    Close,
    Reading(ReadingView),
    Menu(MenuView),
    Lesson(LessonView),
    /// a quiz question with the progress grid beside it
    Quiz(QuizView, ProgressView),
    Progress(ProgressView),
    Daily(DailyView),
    Journal(JournalView),
    Settings(Settings),
}

impl Shown {
    /// The view's `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Shown::Idle => "idle",
            Shown::Close => "close",
            Shown::Reading(_) => "reading",
            Shown::Menu(_) => "menu",
            Shown::Lesson(_) => "lesson",
            Shown::Quiz(..) => "quiz",
            Shown::Progress(_) => "progress",
            Shown::Daily(_) => "daily",
            Shown::Journal(_) => "journal",
            Shown::Settings(_) => "settings",
        }
    }

    /// The whole view file, compact. `seq` is when it was written, in Unix nanoseconds: it only ever grows.
    pub fn to_json(&self, seq: i64) -> String {
        let o = json::obj().int("seq", seq).str("kind", self.kind());
        json::end(match self {
            Shown::Idle | Shown::Close => o,
            Shown::Reading(v) => o.raw("reading", &v.to_json()),
            Shown::Menu(v) => o.raw("menu", &v.to_json()),
            Shown::Lesson(v) => o.raw("lesson", &v.to_json()),
            Shown::Quiz(q, p) => o.raw("quiz", &q.to_json()).raw("progress", &p.to_json()),
            Shown::Progress(v) => o.raw("progress", &v.to_json()),
            Shown::Daily(v) => o.raw("daily", &v.to_json()),
            Shown::Journal(v) => o.raw("journal", &v.to_json()),
            Shown::Settings(v) => o.raw("settings", &v.to_json()),
        })
    }
}

/// Writes the view file. A view that cannot be written is not an error: the window is only a display.
pub fn write_view(st: &Store, v: &Shown) {
    let now = Time::now();
    let seq = now.unix().saturating_mul(1_000_000_000).saturating_add(i64::from(now.nanos()));
    let _ = st.write_state("view.json", &v.to_json(seq));
}

fn card_image(st: &Store, id: &str) -> String {
    let p = st.data.join("cards").join(format!("{id}.png"));
    if p.is_file() {
        p.to_string_lossy().into_owned()
    } else {
        String::new()
    }
}

/// One card as the window draws it.
pub fn card_view(st: &Store, c: &Card, reversed: bool, position: &str) -> CardView {
    CardView {
        id: c.id.clone(),
        name: c.name.clone(),
        reversed,
        position: position.to_owned(),
        keywords: c.meaning(reversed).to_owned(),
        element: c.element().to_owned(),
        suit: c.suit.to_owned(),
        rank: c.rank.to_owned(),
        major: c.major,
        n: c.n,
        image: card_image(st, &c.id),
    }
}

/// A reading as the window draws it; a finished one carries the patterns, the counts and the quintessence card.
pub fn reading_view(st: &Store, r: &Reading, finished: bool, summary: &str) -> ReadingView {
    let s = Settings::load(st);
    let drawn: Vec<(&Card, bool, &str)> =
        r.cards.iter().filter_map(|d| Some((deck().card(&d.id)?, d.reversed, d.position.as_str()))).collect();
    let mut rv = ReadingView {
        spread: r.spread.clone(),
        spread_title: spread_name(&r.spread).to_owned(),
        positions: positions(&r.spread).iter().map(|p| (*p).to_owned()).collect(),
        question: r.question.clone(),
        mode: r.mode.clone(),
        cards: drawn.iter().map(|(c, rev, pos)| card_view(st, c, *rev, pos)).collect(),
        last: drawn.len() as i64 - 1,
        finished,
        summary: summary.to_owned(),
        ..ReadingView::default()
    };
    if r.spread == "yesno" && drawn.len() == 1 {
        rv.yes_no = yes_no(drawn[0].0, drawn[0].1).to_owned();
    }
    if finished {
        rv.patterns = r.patterns();
        rv.techniques = r.techniques(&s);
        for (c, _, _) in &drawn {
            let suit = if c.major { "major" } else { c.suit };
            *rv.suits.entry(suit.to_owned()).or_default() += 1;
            *rv.elements.entry(c.element().to_owned()).or_default() += 1;
        }
        rv.quintessence = r.quintessence_of(&s).map(|q| card_view(st, q, false, "Quintessence"));
    }
    rv
}

/// A card of the day as the window draws it (none for an entry without a card of the 78).
pub fn daily_view(st: &Store, e: &JournalEntry) -> Option<DailyView> {
    let d = e.cards.first()?;
    let card = card_view(st, deck().card(&d.id)?, d.reversed, "The card for the day");
    Some(DailyView { card, date: e.date.clone(), reflection: e.reflection.clone() })
}

/// The journal's six newest entries; with `card` (an id), the six newest that hold it.
pub fn journal_view(st: &Store, es: &[JournalEntry], card: &str) -> JournalView {
    let mut jv = JournalView {
        recurring: recurring(es),
        card: deck().card(card).map(|c| c.name.clone()).unwrap_or_default(),
        ..JournalView::default()
    };
    for e in es.iter().rev().filter(|e| card.is_empty() || e.cards.iter().any(|d| d.id == card)).take(6) {
        let cards = e.cards.iter().filter_map(|d| Some(card_view(st, deck().card(&d.id)?, d.reversed, &d.position))).collect();
        jv.entries.push((entry_title(e), cards));
    }
    jv
}

/// The progress grid.
pub fn progress_view(p: &Progress) -> ProgressView {
    let mut pv = ProgressView { summary: p.summary(), ..ProgressView::default() };
    for c in &deck().cards {
        let b = p.cards.get(&c.id).map_or(0, |cp| cp.box_);
        if b >= KNOWN_BOX {
            pv.known += 1;
        }
        pv.cards.push((c.id.clone(), c.name.clone(), b));
    }
    pv
}

/// The picture a lesson shows in the window, and which major arcana to light up (-1, -1: none).
pub fn lesson_visual(title: &str) -> (String, [i64; 2]) {
    let t = title.to_lowercase();
    let none = [-1, -1];
    let plain = |name: &str| (name.to_owned(), none);
    if t.contains("deck is built") {
        plain("structure")
    } else if t.contains("part one") {
        ("journey".to_owned(), [0, 7])
    } else if t.contains("part two") {
        ("journey".to_owned(), [8, 14])
    } else if t.contains("part three") {
        ("journey".to_owned(), [15, 21])
    } else if t.contains("journey") {
        ("journey".to_owned(), [0, 21])
    } else if t.contains("suit of") {
        match SUITS.iter().find(|s| t.contains(*s)) {
            Some(s) => (format!("suit:{s}"), none),
            None => plain("structure"),
        }
    } else if t.contains("numbers") {
        plain("numbers")
    } else if t.contains("court") {
        plain("courts")
    } else if t.contains("dignit") {
        plain("dignities")
    } else if t.contains("numerology") {
        plain("numerology")
    } else if t.contains("spread") {
        plain("spreads")
    } else if t.contains("revers") {
        plain("reversals")
    } else if t.contains("journal") {
        plain("journal")
    } else {
        plain("structure")
    }
}

// ---------------------------------------------------------------- opening and closing the window

/// The window program this server may start, as a real file (links followed), when it is there.
fn window_program(st: &Store) -> Option<PathBuf> {
    let program = std::fs::canonicalize(st.window.program.as_ref()?).ok()?;
    program.is_file().then_some(program)
}

/// The window's process id, when the process named in `window.pid` runs exactly the window program beside this
/// executable (a reused number, or any other program of the same name, is not the window).
pub fn window_pid(st: &Store) -> Option<u32> {
    let text = std::fs::read_to_string(st.state.join("window.pid")).ok()?;
    let pid: u32 = text.trim().parse().ok().filter(|pid| *pid > 0)?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    (exe == window_program(st)?).then_some(pid)
}

/// What is in progress, from the state on disk: the open reading, the spread menu while it is up, else nothing. This is
/// the view a window gets that is opened again after `tarot_hide` (whose order to close took the place of the view the
/// last window showed).
fn in_progress(st: &Store) -> Shown {
    let r = Reading::load(st);
    if r.active {
        Shown::Reading(reading_view(st, &r, false, ""))
    } else if r.choosing() {
        Shown::Menu(menu_view(&r.mode, &r.question))
    } else {
        Shown::Idle
    }
}

/// `tarot_show`: opens the tarot window, when there is a screen and the window program is installed.
pub fn tool_show(st: &Store) -> Reply {
    if !st.window.display {
        return ("There is no screen to show the tarot window on (no display in this session).\nNEXT STEP: Carry on by voice only; do not mention the window.".to_owned(), false);
    }
    if window_pid(st).is_some() {
        return (
            "The tarot window is already open.\nNEXT STEP: Carry on; you may say the cards show up in the tarot window.".to_owned(),
            false,
        );
    }
    let Some(program) = window_program(st) else {
        return ("The tarot window is not installed.\nNEXT STEP: Carry on by voice only; do not mention the window.".to_owned(), false);
    };
    // a window that starts must not find the last one's order to close: it finds what is in progress instead
    if st.read_state("view.json").is_some_and(|v| json::text(&v, "kind") == Some("close")) {
        write_view(st, &in_progress(st));
    }
    // a process group of its own: the window outlives this server, which Sarina stops with its whole group
    let started = Command::new(&program).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn();
    match started {
        Err(e) => (format!("Could not open the tarot window: {e}\nNEXT STEP: Carry on by voice only."), false),
        Ok(mut child) => {
            // waited for in the background, so a window closed while this server runs leaves no dead process entry
            let _ = std::thread::Builder::new().spawn(move || {
                let _ = child.wait();
            });
            ("The tarot window is opening on the owner's screen; it shows the cards, lessons and quizzes as you go.\nNEXT STEP: Carry on; you may say once that they can follow along in the tarot window.".to_owned(), false)
        }
    }
}

/// Opens the window when something starts (a reading, lesson, quiz or card of the day) and the person has not turned that
/// off: done by the tools themselves, because asking the model to call `tarot_show` is not reliable. Returns a line for
/// Sarina's answer ("" when nothing was opened).
pub fn auto_show(st: &Store) -> &'static str {
    if !st.window.auto || !Settings::load(st).window || window_pid(st).is_some() {
        return "";
    }
    if tool_show(st).0.starts_with("The tarot window is opening") {
        return "The tarot window has opened on the owner's screen; it follows along by itself (mention it once, at most).\n";
    }
    ""
}

/// `tarot_hide`: tells the window to close itself.
pub fn tool_hide(st: &Store) -> Reply {
    if window_pid(st).is_none() {
        return ("The tarot window is not open.".to_owned(), false);
    }
    write_view(st, &Shown::Close);
    ("The tarot window was closed.\nNEXT STEP: Say so in a few words.".to_owned(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading::Drawn;
    use crate::store::Scratch;
    use sarina::gojson;
    use std::os::unix::fs::PermissionsExt;

    /// Go: TestAFreePullWritesPositionsAsAList.
    #[test]
    fn a_free_pull_writes_positions_as_a_list() {
        let t = Scratch::new("free-positions");
        let r = Reading { active: true, mode: "read".into(), spread: "free".into(), ..Reading::default() };
        let b = reading_view(&t.store, &r, false, "").to_json();
        assert!(b.contains("\"positions\":[]") && b.contains("\"cards\":[]") && !b.contains("null"), "a free pull's lists are lists: {b}");
    }

    #[test]
    fn every_kind_writes_valid_json_without_null() {
        let t = Scratch::new("kinds");
        let tower = card_view(&t.store, deck().card("the-tower").unwrap(), true, "Past");
        let views = [
            Shown::Idle,
            Shown::Close,
            Shown::Reading(ReadingView { cards: vec![tower.clone()], quintessence: Some(tower.clone()), ..ReadingView::default() }),
            Shown::Menu(crate::menu::menu_view("read", "a <question>")),
            Shown::Lesson(LessonView { highlight: [-1, -1], ..LessonView::default() }),
            Shown::Quiz(QuizView { card: tower.clone(), ..QuizView::default() }, progress_view(&Progress::default())),
            Shown::Progress(progress_view(&Progress::default())),
            Shown::Daily(DailyView { card: tower.clone(), date: "2026-01-02T03:04:05Z".into(), reflection: String::new() }),
            Shown::Journal(JournalView::default()),
            Shown::Settings(Settings::default()),
        ];
        for v in &views {
            let text = v.to_json(42);
            let doc = gojson::parse(text.as_bytes()).unwrap_or_else(|e| panic!("{}: {e}: {text}", v.kind()));
            assert_eq!(json::int(&doc, "seq"), Some(42));
            assert_eq!(json::text(&doc, "kind"), Some(v.kind()));
            assert!(!text.contains("null"), "{text}");
            let own = json::members(&doc).iter().filter(|(k, _)| k != "seq" && k != "kind").count();
            let want = match v {
                Shown::Idle | Shown::Close => 0,
                Shown::Quiz(..) => 2,
                _ => 1,
            };
            assert_eq!(own, want, "{}", v.kind());
        }
        assert_eq!(Shown::Close.to_json(7), r#"{"seq":7,"kind":"close"}"#);
        let want = format!(
            r#"{{"id":"the-tower","name":"The Tower","reversed":true,"position":"Past","keywords":{},"element":"fire","major":true,"n":16}}"#,
            json::quoted(&deck().card("the-tower").unwrap().rev)
        );
        assert_eq!(tower.to_json(), want);
    }

    #[test]
    fn a_card_picture_is_named_only_when_the_file_is_there() {
        let t = Scratch::new("picture");
        let sun = deck().card("the-sun").unwrap();
        assert_eq!(card_view(&t.store, sun, false, "").image, "");
        std::fs::create_dir_all(t.store.data.join("cards")).unwrap();
        std::fs::write(t.store.data.join("cards").join("the-sun.png"), b"png").unwrap();
        assert_eq!(card_view(&t.store, sun, false, "").image, t.store.data.join("cards").join("the-sun.png").to_string_lossy());
    }

    #[test]
    fn a_finished_reading_carries_the_counts() {
        let t = Scratch::new("finished");
        let drawn = |id: &str| Drawn { id: id.to_owned(), ..Drawn::default() };
        let r = Reading {
            spread: "free".into(),
            cards: vec![drawn("the-moon"), drawn("two-of-swords"), drawn("no-such-card")],
            ..Reading::default()
        };
        let rv = reading_view(&t.store, &r, true, "a summary");
        assert_eq!((rv.cards.len(), rv.last), (2, 1), "a card that is not one of the 78 is not drawn");
        assert_eq!(rv.suits, BTreeMap::from([("major".to_owned(), 1), ("swords".to_owned(), 1)]));
        assert_eq!(rv.elements, BTreeMap::from([("air".to_owned(), 1), ("water".to_owned(), 1)]));
        assert_eq!(rv.quintessence.as_ref().map(|q| (q.id.as_str(), q.position.as_str())), Some(("judgement", "Quintessence")));
        assert!(!rv.patterns.is_empty() && !rv.techniques.is_empty() && rv.summary == "a summary");
        let one = Reading { spread: "yesno".into(), cards: vec![drawn("the-sun")], ..Reading::default() };
        assert_eq!(reading_view(&t.store, &one, false, "").yes_no, "yes, strongly (an upright major arcana card)");
    }

    #[test]
    fn lesson_pictures() {
        assert_eq!(lesson_visual("The major arcana, part two: the inner world (8 to 14)"), ("journey".to_owned(), [8, 14]));
        assert_eq!(lesson_visual("The Fool's journey"), ("journey".to_owned(), [0, 21]));
        assert_eq!(lesson_visual("The suit of Cups"), ("suit:cups".to_owned(), [-1, -1]));
        assert_eq!(lesson_visual("The suit of nothing").0, "structure");
        assert_eq!(lesson_visual("Reversals are a choice").0, "reversals");
        assert_eq!(lesson_visual("Court cards: people or parts of you").0, "courts");
        assert_eq!(lesson_visual("anything else").0, "structure");
    }

    /// A store whose window program is a made-up script that leaves a file behind when it runs.
    fn with_window(name: &str) -> (Scratch, PathBuf) {
        let mut t = Scratch::new(name);
        let bin = t.root().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join(crate::store::WINDOW_PROGRAM);
        let proof = t.root().join("window-ran");
        crate::store::write_program(&program, format!("#!/bin/sh\necho ran > '{}'\n", proof.display()).as_bytes());
        t.store.window = crate::store::Window { program: Some(program), display: true, auto: true };
        (t, proof)
    }

    fn wait_for(path: &std::path::Path) -> bool {
        for _ in 0..200 {
            if path.exists() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn the_window_beside_the_program_is_started() {
        let (t, proof) = with_window("window-start");
        let (out, err) = tool_show(&t.store);
        assert!(!err && out.starts_with("The tarot window is opening"), "{out}");
        assert!(wait_for(&proof), "the window program beside the executable was not started");
    }

    #[test]
    fn no_screen_no_program_no_window() {
        let (mut t, proof) = with_window("window-none");
        t.store.window.display = false;
        assert!(tool_show(&t.store).0.starts_with("There is no screen"));
        assert_eq!(auto_show(&t.store), "");
        t.store.window.display = true;
        // the program is missing, is a folder, or its place is unknown: not an error, just no window
        let program = t.store.window.program.clone().unwrap();
        std::fs::remove_file(&program).unwrap();
        assert!(tool_show(&t.store).0.starts_with("The tarot window is not installed."));
        std::fs::create_dir(&program).unwrap();
        assert!(tool_show(&t.store).0.starts_with("The tarot window is not installed."));
        t.store.window.program = None;
        assert!(tool_show(&t.store).0.starts_with("The tarot window is not installed."));
        assert_eq!(auto_show(&t.store), "");
        assert_eq!(tool_hide(&t.store).0, "The tarot window is not open.");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!proof.exists());
    }

    #[test]
    fn a_program_that_cannot_run_is_said_not_thrown() {
        let (t, _) = with_window("window-broken");
        let program = t.store.window.program.clone().unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (out, err) = tool_show(&t.store);
        assert!(!err && out.starts_with("Could not open the tarot window: "), "{out}");
        assert_eq!(auto_show(&t.store), "");
    }

    #[test]
    fn the_window_opens_by_itself_unless_switched_off() {
        let (mut t, proof) = with_window("window-auto");
        Settings { window: false, ..Settings::default() }.save(&t.store).unwrap();
        assert_eq!(auto_show(&t.store), "", "the setting is off");
        Settings::default().save(&t.store).unwrap();
        t.store.window.auto = false;
        assert_eq!(auto_show(&t.store), "", "SARINA_TAROT_NO_WINDOW");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!proof.exists());
        t.store.window.auto = true;
        assert!(auto_show(&t.store).starts_with("The tarot window has opened"));
        assert!(wait_for(&proof));
    }

    /// "Open" means the process in window.pid runs exactly the program beside this executable.
    #[test]
    fn the_pid_check_compares_the_whole_path() {
        let (mut t, proof) = with_window("window-pid");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let pid_file = t.store.state.join("window.pid");
        // this test process stands in for a running window
        let me = std::env::current_exe().unwrap();
        std::fs::write(&pid_file, format!("{}\n", std::process::id())).unwrap();
        assert_eq!(window_pid(&t.store), None, "a live process that is not the window program");
        t.store.window.program = Some(me.clone());
        assert_eq!(window_pid(&t.store), Some(std::process::id()));
        // a link to it beside the executable counts: the file it leads to is what runs
        let link = t.root().join("bin").join("link");
        std::os::unix::fs::symlink(&me, &link).unwrap();
        t.store.window.program = Some(link);
        assert_eq!(window_pid(&t.store), Some(std::process::id()));
        // open already: not started again, and hiding it is a view, not a signal
        assert!(tool_show(&t.store).0.starts_with("The tarot window is already open."));
        assert_eq!(auto_show(&t.store), "");
        let (out, _) = tool_hide(&t.store);
        assert!(out.starts_with("The tarot window was closed."), "{out}");
        let view = t.store.read_state("view.json").unwrap();
        assert_eq!(json::text(&view, "kind"), Some("close"));
        assert!(json::int(&view, "seq").unwrap() > 1_700_000_000_000_000_000);
        // hostile pid files
        for body in ["", "0", "-1", "1e3", "99999999999999999999", "self", "../1", " 4194999 "] {
            std::fs::write(&pid_file, body).unwrap();
            assert_eq!(window_pid(&t.store), None, "{body:?}");
        }
        assert!(!proof.exists());
    }

    /// A running program that is merely NAMED like the window, in another folder, is not the window (the Go program
    /// compared the name only).
    #[test]
    fn the_same_name_in_another_folder_is_not_the_window() {
        let (mut t, _) = with_window("window-name");
        std::fs::create_dir_all(&t.store.state).unwrap();
        let shell = std::fs::canonicalize("/bin/sh").unwrap();
        let beside = t.root().join("bin").join(crate::store::WINDOW_PROGRAM);
        let elsewhere = t.root().join("elsewhere").join(crate::store::WINDOW_PROGRAM);
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::remove_file(&beside).unwrap();
        // the two copies are written by a child process, never by this one: a file this process has just written can
        // fail to run with "Text file busy" while another test's thread is starting a program
        let bytes = std::fs::read(&shell).unwrap();
        crate::store::write_program(&beside, &bytes);
        crate::store::write_program(&elsewhere, &bytes);
        // the copy elsewhere runs: it says a line, then waits for one on its standard input. Its line is waited for,
        // because a program that was only just started can still show its parent's executable in /proc for a moment
        let mut child =
            Command::new(&elsewhere).args(["-c", "echo running; read line"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut said = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut said).unwrap();
        assert_eq!(said, "running\n");
        std::fs::write(t.store.state.join("window.pid"), child.id().to_string()).unwrap();
        t.store.window.program = Some(beside);
        let beside_says = window_pid(&t.store);
        t.store.window.program = Some(elsewhere);
        let elsewhere_says = window_pid(&t.store);
        drop(child.stdin.take());
        let _ = child.wait();
        assert_eq!(beside_says, None, "same name, same bytes, another folder");
        assert_eq!(elsewhere_says, Some(child.id()));
    }

    #[test]
    fn a_new_window_does_not_find_an_old_order_to_close() {
        let (t, proof) = with_window("window-stale-close");
        write_view(&t.store, &Shown::Close);
        assert!(tool_show(&t.store).0.starts_with("The tarot window is opening"));
        assert_eq!(json::text(&t.store.read_state("view.json").unwrap(), "kind"), Some("idle"));
        assert!(wait_for(&proof));
    }

    /// Closed in the middle of a reading and opened again, the window shows the reading, not an empty table (the order
    /// to close took the reading's place in the view file).
    #[test]
    fn a_window_opened_again_shows_what_is_in_progress() {
        let (mut t, proof) = with_window("window-reopen");
        t.store.window.auto = false;
        let st = &t.store;
        crate::tools::tool_begin(st, &crate::tools::args(&[("spread", "three"), ("said", "past, present, future"), ("question", "work")]));
        crate::tools::tool_card(st, &crate::tools::args(&[("card", "the tower")]));
        write_view(st, &Shown::Close);
        assert!(tool_show(st).0.starts_with("The tarot window is opening"));
        let view = st.read_state("view.json").unwrap();
        let reading = json::member(&view, "reading").unwrap();
        assert_eq!(json::text(&view, "kind"), Some("reading"));
        assert_eq!(json::text(reading, "question"), Some("work"));
        assert_eq!(json::flag(reading, "finished"), Some(false));
        assert_eq!(json::list(reading, "cards").len(), 1);
        assert!(wait_for(&proof));
        // the menu while it is up
        crate::tools::tool_cancel(st);
        crate::menu::show_menu(st, "learn", "home?");
        write_view(st, &Shown::Close);
        tool_show(st);
        let view = st.read_state("view.json").unwrap();
        assert_eq!(json::text(&view, "kind"), Some("menu"));
        assert_eq!(json::text(json::member(&view, "menu").unwrap(), "mode"), Some("learn"));
        // a view that is not an order to close is left as it is
        crate::tools::tool_progress(st);
        tool_show(st);
        assert_eq!(json::text(&st.read_state("view.json").unwrap(), "kind"), Some("progress"));
    }
}
