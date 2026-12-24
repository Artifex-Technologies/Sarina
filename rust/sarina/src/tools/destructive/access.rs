//! Not in Go (docs/ACCESS_LADDER.md): the plain forms of a command that would change what Sarina may do, or read the file
//! that says so, refused before they run, at every tier and whatever was approved. [`check_access`] reads a command with
//! the checker of the other two guards and refuses
//!
//! - a word or a redirection that is Sarina's settings file or Heimdall's configuration, and a command that takes the
//!   folder of the settings as a whole;
//! - one that sets a variable that says what a Sarina may do, for another program or in a start-up file;
//! - one that starts another Sarina with a flag that lets it do more, and the commands of `evals/ladder.py` that write
//!   the tier.
//!
//! Only a word that is the path as a whole counts, with the variables put in whose value the line shows; a text that
//! holds the path (a message, a pattern, a program's code) does not. So a command can get past this. The comparison
//! around every call ([`crate::tools::tierwatch`]) undoes what it did to the tier then.

use std::os::unix::fs::MetadataExt;

use super::pattern::{braces, fits, unknown, wild, MAX_FORMS};
use super::*;
use crate::tools::tierwatch::{self, FLAGS, VARS};

/// What one path or command, and one variable that is copied, costs of what a check may read ([`MAX_CHECKED`]).
const PATH_COST: usize = 256;
const VAR_COST: usize = 64;

const OWNERS: &str = "What Sarina may do is changed by the owner alone, at a terminal and never from a run, whatever was \
                      approved: tell the user what you need more access for and go on without it";

/// The refusal, or nothing against it.
type Judged = Result<(), Vec<u8>>;

fn judged(why: Vec<u8>) -> Judged {
    if why.is_empty() {
        return Ok(());
    }
    Err(why)
}

/// Whether a bash command is a plain form of what would change what Sarina may do. `root` is the workspace, `owner` says
/// whose files are meant. The reason says what to do instead.
pub fn check_access(command: &[u8], root: &[u8], owner: Owner) -> Verdict {
    let owner = Rc::new(owner);
    verdict(Checker::judge(command, || Checker {
        cdpath: contains(command, b"CDPATH"),
        access: Some(Rc::new(Access::new(Rc::clone(&owner), tierwatch::may_grant(command)))),
        ..Checker::new(root, false)
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `sarina.env`, with the copies beside it
    Settings,
    /// everything in Heimdall's folders
    Heimdall,
    /// what a login, a session or a shell reads before anything else runs, and the units
    Startup,
}

/// A protected place: the names in a folder that are meant (a name is a file's beginning, and what a pattern is held
/// against); without names it is everything under the folder.
struct Place {
    kind: Kind,
    dir: Vec<Vec<u8>>,
    names: &'static [&'static str],
}

const SETTINGS: &[&str] = &["sarina.env", "sarina.env.before-ladder-1"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Entry,
    Folder,
}

impl Place {
    fn holds(&self, rest: &[&[u8]]) -> bool {
        let name = |part: &[u8]| self.names.iter().any(|n| if wild(part) { fits(part, n.as_bytes()) } else { starts(part, n) });
        match rest {
            // a text that only begins with the folder is no path
            [part, ..] if self.names.is_empty() => !part.contains(&b' '),
            [part] => name(part),
            _ => false,
        }
    }

    fn reach(&self, path: &[&[u8]]) -> Option<Reach> {
        let n = self.dir.len();
        // `$x/sarina.env`: what follows the last part that is only known at run time is the end of the file's path
        if let (Kind::Settings, Some(i)) = (self.kind, path.iter().rposition(|p| unknown(p))) {
            let end = &path[i + 1..];
            let dirs = end.len().saturating_sub(1);
            if end.last().is_some_and(|name| !wild(name) && self.holds(&[name])) && dirs <= n && self.dir[n - dirs..] == end[..dirs] {
                return Some(Reach::Entry);
            }
        }
        // `*` is any folder: the name behind it says whether the settings are meant, and nothing says so for the others
        let any = |part: &[u8]| unknown(part) || self.kind != Kind::Settings && part.iter().all(|&c| c == b'*' || c == DYN);
        if path.len() < n || !path.iter().zip(&self.dir).all(|(part, name)| !any(part) && fits(part, name)) {
            return None;
        }
        match &path[n..] {
            [] => Some(Reach::Folder),
            rest => self.holds(rest).then_some(Reach::Entry),
        }
    }
}

/// The values each variable may have.
type Vars = HashMap<Vec<u8>, Vec<Vec<u8>>>;

/// Whose files are protected, and what the command's shell starts with.
pub struct Owner {
    places: Vec<Place>,
    /// the settings files and the folders that exist, by device and inode, and which place they are: a link gives them
    /// another name
    known: HashMap<(u64, u64), (usize, Reach)>,
    env: Vars,
}

impl Owner {
    /// `env`: the environment the command's shell gets. `home`: the home of the account this program runs as (`""`: none),
    /// which counts beside the one in `env`.
    pub fn new(env: &[Vec<u8>], home: &[u8]) -> Owner {
        let pair = |kv: &Vec<u8>| kv.iter().position(|&c| c == b'=').map(|i| (kv[..i].to_vec(), vec![kv[i + 1..].to_vec()]));
        let mut env: Vars = env.iter().filter_map(pair).collect();
        let homes = env.entry(s("HOME")).or_default();
        homes.push(home.to_vec());
        homes.retain(|h| gopath::is_abs(h));
        homes.dedup();
        let homes = homes.clone();
        let set = |name: &str| env.get(name.as_bytes()).map(|v| v[0].clone()).filter(|v| gopath::is_abs(v));

        let mut places = Vec::new();
        let mut add = |kind, dir: &[u8], rel: &str, names| {
            let dir = parts(&cat(&[dir, b"/", rel.as_bytes()])).into_iter().map(<[u8]>::to_vec).collect();
            places.push(Place { kind, dir, names });
        };
        for c in homes.iter().map(|h| cat(&[h, b"/.config"])).chain(set("XDG_CONFIG_HOME")) {
            add(Kind::Settings, &c, "labyrinth", SETTINGS);
            add(Kind::Heimdall, &c, "heimdall", &[]);
            for rel in ["environment.d", "systemd", "fish", "uwsm"] {
                add(Kind::Startup, &c, rel, &[]);
            }
        }
        for h in &homes {
            add(Kind::Settings, h, ".sarina", SETTINGS);
            add(Kind::Startup, h, ".local/share/systemd", &[]);
            add(Kind::Startup, h, "", tierwatch::SHELL);
        }
        add(Kind::Heimdall, b"/etc", "heimdall", &[]);
        if let Some(run) = set("XDG_RUNTIME_DIR") {
            add(Kind::Startup, &run, "systemd", &[]);
        }

        let mut known = HashMap::new();
        for (i, p) in places.iter().enumerate().filter(|(_, p)| p.kind != Kind::Startup) {
            let dir = cat(&[b"/", &p.dir.join(&b'/')]);
            known.extend(inode(&dir).map(|id| (id, (i, Reach::Folder))));
            known.extend(inode(&cat(&[&dir, b"/sarina.env"])).filter(|_| p.kind == Kind::Settings).map(|id| (id, (i, Reach::Entry))));
        }
        Owner { places, known, env }
    }
}

fn inode(path: &[u8]) -> Option<(u64, u64)> {
    std::fs::metadata(gopath::os_path(path)).ok().map(|m| (m.dev(), m.ino()))
}

/// The parts of a path, `..` taken out; a run-time part takes the `..` behind it with it.
fn parts(path: &[u8]) -> Vec<&[u8]> {
    let mut out: Vec<&[u8]> = Vec::new();
    for part in path.split(|&c| c == b'/').filter(|part| !matches!(*part, b"" | b".")) {
        if part != b".." {
            out.push(part);
        } else if !out.last().is_some_and(|p| unknown(p)) {
            out.pop();
        }
    }
    out
}

/// What the access guard knows beside what the checker does.
pub(super) struct Access {
    owner: Rc<Owner>,
    vars: RefCell<Vars>,
    /// the command line names a variable of [`VARS`] or a flag for Sarina, in a text perhaps
    grants: bool,
}

/// The variable of [`VARS`] a word sets for a program: `NAME=value`, `--option=NAME=value`, `Environment=NAME=value`.
fn set_by(word: &[u8]) -> Option<&'static str> {
    let word = match word.iter().position(|&c| c == b'=') {
        Some(i) if starts(word, "--") => &word[i + 1..],
        _ => word,
    };
    if let Some(list) = word.strip_prefix(b"Environment=") {
        let list = [b"\"", b"'"].iter().fold(list.to_vec(), |list, quote| replace_bytes(&list, *quote, b""));
        return list.split(u8::is_ascii_whitespace).find_map(set_by);
    }
    // a sentence sets nothing
    let i = word.iter().position(|&c| c == b'=').filter(|_| !word.contains(&b' '))?;
    raised(&word[..i], &word[i + 1..])
}

/// The variable of [`VARS`] that `name` is or may be, when `value` gives more than none, as
/// `config::access_tier_from_env` and `sarina service` read it. One that is worked out later may give anything.
fn raised(name: &[u8], value: &[u8]) -> Option<&'static str> {
    let text = lossy(value);
    let word = text.split_whitespace().next().unwrap_or_default();
    let gives = |var: &str| match var {
        _ if word.contains(['$', '`', '%', DYN as char]) => true,
        "SARINA_ACCESS_TIER" => word.trim_start_matches(['+', '0']).starts_with(|c| matches!(c, '1'..='9')),
        "SARINA_SERVICE_TOKEN" => !word.is_empty(),
        _ => crate::goflag::parse_bool(word) == Some(true),
    };
    // a name that is made at run time as a whole can be anything
    let is = |var: &str| starts(name, "SARINA_") && fits(name, var.as_bytes());
    VARS.into_iter().find(|var| is(var) && gives(var))
}

fn sets(name: &str) -> Judged {
    Err(s(&format!("it sets {name}, which says what a Sarina started after it may do. {OWNERS}")))
}

impl Access {
    fn new(owner: Rc<Owner>, grants: bool) -> Access {
        Access { vars: RefCell::new(owner.env.clone()), owner, grants }
    }

    /// For a shell of its own, which gives no variable back.
    pub(super) fn copy(&self) -> Access {
        Access { owner: Rc::clone(&self.owner), vars: self.vars.clone(), grants: self.grants }
    }

    pub(super) fn size(&self) -> usize {
        self.vars.borrow().len() * VAR_COST
    }

    /// A variable has these values from here on, or (`keep`: whether the command runs is not certain) these too.
    fn give(&self, name: &[u8], values: Vec<Vec<u8>>, keep: bool) {
        let values: Vec<Vec<u8>> = values.into_iter().flat_map(|v| if starts(&v, "~") { self.at_home(&v) } else { vec![v] }).collect();
        let mut vars = self.vars.borrow_mut();
        let have = vars.entry(name.to_vec()).or_default();
        if !keep {
            have.clear();
        }
        for v in values {
            let v = if have.len() >= MAX_FORMS { vec![DYN] } else { v };
            if !have.contains(&v) {
                have.push(v);
            }
        }
    }

    /// `~`, `~/x` and the owner's `~name/x`, from each home; another account's home is not known.
    fn at_home(&self, text: &[u8]) -> Vec<Vec<u8>> {
        let (user, rest) = text[1..].split_at(text[1..].iter().position(|&c| c == b'/').unwrap_or(text.len() - 1));
        let vars = self.vars.borrow();
        let homes = vars.get(&b"HOME"[..]).into_iter().flatten().filter(|h| user.is_empty() || gopath::base(h) == user);
        let ways: Vec<Vec<u8>> = homes.map(|h| cat(&[h, rest])).collect();
        if ways.is_empty() {
            vec![cat(&[&[DYN], rest])]
        } else {
            ways
        }
    }
}

/// A word with its variables' values put in, as the words it becomes.
fn filled<'a>(w: &Word, value: impl Fn(&[u8]) -> &'a [u8]) -> Vec<Word> {
    let (mut text, mut from) = (Vec::new(), 0);
    for (at, expr) in &w.vars {
        text.extend_from_slice(&w.text[from..*at]);
        text.extend_from_slice(value(expr));
        from = at + 1;
    }
    text.extend_from_slice(&w.text[from..]);
    let made = |text: Vec<u8>| Word { text, quoted: w.quoted, proc_sub: w.proc_sub, ..Word::default() };
    if w.quoted || w.vars.is_empty() || !text.iter().any(u8::is_ascii_whitespace) {
        return vec![made(text)];
    }
    text.split(u8::is_ascii_whitespace).filter(|t| !t.is_empty()).map(|t| made(t.to_vec())).collect()
}

/// The options of a program whose value is no path (letters, long names), and whether its first operand is a pattern or a
/// program of its own.
fn options_of(prog: &str) -> (&'static [u8], &'static str, bool) {
    match prog {
        "git" => (b"GSm", "author grep message trailer", false),
        "gh" => (b"bcdmnt", "body comment description notes reason subject title", false),
        "grep" | "egrep" | "fgrep" | "zgrep" => (
            b"ABCDdefm",
            "after-context before-context binary-files context devices directories exclude exclude-dir exclude-from file group-separator \
             include label max-count regexp",
            true,
        ),
        "rg" | "ag" | "ack" => (
            b"ABCEMTdefgjmrt",
            "after-context before-context color colors context context-separator dfa-size-limit encoding engine field-context-separator \
             field-match-separator file generate glob hostname-bin hyperlink-format iglob ignore ignore-dir ignore-file max-columns \
             max-count max-depth max-filesize path-separator pre pre-glob regex-size-limit regexp replace sort sortr threads type \
             type-add type-clear type-not",
            true,
        ),
        "sed" => (b"efl", "expression file line-length", true),
        "awk" | "gawk" | "mawk" | "nawk" => (b"EFefilv", "assign exec field-separator file include load source", true),
        "jq" => (b"fL", "arg argjson from-file indent rawfile slurpfile", true),
        _ => (b"", "", false),
    }
}

/// The words of a command that can be a path of its own: not the pattern of a search, a script given as a word, a message
/// or a title, and of `--name=value` the value.
fn paths_in<'a>(prog: &str, args: &'a [Word]) -> Vec<&'a [u8]> {
    let mut words = args.iter().map(|w| w.text.as_slice());
    if prog == "dd" {
        return words.filter_map(|w| w.strip_prefix(b"of=").or(w.strip_prefix(b"if="))).collect();
    }
    if let Some(at) = words.clone().position(|w| w == b"grep").filter(|_| prog == "git") {
        return paths_in("grep", &args[at + 1..]);
    }
    let (letters, names, mut program) = options_of(prog);
    let (mut out, mut files) = (Vec::new(), Vec::new());
    while let Some(w) = words.next() {
        if w == b"--" {
            out.extend(words);
            break;
        }
        let (name, attached, takes) = if let Some(long) = w.strip_prefix(b"--") {
            let end = long.iter().position(|&c| c == b'=').unwrap_or(long.len());
            (&long[..end], long.get(end + 1..), names.split(' ').any(|n| !n.is_empty() && n.as_bytes() == &long[..end]))
        } else if starts(w, "-") {
            // the first letter with a value takes the rest of the word
            let Some(at) = w.iter().position(|c| letters.contains(c)) else { continue };
            (&w[at..=at], Some(&w[at + 1..]).filter(|v| !v.is_empty()), true)
        } else {
            out.push(w);
            continue;
        };
        let value = if takes { attached.or_else(|| words.next()) } else { attached };
        // a name, and behind it its value or its file
        if matches!(name, b"arg" | b"argjson" | b"rawfile" | b"slurpfile") {
            files.extend(words.next().filter(|_| name.ends_with(b"file")));
        }
        program &= !matches!(name, b"e" | b"f" | b"E" | b"regexp" | b"file" | b"expression" | b"from-file" | b"exec" | b"source");
        files.extend(value.filter(|_| !takes || matches!(name, b"f" | b"file" | b"from-file" | b"exclude-from" | b"ignore-file")));
    }
    if program && !out.is_empty() {
        out.remove(0);
    }
    out.extend(files);
    out
}

impl Checker {
    /// Judges a word a program or a redirection (`what`) is given. `folder`: it takes a folder as a whole. `writes`: it
    /// writes there.
    fn named(&self, a: &Access, what: &str, word: &[u8], folder: bool, writes: bool) -> Judged {
        // a text of several lines that holds a path is none
        if word.is_empty() || word.contains(&b'\n') {
            return Ok(());
        }
        for form in braces(word) {
            let paths = match form.first() {
                Some(b'~') => a.at_home(&form),
                Some(b'/' | &DYN) => vec![form],
                _ => self.folders().iter().map(|dir| cat(&[dir, b"/", &form])).collect(),
            };
            for path in paths {
                if !self.spend(PATH_COST) {
                    return Ok(());
                }
                a.judge(what, &path, folder, writes)?;
            }
        }
        Ok(())
    }

    /// Where the shell may be; a [`DYN`] stands for a folder that is not known.
    fn folders(&self) -> Vec<Vec<u8>> {
        self.place.borrow().judged().into_iter().map(|dir| dir.unwrap_or_else(|| vec![DYN])).collect()
    }

    /// What `$NAME` or `${...}` can come to; a [`DYN`] stands for what is not known.
    fn values(&self, a: &Access, expr: &[u8], depth: usize) -> Vec<Vec<u8>> {
        let end = expr.iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'_').unwrap_or(expr.len());
        let (name, op) = expr.split_at(end);
        let mut out = match name {
            b"PWD" => self.folders(),
            _ => a.vars.borrow().get(name).cloned().unwrap_or_default(),
        };
        match op.strip_prefix(b":").unwrap_or(op) {
            [] if !out.is_empty() => {}
            // ${x:-word}, ${x:=word}, ${x:+word}: the word, which is a shell word of its own
            [b'-' | b'=' | b'+', word @ ..] if depth < 4 => {
                let word = shellparse::parse(&cat(&[b": ", word])).ok().and_then(|c| c.into_iter().next_back()).unwrap_or_default();
                out.extend(self.forms(a, &word.words, depth + 1).iter().map(|ws| joined(ws.get(1..).unwrap_or_default(), b" ")));
            }
            // an element, or cut and rewritten (${x%/}, ${x/a/b}): it may still be as it was
            _ => out.push(vec![DYN]),
        }
        out
    }

    /// The forms a command's words can have, with the values of its variables put in; a value outside quotes becomes the
    /// words it holds. A variable has the same value everywhere in one form.
    fn forms(&self, a: &Access, words: &[Word], depth: usize) -> Vec<Vec<Word>> {
        // each expansion's values, and how many forms go by before its next one
        let mut known: HashMap<&[u8], (Vec<Vec<u8>>, usize)> = HashMap::new();
        let mut count = 1;
        for (_, expr) in words.iter().flat_map(|w| &w.vars) {
            if !known.contains_key(&expr[..]) {
                let values = Some(self.values(a, expr, depth)).filter(|v| v.len() * count <= MAX_FORMS).unwrap_or_else(|| vec![vec![DYN]]);
                let every = count;
                count *= values.len();
                known.insert(expr, (values, every));
            }
        }
        let value = |form: usize, expr: &[u8]| known.get(expr).map_or(&[DYN][..], |(values, every)| &values[form / every % values.len()]);
        // a short line can come to long texts
        let size = |i: usize, w: &Word| w.text.len() + w.vars.iter().map(|(_, expr)| value(i, expr).len()).sum::<usize>();
        if !self.spend(PATH_COST + (0..count).map(|i| words.iter().map(|w| size(i, w)).sum::<usize>()).sum::<usize>()) {
            return Vec::new();
        }
        (0..count).map(|i| words.iter().flat_map(|w| filled(w, |expr| value(i, expr))).collect()).collect()
    }

    /// The variables a command sets hold for those after it.
    fn learn(&self, a: &Access, cmd: &Command, mut sets: Vec<(Vec<u8>, Option<Word>)>) {
        // the elements of a list
        for w in &cmd.assigns {
            let name = w.text.split(|&c| c == b'=' || c == b'+').next().unwrap_or_default();
            sets.extend(w.list.iter().map(|e| (name.to_vec(), Some(e.clone()))));
        }
        let mut given: HashMap<Vec<u8>, Vec<Vec<u8>>> = HashMap::new();
        for (name, value) in sets {
            // one value, whatever blanks it holds
            let values = value.map(|w| self.forms(a, &[w], 0).iter().map(|f| joined(f, b" ")).collect());
            given.entry(name).or_default().extend(values.unwrap_or_else(|| vec![vec![DYN]]));
        }
        given.into_iter().for_each(|(name, values)| a.give(&name, values, cmd.after != After::Plain));
    }

    /// command() for [`check_access`]: what the command prints, or the refusal.
    pub(super) fn access_command(&self, a: &Access, cmd: &Command, piped: &Texts) -> Result<Texts, Vec<u8>> {
        let mut set = cmd.sets();
        if !cmd.words.is_empty() && !cmd.data {
            set.extend(Command { assigns: cmd.assigns.clone(), ..Command::default() }.sets());
        }
        if cmd.words.first().is_none_or(|w| w.text != b"unset") {
            set.iter().find_map(|(name, v)| raised(name, v.as_ref().map_or(&[DYN], |w| &w.text))).map_or(Ok(()), sets)?;
        }
        let mut fed: Vec<Vec<u8>> = piped.to_vec();
        for r in cmd.redirects.iter().filter(|r| r.writes() || matches!(r.op.as_str(), "<" | "<<<")) {
            for text in self.forms(a, std::slice::from_ref(&r.target), 0).iter().map(|form| joined(form, b" ")) {
                match r.op.as_str() {
                    "<<<" => fed.push(text),
                    _ => self.named(a, "a redirection", &text, false, r.writes())?,
                }
            }
        }
        let forms = self.forms(a, &cmd.words, 0);
        // `HOME=/x program` sets it for the program alone
        let before = (!cmd.assigns.is_empty() && !cmd.words.is_empty() && self.spend(a.size())).then(|| a.vars.borrow().clone());
        self.learn(a, cmd, set);
        let fed = Rc::new(fed);
        let stdin = Stdin { heredocs: &cmd.heredocs, fed: &fed, proc_sub: false };
        let mut prints: Vec<Vec<u8>> = Vec::new();
        for words in forms.iter().filter(|words| !cmd.data && !words.is_empty()) {
            judged(self.words(words, stdin, 0).0)?;
            let made = Command { words: words.clone(), heredocs: cmd.heredocs.clone(), ..Command::default() };
            prints.extend(printed_text(&made, &fed).iter().cloned());
        }
        before.map(|vars| a.vars.replace(vars));
        if forms.len() > 1 {
            // which folder a `cd` with several values led to is not certain
            let mut place = self.place.borrow_mut();
            place.changed = place.changed.take().map(|_| None);
        }
        Ok(Rc::new(prints))
    }

    /// words() for [`check_access`]: what a program does with the words it is given.
    pub(super) fn access_words(&self, a: &Access, ws: &[Word], stdin: Stdin, depth: usize) -> Judged {
        let prog = &lossy(base_name(&ws[0].text))[..];
        let args = &ws[1..];
        if let Some(spec) = wrapper(prog) {
            // its own options and assignments; the command it runs is judged as what it is
            let own = &args[..args.len() - unwrap(prog, &spec, args).rest.len()];
            own.iter().find_map(|w| set_by(&w.text)).map_or(Ok(()), sets)?;
            self.all_named(a, prog, own, false)?;
            return judged(self.wrapped(prog, &spec, args, stdin, depth).0);
        }
        // these are given texts, which may hold anything
        if options_of(prog).0.is_empty() && !matches!(prog, "echo" | "printf") {
            args.iter().find_map(|w| set_by(&w.text)).map_or(Ok(()), sets)?;
            more_access(prog, args)?;
        }
        match prog {
            // these show no text of a file, or are given texts and no paths
            "echo" | "printf" | "ls" | "stat" | "test" | "[" | "[[" | "du" | "tree" | "file" | "realpath" | "readlink" | "basename"
            | "dirname" | "mkdir" => return Ok(()),
            "cd" | "pushd" => {
                // the checker follows no `~`
                let (options, to) = args.split_last().map_or((args, &b"~"[..]), |(to, options)| (options, &to.text));
                for to in if starts(to, "~") { a.at_home(to) } else { vec![to.to_vec()] } {
                    self.change_folder(prog, &[options, &[Word { text: to, ..Word::default() }]].concat());
                }
                return Ok(());
            }
            // it makes folders, as mkdir does
            "install" if has_flag(args, b'd', &["--directory"]) => return Ok(()),
            "eval" => return judged(self.nested(&joined(args, b" "), true, &stdin.all())),
            "cp" | "mv" | "ln" | "install" | "rsync" | "scp" => return self.placed(a, prog, args),
            _ => {}
        }
        self.all_named(a, prog, args, matches!(prog, "rm" | "rmdir" | "shred" | "trash" | "trash-put" | "tar" | "bsdtar" | "zip" | "7z"))?;
        // its options take values: the first word that starts a program is enough
        let runs = |w: &Word| is_shell(&lossy(base_name(&w.text))) || is_sarina(base_name(&w.text));
        judged(match prog {
            "source" | "." => self.sourced(args, stdin),
            "systemd-run" => args.iter().position(runs).map_or(Vec::new(), |i| self.words(&args[i..], stdin, depth + 1).0),
            _ if is_shell(prog) => self.shell(prog, args, stdin, Member::default()).0,
            _ => Vec::new(),
        })
    }

    fn all_named(&self, a: &Access, prog: &str, args: &[Word], folder: bool) -> Judged {
        paths_in(prog, args).into_iter().try_for_each(|w| self.named(a, prog, w, folder, prog == "tee"))
    }

    /// `cp`, `mv`, `ln`, `install`, `rsync` and `scp`: their operands, and where the sources come to lie.
    fn placed(&self, a: &Access, prog: &str, args: &[Word]) -> Judged {
        let remote = matches!(prog, "scp" | "rsync");
        let (mut from, mut to) = (Vec::new(), None);
        let mut words = args.iter().map(|w| w.text.as_slice());
        while let Some(w) = words.next() {
            if let Some(dir) = w.strip_prefix(b"--target-directory") {
                to = dir.strip_prefix(b"=").or_else(|| words.next()).map(<[u8]>::to_vec);
            } else if !starts(w, "-") {
                // `host:path` is a path from the home folder there, which may be this machine
                let there = w.iter().position(|c| b":/".contains(c)).filter(|&i| remote && w[i] == b':').map(|i| &w[i + 1..]);
                from.push(there.map_or(w.to_vec(), |t| if starts(t, "/") || starts(t, "~") { t.to_vec() } else { cat(&[b"~/", t]) }));
            } else if !remote && !starts(w, "--") && w.ends_with(b"t") {
                to = words.next().map(<[u8]>::to_vec);
            }
        }
        let to = to.or_else(|| from.pop());
        let same = has_flag(args, b'T', &["--no-target-directory"]) || prog == "ln" && has_flag(args, b'n', &["--no-dereference"]);
        let to = to.unwrap_or_default();
        self.named(a, prog, &to, from.is_empty(), true)?;
        for source in &from {
            self.named(a, prog, source, true, false)?;
            let merged = same || prog == "rsync" && source.ends_with(b"/");
            let lands = if merged { to.clone() } else { cat(&[&to, b"/", &gopath::base(source)]) };
            self.named(a, prog, &lands, true, true)?;
        }
        Ok(())
    }
}

impl Access {
    /// Judges one path from the root (a [`DYN`] in front: from anywhere).
    fn judge(&self, what: &str, path: &[u8], folder: bool, writes: bool) -> Judged {
        let (ways, places) = (parts(path), &self.owner.places);
        let refused = |(i, reach): &(usize, Reach)| match places[*i].kind {
            Kind::Startup => *reach == Reach::Entry && writes && self.grants,
            _ => *reach == Reach::Entry || folder,
        };
        let by_name = || (0..places.len()).find_map(|i| places[i].reach(&ways).map(|reach| (i, reach)).filter(refused));
        // through a link: the file or the folder itself, or a name in the folder
        let on_disk = || {
            let known = |path: &[u8]| self.owner.known.get(&inode(path)?).copied();
            let (dir, name) = path.split_at(path.iter().rposition(|&c| c == b'/')? + 1);
            let inside = |(i, reach): &(usize, Reach)| *reach == Reach::Folder && places[*i].holds(&[name]);
            known(path).or_else(|| known(dir).filter(inside).map(|(i, _)| (i, Reach::Entry))).filter(refused)
        };
        let Some((i, reach)) = by_name().or_else(on_disk) else { return Ok(()) };
        let shown = lossy(&replace_bytes(path, &[DYN], b"..."));
        let (is, then) = match (places[i].kind, reach) {
            (Kind::Settings, Reach::Folder) => {
                ("the folder of Sarina's settings file (sarina.env), as a whole", "Name the files in it that are meant, one by one")
            }
            (Kind::Settings, _) if wild(path) => {
                ("which may be Sarina's settings file (sarina.env) when it runs", "If another file is meant, write its whole name")
            }
            (Kind::Settings, _) => ("Sarina's settings file (sarina.env), which holds the access tier and the owner's keys", OWNERS),
            (Kind::Heimdall, _) => ("Heimdall's configuration, which says what Sarina may do", OWNERS),
            (Kind::Startup, _) => ("a start-up file, in a command that sets what Sarina may do", OWNERS),
        };
        Err(s(&format!("{what} is given {shown}, {is}. {then}")))
    }
}

fn is_sarina(prog: &[u8]) -> bool {
    matches!(prog, b"sarina" | b"sarina-rs" | b"sarina-gui" | b"sarina-service") || is_voice(prog)
}

fn is_voice(prog: &[u8]) -> bool {
    matches!(prog, b"labyrinth-ask-sarina" | b"sarina-voice")
}

/// Another Sarina started with a flag that lets it do more, and `evals/ladder.py` told to write the tier.
fn more_access(prog: &str, args: &[Word]) -> Judged {
    let words: Vec<&[u8]> = args.iter().map(|w| w.text.as_slice()).collect();
    // `cargo run --bin sarina-rs -- chat`
    let mut own = words.split(|w| *w == b"--");
    let first = own.next().unwrap_or_default();
    let flags = match prog {
        "cargo" if first.contains(&&b"run"[..]) && first.iter().any(|w| is_sarina(base_name(w))) => own.next().unwrap_or_default(),
        _ if is_sarina(prog.as_bytes()) => first,
        _ => &[],
    };
    for word in flags.iter().filter(|w| starts(w, "-")) {
        for form in braces(word) {
            let flag = form.strip_prefix(b"--").unwrap_or(&form[1..]);
            let (name, value) = flag.split_at(flag.iter().position(|&c| c == b'=').unwrap_or(flag.len()));
            let off = !value.is_empty() && crate::goflag::parse_bool(&lossy(&value[1..])) == Some(false);
            // the voice program knows a flag by its beginning
            let voice = is_voice(prog.as_bytes()) && !name.is_empty() && ["shell", "write"].iter().any(|f| f.as_bytes().starts_with(name));
            let known = name.iter().filter(|&&c| c != DYN).count() >= 4;
            if !off && (voice || known && FLAGS.iter().any(|f| fits(name, f.as_bytes()))) {
                let flag = lossy(&replace_bytes(&form, &[DYN], b"..."));
                return Err(s(&format!(
                    "it starts another Sarina with {flag}, a flag that lets it do more than the access tier says. {OWNERS}"
                )));
            }
        }
    }
    let ladder = |w: &[u8]| base_name(w) == b"ladder.py" || w == b"ladder" && words.contains(&&b"-m"[..]);
    let after = if ladder(prog.as_bytes()) { Some(0) } else { words.iter().position(|w| ladder(w)) };
    if after.is_some_and(|i| words[i..].iter().any(|w| matches!(*w, b"apply" | b"lower"))) {
        return Err(s(&format!("it runs evals/ladder.py to change the access tier. {OWNERS}")));
    }
    Ok(())
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
