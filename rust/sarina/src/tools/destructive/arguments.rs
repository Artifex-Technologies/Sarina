//! Not in Go: whose `$1` and `$@` a command means, and what they can be. A function has arguments of its own, and so has a text
//! that a shell is given (`bash -c TEXT x a b`). They are kept among the variables ([`super::values`]) by names none of those can
//! have ([`key`]), each value one list: `$0`, and a [`NEXT`] before each of the others.
//!
//! What a `shift` or a `set` makes of them is kept apart, by its place in the text: it counts for the commands behind it and for
//! those in the same loop. The parameters of one command are taken from one list at a time, so that a call's `$1` never meets
//! another call's `$2`.

use super::pattern::MAX_FORMS;
use super::*;
use crate::shellparse::Source;

/// Between the words of a list, in a value that is all of it (`"$@"`, `"${x[@]}"`): each comes to a word of its own, in quotes
/// too.
pub(super) const NEXT: u8 = 1;
/// Behind a word of the arguments that may come to none or to several, so that the places of those after it are not certain.
const LOOSE: u8 = 2;

/// More `shift`s and `set`s than these in one text are not told apart.
const MAX_PLACES: usize = 64;
/// The place of one that bash runs when something happens (`trap 'shift' DEBUG`).
const ANYTIME: usize = usize::MAX;

/// The name some arguments are kept under: whose they are, and the place of the `shift` or the `set` that made them, 0 for those
/// it was given.
fn key(whose: &[u8], place: usize) -> Vec<u8> {
    cat(&[b"@", place.to_string().as_bytes(), b":", whose])
}

pub(super) fn is_key(name: &[u8]) -> bool {
    starts(name, "@")
}

/// By what a text is told from others in the names of what is known for it, the same in each reading.
pub(super) fn id(text: &[u8]) -> [u8; 8] {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish().to_ne_bytes()
}

/// Those a function is called with.
pub(super) fn of_function(name: &[u8]) -> Vec<u8> {
    key(&function(name), 0)
}

fn function(name: &[u8]) -> Vec<u8> {
    cat(&[b"f", name])
}

/// Whether a parameter is one of the arguments, or all of them: `1`, `@`, `*`.
pub(super) fn is_argument(name: &[u8]) -> bool {
    matches!(name, b"@" | b"*") || !name.is_empty() && name.iter().all(u8::is_ascii_digit)
}

/// Whether an expansion comes to a word for each part of a list, in quotes too: `$@`, `${@:2}`, `${x[@]}`.
pub(super) fn is_list(from: &Source) -> bool {
    matches!(from, Source::Parameter(text) if text.starts_with(b"@") || contains(text, b"[@]"))
}

/// Whether the shell may make no word of this one, or several.
pub(super) fn is_loose(w: &Word) -> bool {
    let unseen = w.text.contains(&DYN) && !w.quoted && w.parts.is_empty();
    w.loose || unseen || w.parts.iter().any(|p| p.splits || is_list(&p.from)) || w.text.iter().any(|c| b"*?[{".contains(c))
}

/// Arguments of which nothing is known.
pub(super) fn any() -> Vec<u8> {
    vec![DYN, NEXT, DYN, LOOSE]
}

/// Some words as a list in which none has a certain place.
pub(super) fn unplaced(words: &[Word]) -> Vec<u8> {
    cat(&[&any(), &[NEXT], &joined(words, &[NEXT])])
}

/// Where the arguments of a command are kept.
#[derive(Clone)]
pub(super) struct Whose {
    /// the function or the text they were given; both where it is not known how far the function goes
    of: Vec<Vec<u8>>,
    /// the places of the `shift`s and `set`s that may have changed them since; 0 stands for none
    after: Vec<usize>,
    /// the place of the command itself, should it be one
    here: usize,
    /// it runs at most once behind each of those
    once: bool,
    /// The places are those in the text's own list. A text that this shell runs in the middle of another one (`eval`) has the place
    /// of the command that does so.
    placed: bool,
    /// What a `set` changes besides: bash gives the arguments from before `. FILE a b` back only when there was none in the file.
    also: Vec<Vec<u8>>,
}

impl Whose {
    /// For the command line itself, which has no arguments.
    pub(super) fn line() -> Whose {
        Whose { of: vec![Vec::new()], after: vec![0], here: 0, once: false, placed: true, also: Vec::new() }
    }

    /// For a text that is given arguments of its own. `around`: whose those of this shell are, where it is this one that reads the text.
    pub(super) fn script(text: &[u8], around: Option<&Whose>) -> Whose {
        let own = cat(&[b"t", &id(text)]);
        Whose { of: vec![own], also: around.map(Whose::changed).unwrap_or_default(), ..Whose::line() }
    }

    /// For a text that this shell runs in the command's place.
    pub(super) fn inside(&self) -> Whose {
        let mut after = self.after.clone();
        after.extend(Some(self.here).filter(|here| !self.after.contains(here)));
        Whose { after, once: false, placed: false, ..self.clone() }
    }

    /// For one that this shell runs whenever something happens.
    pub(super) fn anytime(&self) -> Whose {
        Whose { here: ANYTIME, ..self.clone() }
    }

    /// The names of the lists that the command may have.
    fn names(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.of.iter().flat_map(|of| self.after.iter().map(|place| key(of, *place)))
    }

    /// The names of what it makes of them.
    fn own(&self) -> Vec<Vec<u8>> {
        self.of.iter().map(|of| key(of, self.here)).collect()
    }

    /// The same with those that a `set` changes besides.
    fn changed(&self) -> Vec<Vec<u8>> {
        [self.own(), self.also.clone()].concat()
    }

    /// The name of those that the text was given.
    pub(super) fn given(&self) -> Vec<u8> {
        key(&self.of[0], 0)
    }
}

/// What a list of commands has to do with arguments, by the places in it.
pub(super) struct Places {
    functions: Vec<usize>,
    /// the commands that may be a `shift` or a `set`, or run a text in which one is; `None`: too many
    changes: Option<Vec<usize>>,
}

impl Places {
    pub(super) fn of(cmds: &[Command]) -> Places {
        let changes = |cmd: &Command| {
            let mut words = cmd.words.iter().map(|w| w.text.as_slice()).filter(|t| !matches!(*t, b"builtin" | b"command"));
            let made = |t: &[u8]| {
                matches!(t, b"set" | b"shift" | b"eval" | b"source" | b".") || t.iter().any(|c| [DYN, b'{', b'*', b'?', b'['].contains(c))
            };
            words.next().is_some_and(made)
        };
        let all = |which: &dyn Fn(&Command) -> bool| (0..cmds.len()).filter(|&i| which(&cmds[i])).collect::<Vec<_>>();
        Places { functions: all(&|cmd| !cmd.func_name.is_empty()), changes: Some(all(&changes)).filter(|all| all.len() <= MAX_PLACES) }
    }

    /// How many functions are defined in it.
    pub(super) fn len(&self) -> usize {
        self.functions.len()
    }

    /// Whether a command stands in the body of a function, or may stand in one.
    pub(super) fn in_function(&self, cmds: &[Command], at: usize) -> bool {
        self.functions.iter().any(|&i| i < at && (cmds[i].body_end == 0 || at < cmds[i].body_end))
    }

    /// The names of the functions that are defined in it.
    pub(super) fn functions<'a>(&self, cmds: &'a [Command]) -> HashSet<&'a [u8]> {
        self.functions.iter().map(|&i| cmds[i].func_name.as_slice()).collect()
    }
}

impl Values {
    /// The words of a call as lists of arguments: one, and one more for each home that a `~` in them may mean.
    pub(super) fn call(&self, zero: &[u8], words: &[Word]) -> Vec<Vec<u8>> {
        // `find -exec sh -c TEXT {} +`
        let zero = if contains(zero, b"{}") { &[DYN] } else { zero };
        let homes = |w: &Word| if starts(&w.text, "~") { self.at_home(&w.text) } else { Vec::new() };
        let ways: Vec<Vec<Vec<u8>>> = words.iter().map(|w| [vec![w.text.clone()], homes(w)].concat()).collect();
        let list = |way: usize| {
            words.iter().zip(&ways).fold(zero.to_vec(), |mut list, (w, ways)| {
                list.push(NEXT);
                list.extend_from_slice(&ways[way.min(ways.len() - 1)]);
                list.extend(is_loose(w).then_some(LOOSE));
                list
            })
        };
        (0..ways.iter().map(Vec::len).max().unwrap_or(1)).map(list).collect()
    }
}

/// One list of arguments.
pub(super) struct Arguments<'a> {
    /// `$0` and the others
    words: Vec<&'a [u8]>,
    /// how many of them stand where they do for certain
    certain: usize,
}

impl<'a> Arguments<'a> {
    pub(super) fn of(list: &'a [u8]) -> Arguments<'a> {
        let words: Vec<&[u8]> = list.split(|&c| c == NEXT).collect();
        let certain = words.iter().position(|w| w.ends_with(&[LOOSE])).unwrap_or(usize::MAX);
        Arguments { words: words.into_iter().map(|w| w.strip_suffix(&[LOOSE]).unwrap_or(w)).collect(), certain }
    }

    /// Each of them alone, without `$0`.
    pub(super) fn each(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.words[1..].iter().map(|w| w.to_vec())
    }

    pub(super) fn last(&self) -> Vec<Vec<u8>> {
        self.one(self.words.len() - 1)
    }

    /// `$0`, `$1` and so on.
    fn one(&self, n: usize) -> Vec<Vec<u8>> {
        match n < self.certain {
            true => vec![self.words.get(n).copied().unwrap_or_default().to_vec()],
            false => self.words[self.certain.min(self.words.len())..].iter().map(|w| w.to_vec()).chain([vec![DYN]]).collect(),
        }
    }

    /// What a parameter comes to, with what stands behind its name in `${...}`. `between`: what bash may put between the words
    /// of `$*`. `spend`: [`Checker::spend`].
    pub(super) fn values(&self, name: &[u8], op: &[u8], between: &[Vec<u8>], spend: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
        if !matches!(name, b"@" | b"*") {
            return self.one(lossy(name).parse().unwrap_or(usize::MAX));
        }
        let len = self.words.len();
        // `${@:2}`, `${@:2:1}`, no `${@:-x}`
        let slice = op.strip_prefix(b":").filter(|rest| !matches!(rest.first(), Some(b'-' | b'=' | b'+' | b'?')));
        let some: Vec<&[&[u8]]> = match slice {
            None => vec![&self.words[1..]],
            Some(slice) => {
                let mut numbers = slice.split(|&c| c == b':').map(|n| lossy(n).trim().parse::<usize>().ok());
                match (numbers.next().flatten(), numbers.next()) {
                    (Some(from), None) if from <= self.certain => vec![&self.words[from.min(len)..]],
                    (Some(from), Some(Some(count))) if from.saturating_add(count) <= self.certain => {
                        vec![&self.words[from.min(len)..from.saturating_add(count).min(len)]]
                    }
                    // worked out at run time: those from each of them on, and each alone
                    _ if !spend(len * self.words.iter().map(|w| w.len() + 1).sum::<usize>() / 2) => Vec::new(),
                    _ => (0..len).flat_map(|i| [&self.words[i..], &self.words[i..=i]]).collect(),
                }
            }
        };
        let between: &[Vec<u8>] = if name == b"*" { between } else { &[] };
        let joined = |words: &[&[u8]]| [vec![words.join(&NEXT)], between.iter().map(|b| words.join(&b[..])).collect()].concat();
        some.into_iter().flat_map(joined).collect()
    }

    /// The lists that a `shift` leaves: of `n` words, or of any number of them. Of a long one that is one in which no word has a
    /// certain place.
    fn shifted(list: &[u8], n: Option<usize>) -> Vec<Vec<u8>> {
        let words: Vec<&[u8]> = list.split(|&c| c == NEXT).collect();
        let without = |n: usize| [&words[..1], &words[n + 1..]].concat().join(&NEXT);
        match n {
            // bash changes nothing where there are not so many
            Some(n) if n >= words.len() && Arguments::of(list).certain == usize::MAX => vec![list.to_vec()],
            Some(n) if n < Arguments::of(list).certain => vec![without(n)],
            _ if words.len() > MAX_FORMS + 1 => vec![cat(&[&any(), &[NEXT], &words[1..].join(&NEXT)])],
            _ => (0..words.len()).map(without).collect(),
        }
    }
}

impl Checker {
    /// Whose arguments the command at a place of the list means: those of the innermost function around it, else the text's own.
    pub(super) fn whose_at(&self, cmds: &[Command], places: &Places, at: usize) -> Rc<Whose> {
        let (mut of, mut own) = (Vec::new(), true);
        for cmd in places.functions.iter().rev().filter(|&&i| i < at).map(|&i| &cmds[i]) {
            if cmd.body_end == 0 || at < cmd.body_end {
                of.push(function(&cmd.func_name));
            }
            if at < cmd.body_end {
                own = false;
                break;
            }
        }
        let text = &self.own;
        if own && of.is_empty() && !text.placed {
            return Rc::clone(text);
        }
        of.extend(text.of.iter().filter(|_| own).cloned());
        let (mut after, mut here, mut once) = (vec![0], 0, false);
        if own && !text.placed {
            // which of the changes are the function's own is not known
            (after, here) = ([&text.after[..], &[0]].concat(), text.here);
        } else if let Some(changes) = &places.changes {
            let (turns, sure) = (&cmds[at].turns, own && of.len() == text.of.len());
            // what the last one before that is certain to run left is all there is
            let last = changes.iter().rev().filter(|_| sure).find(|&&i| {
                let is = |w: &Word| matches!(w.text.as_slice(), b"set" | b"shift");
                i < at && cmds[i].certain && cmds[i].after != After::Unknown && cmds[i].words.first().is_some_and(is)
            });
            after = vec![last.map_or(0, |i| i + 1)];
            let since = |i: usize| last.is_none_or(|last| i > *last) && (i < at || turns.contains(&i));
            after.extend(changes.iter().filter(|i| since(**i)).map(|i| i + 1));
            (here, once) = (at + 1, turns.is_empty());
        }
        after.extend(self.values.changed_anytime().then_some(ANYTIME));
        let also = if own { text.also.clone() } else { Vec::new() };
        Rc::new(Whose { of, after, here, once, placed: true, also })
    }

    /// The lists of arguments that the command being checked may have; while its forms are made, one of them.
    pub(super) fn arguments(&self) -> Vec<Vec<u8>> {
        if let Some(one) = &*self.bound.borrow() {
            return vec![one.clone()];
        }
        let (whose, mut seen) = (Rc::clone(&self.whose.borrow()), HashSet::new());
        let all = whose.names().flat_map(|name| self.values.of(&name, self.later_for(&name)));
        all.filter(|list| seen.insert(list.clone())).collect()
    }

    /// What a `set` or a `shift` makes of the arguments, by the names that is kept under.
    pub(super) fn rearranged(&self, program: &[u8], args: &[Word]) -> Vec<(Vec<u8>, Vec<Vec<u8>>)> {
        let whose = Rc::clone(&self.whose.borrow());
        if whose.here == ANYTIME {
            self.values.change_anytime();
        }
        let given = match program {
            b"set" => set_words(args).map(|words| self.values.call(&[DYN], words)),
            _ => {
                let n = args.first().map_or(Some(1), |w| lossy(&w.text).parse().ok()).filter(|_| whose.once);
                Some(self.arguments().iter().flat_map(|list| Arguments::shifted(list, n)).collect())
            }
        };
        match given {
            Some(lists) => {
                if program == b"set" { whose.changed() } else { whose.own() }.into_iter().map(|name| (name, lists.clone())).collect()
            }
            // only options: they stay as they are
            None => whose.own().into_iter().map(|name| (name, self.arguments())).collect(),
        }
    }
}

/// The words that a `set` makes the arguments; `None` where it is given options alone.
fn set_words(mut args: &[Word]) -> Option<&[Word]> {
    while let Some((option, rest)) = args.split_first().filter(|(w, _)| matches!(w.text.first(), Some(b'-' | b'+'))) {
        match option.text.as_slice() {
            b"--" => return Some(rest),
            b"-" => return Some(rest).filter(|rest| !rest.is_empty()),
            // `-o` and `+o` have a name behind them
            text => args = rest.get(usize::from(text.contains(&b'o'))..).unwrap_or_default(),
        }
    }
    Some(args).filter(|args| !args.is_empty())
}
