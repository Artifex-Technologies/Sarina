//! Not in Go: what a command line's own text shows of its run-time parts, for all three guards: what it gives its variables,
//! what its functions and the texts it gives a shell are called with (`$1`, `$@`), what the commands of a `$(...)` print where
//! that is known, and what a group or a function reads on standard input. [`Checker::forms`] puts that into an entry of the
//! parser's list, which is then judged in each form it can have.
//!
//! When a command runs is not worked out. Where a loop, a function or a trap can bring the two together, what a variable is given
//! anywhere may be its value everywhere, and the text is read once more when a value came too late for a command that had asked
//! for it ([`Values::again`]). What the text does not show stays a [`DYN`].

use std::collections::hash_map::Entry;
use std::collections::BTreeSet;

use super::arguments::{any, is_argument, is_key, is_list, of_function, Arguments, NEXT};
use super::pattern::{braces, MAX_FORMS};
use super::*;
use crate::shellparse::{Part, Source};

/// The values each variable may have.
pub(super) type Vars = HashMap<Vec<u8>, Vec<Vec<u8>>>;

/// No variables, by names none can have: what a group or a function reads on standard input. Under the first is what any of them does,
/// under the second what the shell itself is given ([`Checker::reads_of`] has the others).
pub(super) const READ: &[u8] = b"<";
pub(super) const READ_BY_SHELL: &[u8] = b"<0";

fn is_read(name: &[u8]) -> bool {
    starts(name, "<")
}

/// The name of what the entry at a place of a text gives the group before it.
fn read_by_group(text: [u8; 8], at: usize) -> Vec<u8> {
    cat(&[READ, &text, at.to_string().as_bytes()])
}

/// How many forms a command may have by the lists of arguments and the values of its variables together. With more, the lists are
/// taken with the variables not known, and those with the arguments not known.
const MAX_TOGETHER: usize = 4 * MAX_FORMS;
/// What a word of a form costs of what a check may read, beside its text.
const WORD_COST: usize = 32;

/// The most values a variable has. What else it is given counts as made at run time.
const MAX_VALUES: usize = 256;
/// The most it has before one that goes on with another of them (`opts="$opts -v"`, once for each option) counts as that only in what it
/// adds: the part before it as made at run time.
const MAX_GROWN: usize = 32;
/// In a longer value no other one is looked for but at its two ends.
const MAX_WRAPPED: usize = 4 << 10;
/// From this reading on a variable takes new values in one reading only: `s="$s x"` in a loop never ends.
const LAST_GROWTH: usize = 4;
/// How often a text is read at most. A value goes from one variable to the next against the order of the text once in each.
pub(super) const MAX_READINGS: usize = 10;
/// What a variable that is copied costs of what a check may read ([`MAX_CHECKED`]).
const VAR_COST: usize = 64;

/// What is known of the variables. The nested checks of a reading share it, and a reading takes it over from the one before.
#[derive(Default)]
pub(super) struct Values {
    vars: RefCell<Vars>,
    reading: Rc<Reading>,
}

/// What is noted while a text is read, in the texts it gives to others too.
#[derive(Default)]
struct Reading {
    number: usize,
    /// the functions the text defines
    functions: RefCell<HashSet<Vec<u8>>>,
    /// the names asked for so far: true where the command that asked may run again, or at another time than its place says
    asked: RefCell<HashMap<Vec<u8>, bool>>,
    /// one of them was given another value since
    again: Cell<bool>,
    /// in which reading a variable took its last new values ([`LAST_GROWTH`])
    grown: RefCell<HashMap<Vec<u8>, usize>>,
    /// The variables that may stand for another one (`declare -n`), whose name is their value then.
    references: RefCell<HashSet<Vec<u8>>>,
    /// something in the text may be given what any of its commands prints: a `>(...)`, a `coproc`
    sent: Cell<bool>,
    /// its arguments may be changed at any time ([`Values::change_anytime`])
    anytime: Cell<bool>,
    /// A value that the text shows was left out, since a variable had too many. What is made at run time may be that one then.
    left_out: Cell<bool>,
}

/// What parts of words can come to.
type Known<'a> = HashMap<&'a Source, Vec<Vec<u8>>>;

/// A list of commands, in which the parts of their words are counted, and what the first of them print.
#[derive(Clone, Copy)]
pub(super) struct List<'a> {
    pub(super) cmds: &'a [Command],
    pub(super) printed: &'a [Texts],
}

impl Values {
    pub(super) fn new(mut vars: Vars) -> Values {
        // the command line is a text without arguments
        vars.insert(Whose::line().given(), vec![vec![DYN]]);
        Values { vars: RefCell::new(vars), reading: Rc::default() }
    }

    /// For a shell of its own, which gives no variable back.
    pub(super) fn copy(&self) -> Values {
        Values { vars: self.vars.clone(), reading: Rc::clone(&self.reading) }
    }

    /// What a copy costs of what a check may read.
    pub(super) fn size(&self) -> usize {
        self.vars.borrow().len() * VAR_COST
    }

    /// What another reading of the whole text begins with, beside what the variables have `at_first`: `None` when no value came
    /// too late in this one.
    pub(super) fn again(&self, at_first: &Values) -> Option<Values> {
        let now = &self.reading;
        if !now.again.get() {
            return None;
        }
        let mut vars = self.vars.take();
        for (name, values) in at_first.vars.borrow().iter() {
            let have = vars.entry(name.clone()).or_default();
            for v in values {
                if !have.contains(v) {
                    have.push(v.clone());
                }
            }
        }
        let (functions, grown, references) = (now.functions.take().into(), now.grown.take().into(), now.references.take().into());
        let (sent, anytime, left_out) = (now.sent.clone(), now.anytime.clone(), now.left_out.clone());
        let reading = Reading { number: now.number + 1, functions, grown, references, sent, anytime, left_out, ..Reading::default() };
        Some(Values { vars: RefCell::new(vars), reading: Rc::new(reading) })
    }

    pub(super) fn define(&self, function: &[u8]) {
        self.reading.functions.borrow_mut().insert(function.to_vec());
        // bash calls it itself
        if function == b"command_not_found_handle" {
            self.called_from_elsewhere(function);
        }
    }

    /// A function is called by something that the text does not show.
    pub(super) fn called_from_elsewhere(&self, function: &[u8]) {
        self.give(&of_function(function), vec![any()], true, true);
    }

    /// From here on what a command prints may be what another one reads, wherever in the text the two stand.
    pub(super) fn sent(&self) {
        self.reading.sent.set(true);
    }

    /// A `shift` or a `set` runs when something happens (`trap 'shift' DEBUG`).
    pub(super) fn change_anytime(&self) {
        let now = &self.reading;
        now.again.set(!now.anytime.replace(true) || now.again.get());
    }

    pub(super) fn left_out(&self) -> bool {
        self.reading.left_out.get()
    }

    pub(super) fn changed_anytime(&self) -> bool {
        self.reading.anytime.get()
    }

    /// Whether the text defines a function of this name.
    pub(super) fn defines(&self, name: &[u8]) -> bool {
        self.reading.functions.borrow().contains(name)
    }

    /// A variable has these values from here on, or (`keep`: whether the command runs is not certain) these too. `later`: the
    /// command that gives them may run again, or at another time than its place says.
    pub(super) fn give(&self, name: &[u8], values: Vec<Vec<u8>>, keep: bool, later: bool) {
        let also = |v: Vec<u8>| if starts(&v, "~") { [vec![v.clone()], self.at_home(&v)].concat() } else { vec![v] };
        let values: Vec<Vec<u8>> = values.into_iter().flat_map(also).map(one_unknown).collect();
        let now = &self.reading;
        let asked = now.asked.borrow().get(name).copied();
        let mut vars = self.vars.borrow_mut();
        let have = vars.entry(name.to_vec()).or_default();
        if !keep && !is_key(name) && !is_read(name) && !now.references.borrow().contains(name) {
            have.clear();
        }
        let unknown = if is_key(name) { any() } else { vec![DYN] };
        for v in values {
            if have.contains(&v) {
                continue;
            }
            let mut v = match have.len() {
                MAX_VALUES.. => {
                    now.left_out.set(now.left_out.get() || v != unknown);
                    unknown.clone()
                }
                MAX_GROWN.. if !is_key(name) => only_added(have, v),
                _ => v,
            };
            if asked.is_some() && now.number >= LAST_GROWTH {
                match now.grown.borrow_mut().entry(name.to_vec()) {
                    Entry::Vacant(e) => _ = e.insert(now.number),
                    Entry::Occupied(e) if *e.get() < now.number => v.clone_from(&unknown),
                    Entry::Occupied(_) => {}
                }
            }
            if !have.contains(&v) {
                have.push(v);
                if asked.is_some_and(|by| by || later) {
                    now.again.set(true);
                }
            }
        }
    }

    /// The values of a variable, noted as asked for; with those of what it may stand for, and of what may stand for it.
    pub(super) fn of(&self, name: &[u8], later: bool) -> Vec<Vec<u8>> {
        let one = |name: &[u8]| {
            *self.reading.asked.borrow_mut().entry(name.to_vec()).or_default() |= later;
            self.vars.borrow().get(name).cloned().unwrap_or_default()
        };
        let mut out = one(name);
        for reference in self.reading.references.borrow().iter() {
            let own = one(reference);
            if reference == name {
                out.extend(own.iter().filter(|to| to[..] != *name).flat_map(|to| one(to)));
            } else if own.iter().any(|to| to[..] == *name) {
                out.extend(own);
            }
        }
        out
    }

    /// Gives some variables back what they had.
    fn put_back(&self, had: Before) {
        let mut vars = self.vars.borrow_mut();
        for (name, values) in had {
            match values {
                Some(values) => _ = vars.insert(name, values),
                None => _ = vars.remove(&name),
            }
        }
    }

    /// The homes that `~` may stand for.
    pub(super) fn homes(&self) -> Vec<Vec<u8>> {
        self.vars.borrow().get(&b"HOME"[..]).cloned().unwrap_or_default()
    }

    pub(super) fn at_home(&self, text: &[u8]) -> Vec<Vec<u8>> {
        in_homes(&self.homes(), text)
    }
}

/// `~`, `~/x` and the owner's `~name/x`, from each home; another account's home is not known.
pub(super) fn in_homes(homes: &[Vec<u8>], text: &[u8]) -> Vec<Vec<u8>> {
    let (user, rest) = text[1..].split_at(text[1..].iter().position(|&c| c == b'/').unwrap_or(text.len() - 1));
    let homes = homes.iter().filter(|h| user.is_empty() || gopath::base(h) == user);
    let ways: Vec<Vec<u8>> = homes.map(|h| cat(&[h, rest])).collect();
    if ways.is_empty() {
        vec![cat(&[&[DYN], rest])]
    } else {
        ways
    }
}

/// A value with a [`DYN`] for the longest of the variable's values that it goes on with or ends in, or that makes up most of it
/// (`x="($x)"`). The last command begun in the one it goes on with stays, since what is added may go on with it (`;` and `; sudo id`),
/// but of a text that grows by lines only the end of the last.
fn only_added(have: &[Vec<u8>], v: Vec<u8>) -> Vec<u8> {
    let longest = |fits: &dyn Fn(&[u8]) -> bool| have.iter().filter(|old| fits(old)).map(Vec::len).max().unwrap_or(0);
    match (longest(&|old| v.starts_with(old)), longest(&|old| v.ends_with(old))) {
        (0, 0) => {
            let within = |old: &Vec<u8>| Some((v.windows(old.len().max(1)).position(|part| part == &old[..])?, old.len()));
            let most = have.iter().filter(|old| old.len() < v.len() && old.len() * 2 > v.len() && v.len() < MAX_WRAPPED).filter_map(within);
            match most.max_by_key(|(_, len)| *len) {
                Some((at, len)) => one_unknown(cat(&[&v[..at], &[DYN], &v[at + len..]])),
                None => v,
            }
        }
        (first, last) if first >= last => {
            let begun = v[..first].iter().rposition(|c| b";&|(`\n".contains(c));
            let begun = begun.filter(|&i| v[i] != b'\n' || v[i..first].iter().all(u8::is_ascii_whitespace));
            one_unknown(cat(&[&[DYN], &v[begun.unwrap_or(first)..]]))
        }
        (_, last) => one_unknown(cat(&[&v[..v.len() - last], &[DYN]])),
    }
}

/// A text with one [`DYN`] for several in a row: a value that grows by unknown parts is the same one.
fn one_unknown(mut text: Vec<u8>) -> Vec<u8> {
    text.dedup_by(|a, b| *a == DYN && *b == DYN);
    text
}

/// A list as the values of its variable: all of its words, and each alone.
fn as_list(words: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    match words.len() {
        0 | 1 => words,
        _ => [vec![words.join(&NEXT)], words].concat(),
    }
}

/// The value in `[1]=x` and `[1]+=x`.
fn element(text: &[u8]) -> Option<&[u8]> {
    let end = text.windows(2).position(|w| w[0] == b']' && b"=+".contains(&w[1]))? + 1;
    text[end..].strip_prefix(b"+").unwrap_or(&text[end..]).strip_prefix(b"=")
}

/// Where the name ends that an expansion begins with: `x:-y`, `x[1]`, `@`.
fn name_end(text: &[u8]) -> usize {
    let end = text.iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'_').unwrap_or(text.len());
    end.max(usize::from(matches!(text.first(), Some(b'@' | b'*'))))
}

/// A word that bash does not cut where its parts have blanks.
fn uncut(w: &Word) -> Word {
    Word { parts: w.parts.iter().map(|p| Part { splits: false, ..p.clone() }).collect(), ..w.clone() }
}

/// A word with what its parts come to put in, as the words it becomes: bash cuts an unquoted part at the characters of `cut`.
fn fill<'a>(w: &Word, value: &impl Fn(&Source) -> &'a [u8], cut: &[u8]) -> Vec<Word> {
    let (mut out, mut open, mut from) = (Vec::new(), None::<Vec<u8>>, 0);
    let (mut loose, mut lists) = (false, false);
    for part in &w.parts {
        if from < part.at {
            open.get_or_insert_default().extend_from_slice(&w.text[from..part.at]);
        }
        let (value, list) = (value(&part.from), is_list(&part.from));
        loose |= value.contains(&DYN) && (part.splits || list);
        lists |= list;
        for (i, piece) in value.split(|c| *c == NEXT && (part.splits || list) || part.splits && cut.contains(c)).enumerate() {
            if i > 0 {
                out.extend(open.take());
            }
            // `"$@"` without any is no word
            if !piece.is_empty() || !part.splits && !(list && value.is_empty()) {
                // `"${x[*]}"` is one word
                open.get_or_insert_default().extend(piece.iter().map(|c| if *c == NEXT { b' ' } else { *c }));
            }
        }
        from = part.at + 1;
    }
    if from < w.text.len() || open.is_none() && out.is_empty() && (w.quoted && !lists || w.parts.is_empty()) {
        open.get_or_insert_default().extend_from_slice(&w.text[from..]);
    }
    out.extend(open);
    out.into_iter().map(|text| Word { text, quoted: w.quoted, proc_sub: w.proc_sub, loose, brace: w.brace, ..Word::default() }).collect()
}

/// A command with its brace expansions (`{a,b}`) made, where its words have any.
pub(super) fn unbraced(cmd: &Command) -> Option<Command> {
    let made = |w: &Word| match w.brace.then(|| braces(&w.text)) {
        Some(mut forms) if forms.len() > 1 => {
            forms.reverse();
            forms.into_iter().map(|text| Word { text, quoted: w.quoted, proc_sub: w.proc_sub, ..Word::default() }).collect()
        }
        _ => vec![w.clone()],
    };
    let words: Vec<Word> = cmd.words.iter().flat_map(made).collect();
    (words.len() > cmd.words.len()).then(|| Command { words, ..cmd.clone() })
}

impl Checker {
    /// Whether what a command gives under this name may come to one before it, and what it asks for from one behind it. What a group
    /// reads stands behind the group, and arguments stand where a function is called.
    pub(super) fn later_for(&self, name: &[u8]) -> bool {
        if is_key(name) || is_read(name) {
            self.later.get()
        } else {
            self.turns.get()
        }
    }

    /// The values of the variable of this name; none when the text does not show any. `op`: what stands behind the name.
    fn known(&self, name: &[u8], op: &[u8]) -> Vec<Vec<u8>> {
        if name == b"PWD" {
            return self.folders();
        }
        if !is_argument(name) {
            let mut all = self.values.of(name, self.later_for(name));
            // `${x[@]:1}`, as `${@:1}`
            if let [b'[', of @ (b'@' | b'*'), b']', slice @ ..] = op {
                let lists: Vec<Vec<u8>> = all.iter().filter(|list| slice.starts_with(b":") && list.contains(&NEXT)).cloned().collect();
                all.extend(lists.iter().flat_map(|list| Arguments::of(list).values(&[*of], slice, &[s(" ")], |n| self.spend(n))));
            }
            return all;
        }
        // `$*` has the first character of IFS between its words
        let ifs = if name == b"*" { self.values.of(b"IFS", self.later_for(b"IFS")) } else { Vec::new() };
        let between = [vec![s(" ")], ifs.iter().map(|ifs| ifs.iter().take(1).copied().collect()).collect()].concat();
        self.arguments().iter().flat_map(|list| Arguments::of(list).values(name, op, &between, |n| self.spend(n))).collect()
    }

    /// What `$NAME` or `${...}` can come to; a [`DYN`] stands for what is not known.
    fn parameter(&self, text: &[u8], depth: usize) -> Vec<Vec<u8>> {
        if text == b"!#" {
            return self.arguments().iter().flat_map(|list| Arguments::of(list).last()).collect();
        }
        // ${!x}: the variable whose name x holds
        let (text, through) = match text {
            [b'!', rest @ ..] if !rest.is_empty() => (rest, true),
            _ => (text, false),
        };
        let (name, op) = text.split_at(name_end(text));
        let mut out = self.known(name, op);
        if through {
            out = out.iter().flat_map(|name| self.known(name, b"")).collect();
        }
        match op.strip_prefix(b":").unwrap_or(op) {
            [] if !out.is_empty() => {}
            // ${x:-word}, ${x:=word}, ${x:+word}: in double quotes a quote in the word is one of its characters
            [b'-' | b'=' | b'+', word @ ..] if depth < 4 => {
                out.push(word.to_vec());
                if let Ok((mut word, cmds)) = shellparse::parse_value(word) {
                    // whether bash cuts it into words depends on what stands around the whole of it: `fill` does that
                    word.parts.iter_mut().for_each(|p| p.splits = false);
                    let ways = self.ways(&word, List { cmds: &cmds, printed: &[] }, depth + 1);
                    out.extend(ways.into_iter().map(|words| words.join(&NEXT)));
                }
            }
            // an element, or cut and rewritten (${x%/}, ${x/a/b}): it may still be as it was
            _ => out.push(vec![DYN]),
        }
        out
    }

    /// What a command is given to read by a `< <(...)`, and `source` by a `<(...)`, where the text shows that.
    pub(super) fn files(&self, cmd: &Command, list: List) -> Vec<Vec<u8>> {
        let mut words = cmd.words.iter().skip_while(|w| matches!(w.text.as_slice(), b"builtin" | b"command"));
        let sources = words.next().is_some_and(|w| matches!(w.text.as_slice(), b"source" | b"."));
        let targets = cmd.redirects.iter().filter(|r| r.op == "<").map(|r| &r.target);
        let parts = targets.chain(words.filter(|_| sources)).flat_map(|w| &w.parts);
        let ranges = parts.filter_map(|p| if let Source::File(first, end) = p.from { Some((first, end)) } else { None });
        ranges
            .flat_map(|(first, end)| self.output(first, end, list))
            .filter(|text| text[..] != [DYN])
            .map(|text| cat(&[&text, b"\n"]))
            .collect()
    }

    /// What a function of the text prints when an entry calls it, where its body shows that.
    pub(super) fn called(&self, cmd: &Command, list: List) -> Vec<Vec<u8>> {
        let Some(name) = cmd.words.first().map(|w| &w.text).filter(|name| self.values.defines(name)) else { return Vec::new() };
        // (each command is only held against the name)
        if !self.spend(list.cmds.len()) {
            return Vec::new();
        }
        let bodies = list.cmds.iter().enumerate().filter(|(_, c)| c.func_name == *name);
        let ranges = bodies.map(|(i, c)| (i + 1, if c.body_end == 0 { list.cmds.len() } else { c.body_end }));
        ranges
            .flat_map(|(first, end)| self.output(first, end, list))
            .filter(|text| text[..] != [DYN])
            .map(|text| cat(&[&text, b"\n"]))
            .collect()
    }

    /// What the commands of a `$(...)` print, without the line breaks at its end.
    fn output(&self, first: usize, end: usize, list: List) -> Vec<Vec<u8>> {
        if !self.spend(16 * (end - first)) {
            return Vec::new();
        }
        let print = |i: usize| match (list.printed.get(i), list.cmds.get(i)) {
            (Some(texts), _) => Rc::clone(texts),
            (None, Some(cmd)) if self.is_command(cmd) => printed_text(cmd, &no_text(), None, 0),
            _ => no_text(),
        };
        let printed: Vec<Texts> = (first..end).map(print).collect();
        let mut out = group_text(&printed);
        for text in &mut out {
            text.truncate(text.iter().rposition(|&c| c != b'\n').map_or(0, |i| i + 1));
        }
        // a function may print what its body does not show
        let calls = |cmd: &Command| cmd.words.first().is_some_and(|w| self.values.defines(&w.text));
        if printed.is_empty()
            || printed.iter().any(|texts| texts.is_empty())
            || list.cmds.get(first..end).is_some_and(|c| c.iter().any(calls))
        {
            out.push(vec![DYN]);
        }
        out
    }

    /// The forms some words have together, for each the words that each of them becomes; `None` when the text shows nothing of
    /// their parts. A part comes to the same everywhere in one form, and the arguments are all from one list.
    fn filled(&self, words: &[&Word], list: List, depth: usize) -> Option<Vec<Vec<Vec<Word>>>> {
        let argument = |p: &&Part| p.parameter().is_some_and(|text| is_argument(&text[..name_end(text)]));
        let (arguments, others): (Vec<&Part>, Vec<&Part>) = words.iter().flat_map(|w| &w.parts).partition(argument);
        let lists = if arguments.is_empty() { Vec::new() } else { self.arguments() };
        let mut known = self.shown(&others, list, depth);
        if lists.len() < 2 {
            known.extend(self.shown(&arguments, list, depth));
            return self.made(words, &known, &Known::new());
        }
        let mut forms = Vec::new();
        let counts = known.values().map(Vec::len).filter(|n| *n > 1);
        let ways = Some(counts.clone().fold(1, usize::saturating_mul)).filter(|n| *n <= MAX_FORMS).unwrap_or_else(|| counts.sum());
        if ways * lists.len() > MAX_TOGETHER {
            forms = self.made(words, &known, &Known::new()).unwrap_or_default();
            known.retain(|_, values| values.len() == 1);
        }
        for one in lists {
            self.bound.replace(Some(one));
            let own = self.shown(&arguments, list, depth);
            self.bound.replace(None);
            forms.extend(self.made(words, &known, &own).unwrap_or_default());
        }
        let mut seen = HashSet::new();
        let first: Vec<bool> = forms.iter().map(|form| seen.insert(form)).collect();
        let mut first = first.into_iter();
        forms.retain(|_| first.next() == Some(true));
        Some(forms).filter(|forms| !forms.is_empty())
    }

    /// What some parts of words can come to, where the text shows any of it.
    fn shown<'a>(&self, parts: &[&'a Part], list: List, depth: usize) -> Known<'a> {
        let (mut seen, mut known) = (HashSet::new(), Known::new());
        for part in parts.iter().filter(|p| seen.insert(&p.from)) {
            let mut values = match &part.from {
                Source::Parameter(text) => self.parameter(text, depth),
                Source::Output(first, end) => self.output(*first, *end, list),
                Source::File(..) => Vec::new(),
            };
            let mut seen = HashSet::new();
            values.retain(|v| seen.insert(v.clone()));
            if values.iter().any(|v| v[..] != [DYN]) {
                known.insert(&part.from, values);
            }
        }
        known
    }

    /// The forms of [`Checker::filled`] with what is known of the parts, `more` beside it. Where that makes too many, one part after
    /// the other has its values, and the others are not known.
    fn made(&self, words: &[&Word], known: &Known, more: &Known) -> Option<Vec<Vec<Vec<Word>>>> {
        let values = |from: &Source| known.get(from).or_else(|| more.get(from));
        let mut seen = HashSet::new();
        let order = words.iter().flat_map(|w| &w.parts).map(|p| &p.from).filter(|from| values(from).is_some() && seen.insert(*from));
        let (one, several): (Vec<&Source>, Vec<&Source>) = order.partition(|from| values(from).is_some_and(|v| v.len() == 1));
        if one.is_empty() && several.is_empty() {
            return None;
        }
        let of = |from: &Source| values(from).map_or(&[][..], |v| &v[..]);
        let fixed: HashMap<&Source, &[u8]> = one.into_iter().map(|from| (from, &of(from)[0][..])).collect();
        let count = several.iter().try_fold(1usize, |n, from| Some(n * of(from).len()).filter(|n| *n <= MAX_FORMS));
        let ways: Vec<HashMap<&Source, &[u8]>> = match count {
            Some(count) => (0..count)
                .map(|mut way| {
                    let pick = |from: &&'_ Source| {
                        let values = of(from);
                        let value = &values[way % values.len()][..];
                        way /= values.len();
                        value
                    };
                    let values: Vec<&[u8]> = several.iter().map(pick).collect();
                    several.iter().copied().zip(values).collect()
                })
                .collect(),
            None => several.iter().flat_map(|from| of(from).iter().map(|v| HashMap::from([(*from, &v[..])]))).collect(),
        };
        // the text may say that bash cuts at other characters, or not at each of these (`IFS=$'\n'`)
        let mut cuts = vec![b" \t\n".to_vec()];
        if words.iter().any(|w| w.parts.iter().any(|p| p.splits)) {
            let others = self.known(b"IFS", b"").into_iter().filter(|ifs| !ifs.contains(&DYN) && *ifs != cuts[0]);
            cuts.extend(others.collect::<Vec<_>>());
        }
        // a short line can come to long texts
        let value = |way: &HashMap<&Source, &[u8]>, from: &Source| way.get(from).or(fixed.get(from)).map_or(1, |v| v.len());
        let one = |way, w: &Word| WORD_COST + w.text.len() + w.parts.iter().map(|p| value(way, &p.from)).sum::<usize>();
        let size = |way| words.iter().map(|w| one(way, w)).sum::<usize>();
        if !self.spend(cuts.len() * ways.iter().map(size).sum::<usize>()) {
            return None;
        }
        let mut out = Vec::with_capacity(cuts.len() * ways.len());
        for cut in &cuts {
            for way in &ways {
                let value = |from: &Source| way.get(from).or(fixed.get(from)).copied().unwrap_or(&[DYN]);
                out.push(words.iter().map(|w| fill(w, &value, cut)).collect());
            }
        }
        Some(out)
    }

    /// The words that a word becomes in each form it can have.
    fn ways(&self, w: &Word, list: List, depth: usize) -> Vec<Vec<Vec<u8>>> {
        match self.filled(&[w], list, depth) {
            Some(forms) => forms.into_iter().map(|form| form.into_iter().flatten().map(|w| w.text).collect()).collect(),
            None => vec![vec![w.text.clone()]],
        }
    }

    /// The texts a word that is one text can have, or all the words it can become.
    fn texts(&self, w: &Word, list: List, depth: usize) -> Vec<Vec<u8>> {
        self.ways(w, list, depth).into_iter().flatten().collect()
    }

    /// The forms an entry can have with what the text shows of its run-time parts; none when it shows nothing.
    pub(super) fn forms(&self, cmd: &Command, list: List) -> Vec<Command> {
        // bash cuts no assignment, no target of a redirection and no here-document
        let whole = |w: &Word| Word { list: Vec::new(), ..uncut(w) };
        let targets = cmd.redirects.iter().map(|r| &r.target);
        let texts: Vec<Word> = cmd.assigns.iter().chain(targets).chain(&cmd.heredocs).map(whole).collect();
        // nor what a declaration gives a variable, where its name stands there as it is (`local x=$1`, not `command export x=$1`)
        let declares = |w: &Word| !w.quoted && matches!(w.text.as_slice(), b"declare" | b"typeset" | b"local" | b"export" | b"readonly");
        let declared = cmd.words.first().is_some_and(declares);
        let gives = |w: &Word| {
            let end = name_end(&w.text);
            declared && end > 0 && [&b"="[..], b"+=", b"["].iter().any(|sign| w.text[end..].starts_with(sign))
        };
        let own: Vec<Word> = cmd.words.iter().map(|w| if gives(w) { whole(w) } else { w.clone() }).collect();
        let words: Vec<&Word> = texts.iter().chain(&own).collect();
        let base = || Command { assigns: Vec::new(), words: Vec::new(), redirects: Vec::new(), heredocs: Vec::new(), ..cmd.clone() };
        let one = |made: Vec<Word>| Word { quoted: made.iter().any(|w| w.quoted), text: joined(&made, b" "), ..Word::default() };
        let mut forms: Vec<Command> = Vec::new();
        for made in self.filled(&words, list, 0).unwrap_or_default() {
            let mut made = made.into_iter();
            let mut form = base();
            form.assigns.extend(cmd.assigns.iter().zip(made.by_ref()).map(|(w, made)| Word { proc_sub: w.proc_sub, ..one(made) }));
            for r in &cmd.redirects {
                let target = Word { proc_sub: r.target.proc_sub, ..made.next().map(one).unwrap_or_default() };
                form.redirects.push(shellparse::Redirect { op: r.op.clone(), target, fd: r.fd.clone() });
            }
            form.heredocs.extend(made.by_ref().take(cmd.heredocs.len()).map(one));
            form.words.extend(cmd.words.iter().zip(made).flat_map(|(w, made)| if gives(w) { vec![one(made)] } else { made }));
            forms.push(form);
        }
        forms
    }

    /// What an entry gives its variables, a function or a group holds for those after it. `forms`: those it can have, `braced`:
    /// with their brace expansions made. Returned is what the variables had that it sets for one program alone
    /// (`HOME=/x program`), and the values with an index in which a command runs once bash takes them for a number or a name
    /// (`x='a[$(b)]'; ((x))`).
    pub(super) fn learn(&self, cmd: &Command, forms: &[Command], braced: &[Command], piped: &Texts, list: List) -> (Had, Vec<Vec<u8>>) {
        let files = self.files(cmd, list);
        let later = self.later.get();
        let keep = self.adds || later || !cmd.certain;
        let mut given: BTreeMap<Vec<u8>, Vec<Vec<u8>>> = BTreeMap::new();
        let mut add = |name: &[u8], values: Vec<Vec<u8>>| given.entry(name.to_vec()).or_default().extend(values);
        for w in cmd.assigns.iter().chain(&cmd.words).filter(|w| !w.list.is_empty()) {
            let name = w.text.split(|&c| c == b'=' || c == b'+').next().unwrap_or_default();
            // `[1]=x` is the element x
            let value = |text: Vec<u8>| match text.first().and_then(|c| (*c == b'[').then(|| element(&text))).flatten() {
                Some(value) => vec![value.to_vec(), text],
                None => vec![text],
            };
            // the words of each element in every form it can have: one list has the first of each, another the second, and so on
            // (`[1]=$x` is one, whatever x holds)
            let one = |e: &Word| if element(&e.text).is_some_and(|_| e.text.starts_with(b"[")) { uncut(e) } else { e.clone() };
            let elements: Vec<Vec<Vec<Vec<u8>>>> = w.list.iter().map(|e| self.ways(&one(e), list, 0)).collect();
            let old = if w.text[name.len()..].starts_with(b"+") { self.known(name, b"") } else { Vec::new() };
            for way in 0..elements.iter().map(Vec::len).max().unwrap_or(0) {
                let words = elements.iter().filter_map(|ways| ways.get(way).or(ways.last())).flatten().cloned();
                let words: Vec<Vec<u8>> = words.flat_map(value).collect();
                if way > 0 && !self.spend(old.iter().chain(&words).map(|v| WORD_COST + v.len()).sum()) {
                    break;
                }
                // what has these at its end already would only grow on in a loop
                let (added, whole) = (words.join(&NEXT), old.iter().any(|v| v.contains(&NEXT)));
                let before = old.iter().filter(|v| (!whole || v.contains(&NEXT)) && !v.ends_with(&added));
                add(name, before.map(|old| cat(&[old, &[NEXT], &added])).chain(as_list(words)).collect());
            }
        }
        // ${x:=word}
        let words = cmd.assigns.iter().chain(&cmd.words).chain(cmd.redirects.iter().map(|r| &r.target));
        for text in words.flat_map(|w| &w.parts).filter_map(Part::parameter) {
            let (name, op) = text.split_at(name_end(text));
            if op.strip_prefix(b":").unwrap_or(op).starts_with(b"=") {
                add(name, self.parameter(text, 0));
            }
        }
        for form in if forms.is_empty() { std::slice::from_ref(cmd) } else { forms }.iter().chain(braced) {
            self.given_by(form, piped, &files, list, &mut add);
        }
        let program = self.is_program(cmd);
        let names: Vec<Vec<u8>> = match cmd.words.is_empty() || self.adds && !program || !self.is_command(cmd) {
            true => Vec::new(),
            false => Command { assigns: cmd.assigns.clone(), ..Command::default() }.sets().into_iter().map(|(name, _)| name).collect(),
        };
        let had: Before = names.into_iter().map(|name| (name.clone(), self.values.vars.borrow().get(&name).cloned())).collect();
        let variables = given.iter().filter(|(name, _)| !is_key(name) && !is_read(name));
        let values = variables.flat_map(|(_, values)| values).flat_map(|v| v.split(|c| *c == NEXT));
        let indexed: BTreeSet<Vec<u8>> = values.filter(|text| shellparse::runs_in_index(text)).map(<[u8]>::to_vec).collect();
        for (name, values) in given {
            if program && had.iter().any(|(lent, _)| *lent == name) {
                self.values.vars.borrow_mut().insert(name, values.into_iter().map(one_unknown).collect());
                continue;
            }
            // whether it runs is not certain: the variable may be as it was before the text
            if (later || !cmd.certain) && !is_key(&name) && !is_read(&name) && !self.values.vars.borrow().contains_key(&name) {
                self.values.vars.borrow_mut().insert(name.clone(), vec![vec![DYN]]);
            }
            self.values.give(&name, values, keep, self.later_for(&name));
        }
        (Had(had), indexed.into_iter().collect())
    }

    /// Whether a command is a program for certain, none of the shell's own and no function: what stands before it (`HOME=/x program`)
    /// is for that alone.
    fn is_program(&self, cmd: &Command) -> bool {
        let Some(name) = cmd.words.first().map(|w| &w.text[..]) else { return false };
        !any_file(name) && !self.values.defines(name) && !BUILTINS.contains(&name)
    }

    pub(super) fn forget(&self, had: Had) {
        self.values.put_back(had.0);
    }

    /// `files`: what its `< <(...)` give it to read.
    fn given_by(&self, form: &Command, piped: &Texts, files: &[Vec<u8>], list: List, add: &mut impl FnMut(&[u8], Vec<Vec<u8>>)) {
        // what it is given to read by its own redirections, whatever descriptor they are for
        let own = || -> Vec<Vec<u8>> {
            let made = form.redirects.iter().any(|r| r.op == "<" && r.target.proc_sub);
            let here = form.redirects.iter().filter(|r| r.op == "<<<").map(|r| cat(&[&r.target.text, b"\n"]));
            here.chain(form.heredocs.iter().map(|w| w.text.clone())).chain(files.iter().cloned()).chain(made.then(|| vec![DYN])).collect()
        };
        // `x[1]=y`: the elements before it are still there
        for w in form.assigns.iter().chain(&form.words).filter(|w| w.list.is_empty()) {
            let name = &w.text[..name_end(&w.text)];
            if let Some(value) = Some(&w.text[name.len()..]).filter(|t| t.starts_with(b"[") && !name.is_empty()).and_then(element) {
                add(name, [self.known(name, b""), vec![value.to_vec()]].concat());
            }
        }
        let skipped = form.words.iter().take_while(|w| matches!(w.text.as_slice(), b"builtin" | b"command")).count();
        let (program, args) = form.words[skipped..].split_first().map_or((&[][..], &[][..]), |(first, args)| (&first.text[..], args));
        for (name, value) in form.sets() {
            match value {
                // `x+=y` has the old value in it
                Some(w) => add(&name, self.texts(&w, list, 0)),
                None if matches!(program, b"read" | b"mapfile" | b"readarray") => {
                    let around = if reads_around(form) { self.read_around() } else { Vec::new() };
                    let ifs = form.assigns.iter().filter_map(|w| w.text.strip_prefix(b"IFS=").map(<[u8]>::to_vec));
                    let ifs = ifs.chain(self.known(b"IFS", b"")).filter(|ifs| !ifs.contains(&DYN));
                    let cuts: BTreeSet<Vec<u8>> = ifs.chain([b" \t\n".to_vec()]).collect();
                    // these keep the line breaks without a -t
                    let end: &[u8] = if has_flag(args, b't', &[]) { b"" } else { b"\n" };
                    let lines = |t: &Vec<u8>| -> Vec<Vec<u8>> {
                        let lines = t.split(|&c| c == b'\n').filter(|t| !t.is_empty());
                        // `read -a` makes a list of the words of a line, cut where bash cuts, and `mapfile` one of the lines
                        let words = |line: &[u8], cut: &[u8]| {
                            line.split(|c| cut.contains(c)).filter(|w| !w.is_empty()).map(<[u8]>::to_vec).collect()
                        };
                        match program {
                            b"read" if has_flag(args, b'a', &[]) => {
                                let lists =
                                    |l: &[u8]| cuts.iter().flat_map(|cut| as_list(words(l, cut))).chain([l.to_vec()]).collect::<Vec<_>>();
                                lines.flat_map(lists).collect()
                            }
                            b"read" => lines.map(<[u8]>::to_vec).collect(),
                            _ => as_list(lines.map(|line| cat(&[line, end])).collect()),
                        }
                    };
                    add(&name, own().iter().chain(piped.iter()).chain(&around).flat_map(lines).chain([vec![DYN]]).collect());
                }
                // `for x; do`
                None if name == form.loop_var && form.words.is_empty() => {
                    let lists = self.arguments();
                    add(&name, lists.iter().flat_map(|list| Arguments::of(list).each().collect::<Vec<_>>()).chain([vec![DYN]]).collect())
                }
                None if program == b"printf" => add(&name, vec![printed_into(&form.words), vec![DYN]]),
                None => add(&name, vec![vec![DYN]]),
            }
        }
        if !self.is_command(form) {
            return;
        }
        if form.words.is_empty() {
            // behind a group, a loop or a function's body: all of it reads that
            add(READ, own());
            return add(&read_by_group(self.text.get(), self.place.borrow().at), own());
        }
        if matches!(program, b"declare" | b"typeset" | b"local") && has_flag(args, b'n', &[]) {
            for (name, to) in args.iter().map(|w| w.text.split_at(name_end(&w.text))).filter(|(name, _)| !name.is_empty()) {
                self.values.reading.references.borrow_mut().insert(name.to_vec());
                add(name, to.strip_prefix(b"=").map(<[u8]>::to_vec).into_iter().collect());
            }
        }
        // `x=1 program`: the program may be a shell, which begins with an IFS of its own
        for (name, value) in (Command { assigns: form.assigns.clone(), ..Command::default() }).sets() {
            if name != b"IFS" {
                add(&name, value.map_or_else(|| vec![vec![DYN]], |w| self.texts(&w, list, 0)));
            }
        }
        // any name can be a function's
        if self.values.defines(program) {
            add(&of_function(program), self.values.call(&[DYN], args));
            add(READ, own().into_iter().chain(piped.iter().cloned()).collect());
        }
        match program {
            // `[[ $(...) ]] <<< x`: that is there before the words are expanded, other than for a program
            b"[[" => [READ, READ_BY_SHELL].iter().for_each(|name| add(name, own())),
            b"exec" if args.is_empty() => [READ, READ_BY_SHELL].iter().for_each(|name| add(name, own())),
            b"set" | b"shift" => self.rearranged(program, args).into_iter().for_each(|(name, lists)| add(&name, lists)),
            // what gets the function may call it with anything
            b"export" | b"declare" | b"typeset" if has_flag(args, b'f', &[]) => {
                args.iter().filter(|w| !starts(&w.text, "-")).for_each(|w| add(&of_function(&w.text), vec![any()]));
            }
            _ => {}
        }
    }

    /// What a command prints may go to a `>(...)` or a `coproc`, whose commands stand before it in the list.
    pub(super) fn sends(&self, prints: &Texts) {
        if self.values.reading.sent.get() && !prints.is_empty() {
            [READ, READ_BY_SHELL].iter().for_each(|name| self.values.give(name, prints.to_vec(), true, true));
        }
    }

    /// What `env NAME=value program` gives the program.
    pub(super) fn given(&self, words: &[Word]) {
        for (name, value) in (Command { assigns: words.to_vec(), ..Command::default() }).sets() {
            self.values.give(&name, vec![value.map_or_else(|| vec![DYN], |w| w.text)], true, self.later_for(&name));
        }
    }

    /// The names under which is kept what the command at a place of the list may read that has no input of its own: what the shell and
    /// each group around it are given. In a function that can be what any group is, since it may be called there.
    pub(super) fn reads_of(&self, cmds: &[Command], at: usize, in_function: bool) -> Vec<Vec<u8>> {
        if in_function || self.reads[..] == [READ] {
            return vec![READ.to_vec()];
        }
        let groups = std::iter::successors(cmds[at].around.checked_sub(1), |&entry| cmds[entry].around.checked_sub(1));
        self.reads.iter().cloned().chain(groups.map(|entry| read_by_group(self.text.get(), entry))).collect()
    }

    /// What a command may read that has no input of its own.
    pub(super) fn read_around(&self) -> Vec<Vec<u8>> {
        self.around.borrow().iter().flat_map(|name| self.known(name, b"")).collect()
    }

    /// Where the shell may be; a [`DYN`] stands for a folder that is not known.
    pub(super) fn folders(&self) -> Vec<Vec<u8>> {
        self.place.borrow().judged().into_iter().map(|dir| dir.unwrap_or_else(|| vec![DYN])).collect()
    }
}

/// Names with the values they had; `None`: nothing was known of it.
type Before = Vec<(Vec<u8>, Option<Vec<Vec<u8>>>)>;

/// What some variables had, by name.
#[must_use]
pub(super) struct Had(Before);

/// What `printf -v NAME FORMAT ...` puts into the variable.
fn printed_into(words: &[Word]) -> Vec<u8> {
    match words.iter().position(|w| starts(&w.text, "-v")) {
        // `-vNAME`, or the name behind it
        Some(i) => printf_text(words.get(i + if words[i].text.len() > 2 { 1 } else { 2 }..).unwrap_or_default()),
        None => vec![DYN],
    }
}

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
