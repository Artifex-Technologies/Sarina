//! What a spoken sentence asks to open, by fixed rules: a verb (open, start, launch, run) at the beginning of a part of
//! the sentence, then the app's name. "How do I open Steam" and "don't open Steam" ask for nothing.

use super::entries::{self, App};
use super::{start, Getenv};

/// Names are compared in this form: lowercase words of letters and digits with one space between ("Visual Studio Code",
/// "don't": "dont", "C++": "c plus plus").
pub fn normal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\'' | '\u{2019}' => {}
            '+' => out.push_str(" plus "),
            '#' => out.push_str(" sharp "),
            '&' => out.push_str(" and "),
            c if c.is_alphanumeric() => out.extend(c.to_lowercase()),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Before the verb: how a request begins.
const LEAD_INS: &[&str] = &[
    "hey",
    "hi",
    "hello",
    "ok",
    "okay",
    "alright",
    "so",
    "well",
    "um",
    "uh",
    "yes",
    "yeah",
    "sarina",
    "please",
    "now",
    "then",
    "also",
    "just",
    "quickly",
    "can you",
    "could you",
    "would you",
    "will you",
    "i want to",
    "i want you to",
    "i need you to",
    "id like to",
    "id like you to",
    "i would like to",
    "i would like you to",
    "lets",
    "go ahead",
];
const VERBS: &[&str] = &["open up", "open", "start up", "start", "launch", "run", "fire up"];
/// The verbs that are said of an app rather than of a scan, a timer or a test.
const APP_VERBS: &[&str] = &["open up", "open", "launch"];
const ARTICLES: &[&str] = &["the", "my", "a", "an"];
/// After the name: words that change nothing.
const FILLERS: &[&str] =
    &["please", "for me", "now", "right now", "again", "thanks", "thank you", "sarina", "app", "application", "program", "up"];
/// Words that alone are no part of a name: "open it" doesn't mean Keep It.
const EMPTY: &[&str] = &[
    "it",
    "this",
    "that",
    "these",
    "those",
    "them",
    "one",
    "what",
    "which",
    "and",
    "or",
    "for",
    "of",
    "to",
    "in",
    "on",
    "with",
    "at",
    "by",
    "from",
    "me",
    "my",
    "you",
    "your",
    "us",
    "the",
    "a",
    "an",
    "new",
    "all",
    "everything",
    "something",
    "anything",
];
/// The longest name looked for, in words.
const MAX_WORDS: usize = 10;
/// The most apps one sentence opens.
pub const MAX_APPS: usize = 5;

/// What is said for an app that has a longer name.
const SHORT: &[(&str, &[&str])] =
    &[("code", &["visual studio code", "code oss", "vscodium"]), ("vs code", &["visual studio code", "code oss", "vscodium"])];

const TERMINAL: &str = "TerminalEmulator";

/// A kind of app: what it is called, the file type whose default app is meant, its desktop category.
const KINDS: &[(&[&str], &str, &str)] = &[
    (&["browser", "web browser", "internet browser"], "x-scheme-handler/https", "WebBrowser"),
    (&["file manager", "file browser", "file explorer", "files"], "inode/directory", "FileManager"),
    (&["mail", "email", "mail client", "email client"], "x-scheme-handler/mailto", "Email"),
    (&["text editor", "editor", "notepad"], "text/plain", "TextEditor"),
    (&["terminal", "console", "command line"], "", TERMINAL),
    (&["calculator"], "", "Calculator"),
];

/// Where a part of the sentence ends.
#[derive(Clone, Copy, PartialEq)]
enum End {
    /// punctuation
    Hard,
    /// "and", which a name may hold too
    And,
}

struct Word {
    /// the word as [`normal`] makes it (one written word can be several: "VS-Code")
    text: String,
    /// written with a capital letter or a digit first
    capital: bool,
    /// this is an end, not a word of a name (an "and" is both)
    end: Option<End>,
}

fn words(said: &str) -> Vec<Word> {
    let mut out = Vec::new();
    for w in said.split_whitespace() {
        let capital = w.chars().find(|c| c.is_alphanumeric()).is_some_and(|c| c.is_uppercase() || c.is_numeric());
        for t in normal(w).split(' ').filter(|t| !t.is_empty()) {
            out.push(Word { text: t.to_owned(), capital, end: (t == "and").then_some(End::And) });
        }
        if w.ends_with(['.', ',', '!', '?', ';', ':', '\u{2026}']) {
            out.push(Word { text: String::new(), capital: false, end: Some(End::Hard) });
        }
    }
    out
}

/// One app a sentence asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// its name as it was said
    pub said: String,
    /// the apps it fits, all equally well, as places in the list; none: it is written as an app's name, and there is none
    pub fits: Vec<usize>,
}

/// What a sentence asks for.
#[derive(Debug, Default, PartialEq)]
pub struct Reading {
    pub asks: Vec<Ask>,
    /// the sentence is nothing but these requests, so no model is needed to understand it
    pub plain: bool,
}

/// How many words of `w` at `i` one of `phrases` takes, the longest first; 0: none.
fn phrase(w: &[Word], i: usize, phrases: &[&str]) -> usize {
    let fits = |p: &&&str| {
        let mut n = 0;
        p.split(' ').all(|t| {
            n += 1;
            w.get(i + n - 1).is_some_and(|w| w.text == t)
        })
    };
    phrases.iter().filter(fits).map(|p| p.split(' ').count()).max().unwrap_or(0)
}

/// The phrases of `of` at `i`, one after the other: where they end.
fn skip(w: &[Word], mut i: usize, of: &[&str]) -> usize {
    loop {
        match phrase(w, i, of) {
            0 => return i,
            n => i += n,
        }
    }
}

/// Whether any part of `said` begins with a request to open something: cheap, before the apps are read.
pub fn asks_to_open(said: &str) -> bool {
    let w = words(said);
    (0..w.len()).any(|i| {
        let begins = i == 0 || w[i - 1].end.is_some();
        begins && phrase(&w, skip(&w, i, LEAD_INS), VERBS) > 0
    })
}

/// What `said` asks to open among `apps`.
pub fn read(said: &str, apps: &[App], getenv: Getenv) -> Reading {
    let w = words(said);
    let is_end = |i: usize| w.get(i).is_none_or(|w| w.end.is_some());
    let mut r = Reading { asks: Vec::new(), plain: true };
    // right after a request: "and Discord" goes on with it, without another verb
    let mut goes_on = false;
    let mut i = 0;
    while i < w.len() && r.asks.len() < MAX_APPS {
        if w[i].end.is_some() {
            i += 1;
            continue;
        }
        i = skip(&w, i, LEAD_INS);
        if i >= w.len() {
            break;
        }
        if w[i].end.is_some() {
            continue;
        }
        if goes_on && is_end(skip(&w, i, FILLERS)) {
            // "Open Steam, thank you."
            i = skip(&w, i, FILLERS);
            continue;
        }
        let verb = phrase(&w, i, VERBS);
        let app_verb = phrase(&w, i, APP_VERBS) > 0;
        if verb > 0 || goes_on {
            i += verb;
            let article = phrase(&w, i, ARTICLES);
            i += article;
            let hard = (i..w.len()).find(|&k| w[k].end == Some(End::Hard)).unwrap_or(w.len());
            let text = |to: usize| w[i..to].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            // written as a name is ("Photoshop", not "the door")
            let named = |from: usize, to: usize| to > from && w[from..to].iter().all(|w| w.capital);
            let found = (i + 1..=hard.min(i + MAX_WORDS)).rev().find_map(|to| {
                let whole = article > 0 || (verb > 0 && !app_verb);
                let fits = find(&text(to), whole && !named(i, to), apps, getenv);
                // without a verb of its own only a whole part is a name ("and discord", not "and code me a game")
                (!fits.is_empty() && (verb > 0 || is_end(skip(&w, to, FILLERS)))).then_some((to, fits))
            });
            if let Some((to, fits)) = found {
                // (said twice, or written twice by the speech program: opened once)
                if !r.asks.iter().any(|a| a.fits == fits) {
                    r.asks.push(Ask { said: text(to), fits });
                }
                i = skip(&w, to, FILLERS);
                r.plain &= is_end(i);
                goes_on = true;
            } else if verb > 0 {
                let end = (i..hard).find(|&k| w[k].end.is_some()).unwrap_or(hard);
                let mut to = end;
                while let Some(k) = (i + 1..to).find(|&k| skip(&w, k, FILLERS) == to) {
                    to = k;
                }
                let an_app = app_verb && named(i, to);
                if an_app {
                    r.asks.push(Ask { said: written(said, &text(to)), fits: Vec::new() });
                }
                r.plain &= an_app && article == 0;
                i = end;
                goes_on = false;
            } else {
                r.plain = false;
                goes_on = false;
            }
        } else {
            r.plain = false;
        }
        while !is_end(i) {
            i += 1;
        }
    }
    r.plain &= !r.asks.is_empty() && i >= w.len();
    r
}

/// The words of `said` that read as `name`, as they are written there.
fn written(said: &str, name: &str) -> String {
    let all: Vec<&str> = said.split_whitespace().collect();
    for from in 0..all.len() {
        for to in from + 1..=all.len() {
            let t = all[from..to].join(" ");
            if normal(&t) == name {
                return t.trim_matches(|c: char| !c.is_alphanumeric() && c != '+' && c != '#').to_owned();
            }
        }
    }
    name.to_owned()
}

/// The apps that `name` ([`normal`]'s form) fits best, as places in `apps`: by name, by id, by a short name, by kind (the
/// default app of it), by generic name, then, unless `whole`, by a part of a name ("chrome" for Google Chrome).
pub fn find(name: &str, whole: bool, apps: &[App], getenv: Getenv) -> Vec<usize> {
    let close = |s: &str| s.replace(' ', "");
    let n = close(name);
    if n.is_empty() {
        return Vec::new();
    }
    let all = |fits: &dyn Fn(&App) -> bool| -> Vec<usize> { (0..apps.len()).filter(|&i| fits(&apps[i])).collect() };
    // ("vscode" is "vs code": the speech program splits names as it likes)
    let same = |s: &String| close(s) == n;
    let mut hits = all(&|a| a.names.iter().any(same) || close(&normal(&a.label)) == n);
    if hits.is_empty() {
        hits = all(&|a| close(&normal(&a.id)) == n);
    }
    if hits.is_empty() {
        let long = SHORT.iter().filter(|(s, _)| close(s) == n).flat_map(|(_, l)| l.iter());
        hits = long.map(|l| all(&|a| a.names.iter().any(|x| x == l))).find(|h| !h.is_empty()).unwrap_or_default();
    }
    if hits.is_empty() {
        if let Some((_, mime, category)) = KINDS.iter().find(|(k, _, _)| k.iter().any(|k| close(k) == n)) {
            hits = all(&|a| a.categories.iter().any(|c| c == category));
            if *category == TERMINAL {
                // no file type has a terminal as its default: the one a command-line app would be started in
                let runs = |i: usize, t: &str| apps[i].command.first().is_some_and(|p| p.rsplit('/').next() == Some(t));
                let first = start::terminals(getenv).into_iter().find_map(|(t, _)| hits.iter().copied().find(|&i| runs(i, t)));
                hits = first.map_or(hits, |i| vec![i]);
            } else if let Some(id) = entries::default_for(getenv, mime, apps) {
                hits = all(&|a| a.id == id);
            }
        }
    }
    if hits.is_empty() {
        hits = all(&|a| a.generic.iter().any(same));
    }
    let says = |w: &str| !EMPTY.contains(&w) && !FILLERS.contains(&w);
    if hits.is_empty() && !whole && name.split(' ').any(says) {
        let part = |s: &str| format!(" {s} ").contains(&format!(" {name} "));
        hits = all(&|a| a.names.iter().any(|x| part(x)) || a.id.rsplit_once('.').is_some_and(|(_, last)| close(&normal(last)) == n));
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, generic: &str, category: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            label: name.into(),
            names: vec![normal(name)],
            generic: vec![normal(generic)],
            categories: vec![category.into()],
            ..App::default()
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("steam", "Steam", "", "Game"),
            app("discord", "Discord", "", "Network"),
            app("code", "Visual Studio Code", "Text Editor", "TextEditor"),
            app("org.example.Files", "Files", "File Manager", "FileManager"),
            app("google-chrome", "Google Chrome", "Web Browser", "WebBrowser"),
            app("org.gimp.GIMP", "GNU Image Manipulation Program", "Image Editor", "Graphics"),
            app("kits", "Arts and Crafts", "", "Graphics"),
            app("supertuxkart", "SuperTuxKart", "", "Game"),
            app("solver", "Super Solver", "", "Game"),
            app("notes", "Notes", "Text Editor", "TextEditor"),
            app("keep", "Keep It", "", "Office"),
        ]
    }

    /// The ids asked for (an app that isn't there: its name with a "?"), and whether the sentence is plain.
    fn read_ids(said: &str) -> (Vec<String>, bool) {
        let apps = apps();
        let r = read(said, &apps, &|_| String::new());
        let id = |a: &Ask| match a.fits.as_slice() {
            [] => format!("{}?", a.said),
            f => f.iter().map(|&i| apps[i].id.as_str()).collect::<Vec<_>>().join("|"),
        };
        (r.asks.iter().map(id).collect(), r.plain)
    }

    #[test]
    fn plain_requests() {
        for (said, want) in [
            ("open Steam", "steam"),
            ("Open Steam.", "steam"),
            ("Hey Sarina, open Steam please!", "steam"),
            ("Sarina, open the file manager please", "org.example.Files"),
            ("Could you launch Discord for me?", "discord"),
            ("I'd like you to start up Google Chrome now.", "google-chrome"),
            ("go ahead and run steam", "steam"),
            ("open VS Code", "code"),
            ("open vscode", "code"),
            ("open Code", "code"),
            ("open Chrome", "google-chrome"),
            ("start Chrome", "google-chrome"),
            ("open steam and chrome", "steam google-chrome"),
            ("open the web browser", "google-chrome"),
            ("open my Chrome", "google-chrome"),
            ("open GIMP", "org.gimp.GIMP"),
            ("open arts and crafts", "kits"),
            ("open Super Tux Kart", "supertuxkart"),
            ("start the Steam app", "steam"),
            ("open steam and discord", "steam discord"),
            ("Open Steam, then open Discord.", "steam discord"),
            ("open the text editor", "code|notes"),
            ("Open Photoshop.", "Photoshop?"),
            ("Open Steam, thank you.", "steam"),
            ("Open Steam. Open Steam. Open Steam.", "steam"),
        ] {
            let (ids, plain) = read_ids(said);
            assert_eq!((ids.join(" ").as_str(), plain), (want, true), "{said}");
            assert!(asks_to_open(said), "{said}");
        }
    }

    #[test]
    fn more_than_a_request_goes_to_the_model() {
        for (said, want) in [
            ("open Steam and tell me the weather", "steam"),
            ("open Steam settings", "steam"),
            ("What's the time? And open Discord.", "discord"),
            ("open Steam, no wait, don't", "steam"),
            ("start a timer", ""),
            ("run a scan", ""),
            ("open the door", ""),
            ("open my chrome", ""),
            ("open the Photoshop app", "Photoshop?"),
            ("open source is great", ""),
            // a word that names nothing is no part of a name ("Arts and Crafts", "GNU Image Manipulation Program", "Keep It")
            ("open and close the door", ""),
            ("open it", ""),
            ("open it again please", ""),
            ("launch program", ""),
            // "start" and "run" are said of other things too: a part of a name only when it is written as one
            ("start super", ""),
            ("run image", ""),
        ] {
            let (ids, plain) = read_ids(said);
            assert_eq!((ids.join(" ").as_str(), plain), (want, false), "{said}");
        }
    }

    #[test]
    fn what_asks_for_nothing() {
        for said in [
            "",
            "Steam",
            "don't open Steam",
            "how do I open Steam",
            "when I open Steam it crashes",
            "why does Steam start so slowly",
            "close Steam",
            "install Steam",
            "is Steam open",
            "I said open Steam",
            "the page says open Steam",
            "uninstall Steam and Discord",
        ] {
            assert_eq!(read_ids(said), (vec![], false), "{said}");
            assert!(!asks_to_open(said), "{said}");
        }
    }

    #[test]
    fn the_terminal_is_the_one_that_command_line_apps_start_in() {
        let terminal = |id: &str, run: &str| App { command: vec![run.into()], ..app(id, id, "", TERMINAL) };
        let apps = [terminal("uxterm", "uxterm"), terminal("xterm", "xterm"), terminal("kitty", "/usr/bin/kitty")];
        let id = |wanted: &str| {
            let getenv = |k: &str| if k == "TERMINAL" { wanted.to_owned() } else { String::new() };
            find("terminal", true, &apps, &getenv).iter().map(|&i| apps[i].id.as_str()).collect::<Vec<_>>().join("|")
        };
        assert_eq!((id(""), id("xterm"), id("other")), ("kitty".into(), "xterm".into(), "kitty".into()));
        assert_eq!(find("terminal", true, &apps[..1], &|_| String::new()), [0]);
    }

    #[test]
    fn a_sentence_opens_a_few_apps_at_most() {
        let said = ["steam", "discord", "code", "files", "chrome", "gimp", "supertuxkart"].join(" and open ");
        let (ids, plain) = read_ids(&format!("open {said}"));
        assert_eq!((ids.len(), plain), (MAX_APPS, false));
    }
}
