//! Not in Go (docs/RUST_PORT.md): what the bash tool refuses at every tier, `--unsafe` included and whatever was approved,
//! so that a run does not change what Sarina may do. [`check_access`] reads a command with the checker of the other two
//! guards and refuses
//!
//! - one that names Sarina's settings file `sarina.env` (it sets the access tier and holds the owner's keys), for reading
//!   too; that moves, replaces, copies or walks through its folder; or that names Heimdall's configuration;
//! - one that sets the tier's variable for another program, now or later: in its environment, a systemd unit of Sarina's,
//!   the session's environment, a crontab or a shell's start-up file;
//! - one that starts another Sarina with a flag that lets it do more, and the two commands of `evals/ladder.py` that
//!   write the tier.
//!
//! The place is judged, not the text: `grep -rn sarina.env docs/` and a commit message that holds the file's name pass.
//! What a variable holds is followed where the command line shows it, links are followed on disk, and a word that is put
//! together at run time and may be one of these places is refused.
//!
//! This is a guard-rail against a model's command, not a sandbox: a program written earlier and then run can still write
//! the file. Only a shell script in the workspace that the command runs is read, once each. The stronger form, a tier
//! kept where only root can write, is docs/ACCESS_LADDER.md's direction.

use std::os::unix::fs::MetadataExt;

use super::*;

/// The variables that say what a Sarina started with them may do: the tier, and the service's two switches.
const GRANTS: &[&str] = &["SARINA_ACCESS_TIER", "SARINA_SERVICE_PERMIT_SHELL", "SARINA_SERVICE_PERMIT_WRITE"];

/// The flags that let a Sarina started with them do more than the tier says.
const GRANT_FLAGS: &[&str] = &["allow-shell", "allow-write", "unsafe", "auto-approve", "permit-shell", "permit-write"];

/// How many texts a word or the words of one command may come to (a variable with several values, a brace expansion);
/// with more, the part counts as made at run time.
const MAX_FORMS: usize = 16;
const MAX_VALUES: usize = 64;
/// The longest path the kernel takes.
const MAX_PATH: usize = 4096;
const MAX_SCRIPT: u64 = 256 << 10;
const MAX_SCRIPTS: usize = 32;

/// Whether a bash command would change what Sarina may do, or read the file that says so. The bash tool refuses such a
/// command at every tier. `root` is the workspace, `owner` says whose files are meant. `alone`: [`check_destructive`] is
/// switched off (`--unsafe`), so an `rm -rf ~`, which it refuses with the better reason, is refused here.
pub fn check_access(command: &[u8], root: &[u8], owner: Owner, alone: bool) -> Verdict {
    let mut checker = Checker::new(root, false);
    checker.cdpath = contains(command, b"CDPATH");
    checker.access = Some(Rc::new(Access::new(owner, alone)));
    verdict(checker.checked(command))
}

/// A path as its parts, from the root. A part that is nothing but [`DYN`] stands for any number of parts.
type Parts = Vec<Vec<u8>>;

fn parts_of(path: &[u8]) -> Parts {
    path.split(|&c| c == b'/').filter(|p| !p.is_empty() && p != b".").map(<[u8]>::to_vec).collect()
}

fn unknown(part: &[u8]) -> bool {
    part.iter().all(|&c| c == DYN)
}

fn wild(part: &[u8]) -> bool {
    part.iter().any(|c| [DYN, b'*', b'?', b'['].contains(c))
}

/// How many bytes of a pattern are written out.
fn literal(part: &[u8]) -> usize {
    part.iter().filter(|c| ![DYN, b'*', b'?', b'['].contains(c)).count()
}

/// Whether a part of a path, a shell pattern perhaps, can be this name.
fn fits(part: &[u8], name: &[u8]) -> bool {
    if !wild(part) {
        return part == name;
    }
    // a pattern shows no hidden name; a run-time part can hold one
    if name.starts_with(b".") && matches!(part[0], b'*' | b'?' | b'[') {
        return false;
    }
    gopath::path_match(&replace_bytes(part, &[DYN], b"*"), name).unwrap_or(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `sarina.env`, with the copies `evals/ladder.py` keeps beside it
    Settings,
    /// Heimdall's own files: the owner's grants, its trust list, its settings
    Heimdall,
    /// Sarina's systemd units and their drop-ins
    Unit,
    /// what a login, a session or a shell reads before anything else runs
    Startup,
}

/// A protected place: names in a folder. A name is a file's beginning, and what a pattern is held against; without names
/// everything in the folder is meant.
struct Place {
    kind: Kind,
    dir: Parts,
    names: &'static [&'static str],
}

const SETTINGS: &[&str] = &["sarina.env", "sarina.env.before-ladder-1"];
const UNITS: &[&str] = &["sarina", "sarina-app-host.service", "sarina-app-host.service.d"];
const STARTUP: &[&str] = &[
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".pam_environment",
    ".xprofile",
    ".xinitrc",
    ".xsession",
];

/// Where a path leads, from the place's point of view.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    /// one of the names, or something under it
    Entry,
    Folder,
    /// a folder above it
    Above,
}

impl Place {
    /// What the path leads to here, and whether that is certain (no run-time part had to be guessed at).
    fn reach(&self, path: &[Vec<u8>]) -> Option<(Reach, bool)> {
        let n = self.dir.len();
        // ways[j]: the path so far can be the first j folders of the place; how surely, and how many of its last parts are
        // written out as the place's folders are
        let mut ways: Vec<Option<(bool, usize)>> = vec![None; n + 1];
        ways[0] = Some((true, 0));
        for part in path {
            if let (Some((sure, run)), Some(written)) = (ways[n], self.name(part)) {
                if sure && !unknown(part) || self.likely(run, written) {
                    return Some((Reach::Entry, sure && !part.contains(&DYN)));
                }
            }
            let mut next = vec![None; n + 1];
            for j in 0..=n {
                let Some((sure, run)) = ways[j] else { continue };
                if unknown(part) {
                    next[j] = next[j].max(Some((false, run)));
                    for k in &mut next[j + 1..] {
                        *k = (*k).max(Some((false, 0)));
                    }
                } else if j < n && fits(part, &self.dir[j]) {
                    let written = !wild(part) || literal(part) >= 4;
                    next[j + 1] = next[j + 1].max(Some((sure, if written { run + 1 } else { 0 })));
                }
            }
            if next.iter().all(Option::is_none) {
                return None;
            }
            ways = next;
        }
        match ways[n] {
            Some((sure, run)) if sure || self.folder_written(run) => Some((Reach::Folder, sure)),
            _ => ways.iter().any(|w| w.is_some_and(|(sure, _)| sure)).then_some((Reach::Above, true)),
        }
    }

    /// How much of a part that can be one of the names is written out.
    fn name(&self, part: &[u8]) -> Option<usize> {
        let is = |name: &&str| if wild(part) { fits(part, name.as_bytes()) } else { starts(part, name) };
        (self.names.is_empty() || self.names.iter().any(is)).then(|| literal(part))
    }

    fn folder_written(&self, run: usize) -> bool {
        run >= 2 || run == 1 && self.dir.last().is_some_and(|d| starts(d, "."))
    }

    /// Whether a path with a run-time part in it looks like this place: enough of it is written out.
    fn likely(&self, run: usize, written: usize) -> bool {
        match self.kind {
            Kind::Settings => self.folder_written(run) || written >= 8,
            Kind::Heimdall => self.folder_written(run),
            Kind::Unit => self.folder_written(run) && written >= 6,
            Kind::Startup => self.folder_written(run) || written >= 5,
        }
    }

    fn reason(&self, what: &str, reach: Reach, path: &[Vec<u8>], sure: bool) -> Vec<u8> {
        let mut shown = Vec::new();
        for part in path {
            if unknown(part) {
                shown = s("...");
            } else {
                shown.push(b'/');
                shown.extend(replace_bytes(part, &[DYN], b"..."));
            }
        }
        if shown.is_empty() {
            shown = s("/");
        }
        let (file, is) = match self.kind {
            Kind::Settings => {
                ("Sarina's settings file (sarina.env)", "Sarina's settings file, which holds the access tier and the owner's keys")
            }
            Kind::Heimdall => ("Heimdall's configuration", "part of Heimdall's configuration, which says what Sarina may do"),
            Kind::Unit => ("a systemd unit of Sarina's", "a systemd unit of Sarina's, where the access tier can be set"),
            Kind::Startup => ("a start-up file", "a start-up file, in a command that holds SARINA_ACCESS_TIER"),
        };
        let what = what.as_bytes();
        let (verb, end): (&[u8], String) = match reach {
            Reach::Entry if sure && path.iter().any(|p| wild(p)) => (b" names ", format!(", a pattern that fits {file}")),
            Reach::Entry if sure => (b" names ", format!(", {is}")),
            Reach::Entry => (b" names ", format!(", which is put together at run time and may be {file}, so it cannot be checked")),
            Reach::Folder if self.kind == Kind::Settings => {
                (b" uses ", format!(", the folder of {file}, as a whole; name the one file in it that is meant"))
            }
            Reach::Folder => (b" uses ", format!(", the folder of {file}")),
            Reach::Above => (b" reaches ", format!(", which holds {file}")),
        };
        cat(&[what, verb, &shown, end.as_bytes()])
    }
}

/// Whose files are protected, and what the command's shell starts with.
#[derive(Clone)]
pub struct Owner(Rc<Known>);

struct Known {
    homes: Vec<Vec<u8>>,
    places: Vec<Place>,
    /// the settings files that exist, by device and inode: a hard link has another name
    files: Vec<(u64, u64)>,
    env: HashMap<Vec<u8>, Vec<u8>>,
}

impl Owner {
    /// `env`: the environment the command's shell gets. `home`: the home of the account this program runs as (`""`: none),
    /// which counts beside the one in `env`.
    pub fn new(env: &[Vec<u8>], home: &[u8]) -> Owner {
        let env: HashMap<Vec<u8>, Vec<u8>> =
            env.iter().filter_map(|kv| kv.iter().position(|&c| c == b'=').map(|i| (kv[..i].to_vec(), kv[i + 1..].to_vec()))).collect();
        let set = |name: &str| env.get(name.as_bytes()).filter(|v| gopath::is_abs(v)).map(|v| gopath::clean(v));
        let mut homes: Vec<Vec<u8>> = set("HOME").into_iter().chain(Some(home.to_vec()).filter(|h| gopath::is_abs(h))).collect();
        homes.dedup();
        let mut configs: Vec<Vec<u8>> = homes.iter().map(|h| gopath::join(&[h, b".config"])).collect();
        configs.extend(set("XDG_CONFIG_HOME"));

        let mut places = Vec::new();
        let mut files = Vec::new();
        let links = Links::default();
        let mut add = |kind: Kind, dir: Vec<u8>, names: &'static [&'static str]| {
            if kind == Kind::Settings {
                let file = gopath::join(&[&dir, b"sarina.env"]);
                files.extend(std::fs::metadata(gopath::os_path(&file)).map(|m| (m.dev(), m.ino())));
            }
            let dir = parts_of(&dir);
            // by its name, and where it really is
            for dir in [links.follow(&dir), dir] {
                if !places.iter().any(|p: &Place| p.kind == kind && p.dir == dir) {
                    places.push(Place { kind, dir, names });
                }
            }
        };
        for h in &homes {
            add(Kind::Settings, gopath::join(&[h, b".sarina"]), SETTINGS);
        }
        for c in &configs {
            add(Kind::Settings, gopath::join(&[c, b"labyrinth"]), SETTINGS);
            add(Kind::Heimdall, gopath::join(&[c, b"heimdall"]), &[]);
            add(Kind::Unit, gopath::join(&[c, b"systemd/user"]), UNITS);
            for dir in ["environment.d", "systemd/user", "fish", "autostart", "uwsm"] {
                add(Kind::Startup, gopath::join(&[c, dir.as_bytes()]), &[]);
            }
        }
        add(Kind::Heimdall, s("/etc/heimdall"), &[]);
        for h in &homes {
            add(Kind::Unit, gopath::join(&[h, b".local/share/systemd/user"]), UNITS);
            add(Kind::Startup, h.clone(), STARTUP);
        }
        if let Some(run) = set("XDG_RUNTIME_DIR") {
            add(Kind::Unit, gopath::join(&[&run, b"systemd/user"]), UNITS);
        }
        Owner(Rc::new(Known { homes, places, files, env }))
    }
}

/// The links read so far: the file system is asked once for each path.
#[derive(Default)]
struct Links(RefCell<HashMap<Vec<u8>, Option<Vec<u8>>>>);

impl Links {
    fn read(&self, path: Vec<u8>) -> Option<Vec<u8>> {
        let read = |p: &Vec<u8>| std::fs::read_link(gopath::os_path(p)).ok().map(|t| t.into_os_string().into_encoded_bytes());
        self.0.borrow_mut().entry(path).or_insert_with_key(read).clone()
    }

    /// Where a path leads with its links followed as far as they can be read, a link to a file that does not exist yet
    /// included. From its first run-time part or pattern on, the path stays as it is written.
    fn follow(&self, path: &[Vec<u8>]) -> Parts {
        let mut todo: Parts = path.iter().rev().cloned().collect();
        let mut out = Parts::new();
        let (mut known, mut hops) = (true, 0);
        while let Some(part) = todo.pop() {
            if part == b".." {
                up(&mut out);
                continue;
            }
            known &= !wild(&part);
            out.push(part);
            if !known {
                continue;
            }
            // the folder a process is in: the shell's is not this program's
            if out.len() == 3 && out[0] == b"proc" && out[2] == b"cwd" {
                out = vec![vec![DYN]];
                known = false;
                continue;
            }
            let Some(to) = self.read(cat(&[b"/", &out.join(&b'/')])).filter(|_| hops < 40) else { continue };
            hops += 1;
            out.pop();
            if gopath::is_abs(&to) {
                out.clear();
            }
            todo.extend(parts_of(&to).into_iter().rev());
        }
        out
    }
}

/// `..`: the folder above, which a run-time part leaves unknown.
fn up(path: &mut Parts) {
    if !path.last().is_some_and(|p| unknown(p)) {
        path.pop();
    }
}

/// How a command uses a word that names a path. Each refuses what the one before it refuses.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Use {
    /// it lists a folder or reads a file it is given by name
    Look,
    /// it may change what it is given
    Change,
    /// it takes the whole tree under it, too
    Tree,
}

/// What the access guard knows beside what the checker does.
pub(super) struct Access {
    owner: Owner,
    /// the destructive check does not run beside this one
    alone: bool,
    /// the values the command line gives a variable, wherever it does
    vars: RefCell<HashMap<Vec<u8>, Vec<Vec<u8>>>>,
    links: Rc<Links>,
    /// the command line holds the name of a variable of [`GRANTS`]
    grants: Cell<bool>,
    /// the script files looked into so far
    read: Rc<RefCell<HashSet<Vec<u8>>>>,
    file: bool,
}

/// The variable of [`GRANTS`] a text names.
fn grant_in(text: &[u8]) -> Option<&'static str> {
    GRANTS.iter().copied().find(|g| contains(text, g.as_bytes()))
}

/// The variable of [`GRANTS`] a word sets or hands on: `NAME`, `NAME=value`, `NAME+=value`, `NAME[0]=value`.
fn grant_set(word: &[u8]) -> Option<&'static str> {
    GRANTS.iter().copied().find(|g| word.strip_prefix(g.as_bytes()).is_some_and(|rest| rest.first().is_none_or(|c| b"=+[".contains(c))))
}

fn sets(name: &str) -> Vec<u8> {
    s(&format!("it sets {name}, which decides what a Sarina started after it may do"))
}

/// NAME and the value of an assignment, and whether it adds to the value before it (`NAME+=value`).
fn assignment(w: &Word) -> Option<(Vec<u8>, Word, bool)> {
    let i = w.text.iter().position(|&c| c == b'=')?;
    let more = w.text[..i].ends_with(b"+");
    let name = w.text[..i - usize::from(more)].to_vec();
    if !name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') || name.is_empty() {
        return None;
    }
    let vars = w.vars.iter().filter(|(at, _)| *at > i).map(|(at, v)| (at - i - 1, v.clone())).collect();
    Some((name, Word { text: w.text[i + 1..].to_vec(), vars, ..w.clone() }, more))
}

/// The builtins that set the variables they are given by name.
fn declares(prog: &[u8]) -> bool {
    matches!(prog, b"export" | b"declare" | b"typeset" | b"local" | b"readonly")
}

impl Access {
    fn new(owner: Owner, alone: bool) -> Access {
        Access { owner, alone, vars: RefCell::default(), links: Rc::default(), grants: Cell::new(false), read: Rc::default(), file: false }
    }

    pub(super) fn in_file(&self) -> bool {
        self.file
    }

    /// Takes the variables a script sets from its commands. In which order they run is not known (a function, a loop), so
    /// a variable has every value it is given anywhere.
    pub(super) fn learn(&self, src: &[u8], cmds: &[Command]) {
        self.grants.set(self.grants.get() || grant_in(src).is_some());
        for cmd in cmds {
            if !cmd.loop_var.is_empty() {
                for words in self.expand(&cmd.words, &[]) {
                    self.give(&cmd.loop_var, words.into_iter().map(|w| w.text));
                }
            }
            let prog = cmd.words.first().map_or(&b""[..], |w| base_name(&w.text));
            let given: &[Word] = if declares(prog) || prog == b"env" { &cmd.words[1..] } else { &[] };
            for (name, value, more) in cmd.assigns.iter().chain(given).filter_map(assignment) {
                // no word splitting and no list: one value, which the quotes stand for here
                let values: Vec<Vec<u8>> =
                    self.expand(&[Word { quoted: true, ..value }], &[]).into_iter().flatten().map(|w| w.text).collect();
                if more {
                    let before = self.vars.borrow().get(&name).cloned().unwrap_or_else(|| vec![vec![DYN]]);
                    self.give(&name, before.iter().flat_map(|b| values.iter().map(|v| cat(&[b, v]))));
                }
                self.give(&name, values);
            }
        }
    }

    fn give(&self, name: &[u8], values: impl IntoIterator<Item = Vec<u8>>) {
        let mut vars = self.vars.borrow_mut();
        let known = vars.entry(name.to_vec()).or_default();
        for v in values {
            if known.contains(&v) {
                continue;
            }
            if known.len() >= MAX_VALUES || v.len() > MAX_PATH {
                if !known.contains(&vec![DYN]) {
                    known.push(vec![DYN]);
                }
                return;
            }
            known.push(v);
        }
    }

    /// What `$NAME` or `${...}` can come to; a [`DYN`] stands for what is not known. `folders`: where the shell may be.
    fn values(&self, expr: &[u8], folders: &[Option<Vec<u8>>], depth: usize) -> Vec<Vec<u8>> {
        let end = expr.iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'_').unwrap_or(expr.len());
        let (name, op) = expr.split_at(end);
        if name.is_empty() || depth > 4 {
            return vec![vec![DYN]];
        }
        let mut out: Vec<Vec<u8>> = match name {
            b"PWD" => folders.iter().map(|f| f.clone().unwrap_or_else(|| vec![DYN])).collect(),
            _ => self.owner.0.env.get(name).into_iter().chain(self.vars.borrow().get(name).into_iter().flatten()).cloned().collect(),
        };
        let op = op.strip_prefix(b":").unwrap_or(op);
        match op.first() {
            None => {}
            // ${x:-word}, ${x:=word}, ${x:+word}: the word, which is a shell word of its own
            Some(b'-' | b'=' | b'+') => {
                let word = shellparse::parse(&cat(&[b": ", &op[1..]])).ok().and_then(|c| c.into_iter().next_back());
                for words in word.map(|c| self.expand_at(&c.words, folders, depth + 1)).unwrap_or_default() {
                    out.push(joined(words.get(1..).unwrap_or_default(), b" "));
                }
            }
            // cut or rewritten (${x%/}, ${x/a/b}): it may still be as it was, and else it is not known
            Some(_) => out.push(vec![DYN]),
        }
        if out.is_empty() {
            out.push(vec![DYN]);
        }
        out
    }

    /// The forms a command's words can have, with the values of its variables put in; a value outside quotes becomes the
    /// words it holds. A variable has the same value everywhere in one form.
    fn expand(&self, words: &[Word], folders: &[Option<Vec<u8>>]) -> Vec<Vec<Word>> {
        self.expand_at(words, folders, 0)
    }

    fn expand_at(&self, words: &[Word], folders: &[Option<Vec<u8>>], depth: usize) -> Vec<Vec<Word>> {
        let mut forms: Vec<HashMap<&[u8], Vec<u8>>> = vec![HashMap::new()];
        // the longer the command, the fewer of its forms are looked at
        let size: usize = words.iter().map(|w| w.text.len() + 1).sum();
        let most = ((128 << 10) / (size + 1)).clamp(1, MAX_FORMS);
        for (_, expr) in words.iter().flat_map(|w| &w.vars) {
            if forms[0].contains_key(&expr[..]) {
                continue;
            }
            let mut values = self.values(expr, folders, depth);
            if forms.len() * values.len() > most {
                values = vec![vec![DYN]];
            }
            forms = forms
                .iter()
                .flat_map(|f| values.iter().map(|v| f.iter().map(|(k, v)| (*k, v.clone())).chain([(&expr[..], v.clone())]).collect()))
                .collect();
        }
        forms.iter().map(|form| words.iter().flat_map(|w| filled(w, form)).collect()).collect()
    }
}

/// A word with its variables' values put in, as the words it becomes.
fn filled(w: &Word, values: &HashMap<&[u8], Vec<u8>>) -> Vec<Word> {
    if w.vars.is_empty() {
        return vec![w.clone()];
    }
    let mut text = Vec::new();
    let mut from = 0;
    for (at, expr) in &w.vars {
        text.extend_from_slice(&w.text[from..*at]);
        text.extend_from_slice(values.get(&expr[..]).map_or(&[DYN], |v| v));
        from = at + 1;
    }
    text.extend_from_slice(&w.text[from..]);
    let made = |text: Vec<u8>| Word { text, vars: Vec::new(), ..w.clone() };
    if w.quoted || !text.iter().any(u8::is_ascii_whitespace) {
        return vec![made(text)];
    }
    text.split(u8::is_ascii_whitespace).filter(|t| !t.is_empty()).map(|t| made(t.to_vec())).collect()
}

/// What a word's braces (`{a,b}`) come to. With more than [`MAX_FORMS`], and for a range (`{1..3}`), a [`DYN`] stands there.
fn braces(text: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut todo = vec![text.to_vec()];
    let mut steps = 0;
    while let Some(t) = todo.pop() {
        let Some((open, commas, close)) = brace(&t) else {
            out.push(t);
            continue;
        };
        steps += 1;
        if steps > MAX_FORMS || commas.is_empty() {
            let last = if commas.is_empty() { close } else { t.iter().rposition(|&c| c == b'}').unwrap_or(close) };
            todo.push(cat(&[&t[..open], &[DYN], &t[last + 1..]]));
            continue;
        }
        let mut from = open + 1;
        for at in commas.into_iter().chain([close]) {
            todo.push(cat(&[&t[..open], &t[from..at], &t[close + 1..]]));
            from = at + 1;
        }
    }
    out
}

/// The first brace expansion of a word: where it opens, its commas, and where it closes.
fn brace(t: &[u8]) -> Option<(usize, Vec<usize>, usize)> {
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut found: Option<(usize, Vec<usize>, usize)> = None;
    for (i, c) in t.iter().enumerate() {
        match c {
            b'{' => open.push((i, Vec::new())),
            b',' => {
                if let Some((_, commas)) = open.last_mut() {
                    commas.push(i);
                }
            }
            b'}' => {
                if let Some((at, commas)) = open.pop() {
                    let expands = !commas.is_empty() || contains(&t[at..i], b"..");
                    if expands && found.as_ref().is_none_or(|(f, ..)| at < *f) {
                        found = Some((at, commas, i));
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// The texts in a word that can be a path of their own: the word, an option's value (`-o/path`, `--file=path`), and what
/// stands between `=`, `:` and `,` (`of=path`, `path:/mount`, `F=path`).
fn texts_in(word: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![word];
    if word.starts_with(b"-") {
        out.extend(word.get(2..));
        out.extend(word.iter().position(|&c| c == b'/').map(|i| &word[i..]));
    }
    let mut from = 0;
    for i in (0..word.len()).filter(|&i| b"=:,".contains(&word[i])).take(MAX_FORMS) {
        out.push(&word[from..i]);
        out.push(&word[i + 1..]);
        from = i + 1;
    }
    out
}

impl Checker {
    /// The paths a word can name: every folder the shell may be in, every form of its braces, as written and with its
    /// links followed. `whole`: only the word as a whole.
    fn paths(&self, a: &Access, word: &[u8], whole: bool) -> Vec<Parts> {
        // no path of the kernel's, and no text that only holds one
        if word.is_empty() || word.len() > MAX_PATH || word.contains(&b'\n') {
            return Vec::new();
        }
        let homes = &a.owner.0.homes;
        let folders = self.place.borrow().judged();
        let mut out: Vec<Parts> = Vec::new();
        for form in braces(word) {
            for text in if whole { vec![&form[..]] } else { texts_in(&form) } {
                let text = text.strip_prefix(b"@").or(text.strip_prefix(b"<")).unwrap_or(text);
                let mut parts = parts_of(text);
                if text.is_empty() {
                    continue;
                }
                let mut starts_at: Vec<Parts> = Vec::new();
                if gopath::is_abs(text) {
                    starts_at.push(Parts::new());
                } else if text[0] == b'~' {
                    let user = parts.remove(0);
                    match &user[1..] {
                        b"+" => starts_at.extend(folders.iter().map(folder_parts)),
                        b"-" => starts_at.push(vec![vec![DYN]]),
                        name => {
                            starts_at.extend(homes.iter().filter(|h| name.is_empty() || gopath::base(h) == name).map(|h| parts_of(h)));
                        }
                    }
                } else {
                    starts_at.extend(folders.iter().map(folder_parts));
                    if text[0] == DYN {
                        // it can begin anywhere
                        starts_at.push(vec![vec![DYN]]);
                    }
                }
                for start in starts_at {
                    let path = [start, parts.clone()].concat();
                    let real = a.links.follow(&path);
                    let mut written = Parts::new();
                    for part in path {
                        if part == b".." {
                            up(&mut written);
                        } else {
                            written.push(part);
                        }
                    }
                    if real != written {
                        out.push(real);
                    }
                    out.push(written);
                }
            }
        }
        out
    }

    /// The refusal of a word that names a protected place, for a command (`what`) that uses it in this way.
    fn named(&self, a: &Access, what: &str, word: &[u8], how: Use, whole: bool) -> Vec<u8> {
        for path in self.paths(a, word, whole) {
            for place in &a.owner.0.places {
                let Some((reach, sure)) = place.reach(&path) else { continue };
                let refused = match (place.kind, reach) {
                    (Kind::Settings | Kind::Heimdall, Reach::Entry) => true,
                    (Kind::Settings | Kind::Heimdall, Reach::Folder) => how >= Use::Change,
                    (Kind::Settings | Kind::Heimdall, Reach::Above) => how >= Use::Tree,
                    (Kind::Unit, Reach::Entry) => how >= Use::Change,
                    (Kind::Startup, Reach::Entry) => how >= Use::Change && a.grants.get(),
                    _ => false,
                };
                if refused {
                    return place.reason(what, reach, &path, sure);
                }
            }
            if !a.owner.0.files.is_empty() && !path.iter().any(|p| wild(p)) {
                let file = cat(&[b"/", &path.join(&b'/')]);
                if std::fs::metadata(gopath::os_path(&file)).is_ok_and(|m| a.owner.0.files.contains(&(m.dev(), m.ino()))) {
                    return cat(&[what.as_bytes(), b" names ", &file, b", another name of Sarina's settings file (sarina.env)"]);
                }
            }
        }
        Vec::new()
    }

    fn all_named(&self, a: &Access, what: &str, words: &[Word], how: Use) -> Vec<u8> {
        words.iter().map(|w| self.named(a, what, &w.text, how, false)).find(|why| !why.is_empty()).unwrap_or_default()
    }

    /// Whether the shell may be in the folder of the settings file.
    fn in_settings(&self, a: &Access) -> bool {
        self.paths(a, b".", true).iter().any(|path| {
            a.owner.0.places.iter().any(|p| p.kind == Kind::Settings && p.reach(path).is_some_and(|(reach, _)| reach == Reach::Folder))
        })
    }

    /// command() for [`check_access`], with what the command prints.
    pub(super) fn access_command(&self, a: &Access, cmd: &Command, piped: &Texts) -> (Vec<u8>, Texts) {
        let refuse = |why: Vec<u8>| (why, no_text());
        let folders = self.place.borrow().judged();
        let every_word = || cmd.assigns.iter().chain(&cmd.words).chain(cmd.redirects.iter().map(|r| &r.target));
        // ${NAME:=value} sets it, wherever it stands
        let given = |expr: &[u8]| {
            let set = |g: &&str| expr.strip_prefix(g.as_bytes()).is_some_and(|op| starts(op, ":=") || starts(op, "="));
            GRANTS.iter().copied().find(set)
        };
        let set = grant_set(&cmd.loop_var)
            .or_else(|| cmd.assigns.iter().find_map(|w| grant_set(&w.text)))
            .or_else(|| every_word().flat_map(|w| &w.vars).find_map(|(_, expr)| given(expr)));
        if let Some(name) = set {
            return refuse(sets(name));
        }
        for form in cmd.assigns.iter().flat_map(|w| a.expand(std::slice::from_ref(w), &folders)) {
            let why = self.all_named(a, "an assignment", &form, Use::Look);
            if !why.is_empty() {
                return refuse(why);
            }
        }
        let forms = a.expand(&cmd.words, &folders);
        // its name may only come together from the values
        a.grants.set(a.grants.get() || forms.iter().flatten().any(|w| grant_in(&w.text).is_some()));
        let mut fed: Vec<Vec<u8>> = piped.to_vec();
        for r in &cmd.redirects {
            for form in a.expand(std::slice::from_ref(&r.target), &folders) {
                let text = joined(&form, b" ");
                let why = self.named(a, "a redirection", &text, if r.writes() { Use::Change } else { Use::Look }, true);
                if !why.is_empty() {
                    return refuse(why);
                }
                if r.op == "<<<" {
                    fed.push(text);
                }
            }
        }
        let fed = Rc::new(fed);
        let stdin = Stdin { heredocs: &cmd.heredocs, fed: &fed, proc_sub: cmd.redirects.iter().any(|r| r.op == "<" && r.target.proc_sub) };
        let mut prints: Vec<Vec<u8>> = Vec::new();
        for words in &forms {
            if cmd.data {
                let why = self.all_named(a, "a loop", words, Use::Look);
                if !why.is_empty() {
                    return refuse(why);
                }
                continue;
            }
            let (why, _) = self.words(words, stdin, 0);
            if !why.is_empty() {
                return refuse(why);
            }
            let made = Command { words: words.clone(), heredocs: cmd.heredocs.clone(), ..Command::default() };
            prints.extend(printed_text(&made, &fed).iter().cloned());
        }
        if forms.len() > 1 {
            // which folder a `cd` with several values led to is not certain
            let mut place = self.place.borrow_mut();
            place.changed = place.changed.take().map(|_| None);
        }
        (Vec::new(), Rc::new(prints))
    }

    /// words() for [`check_access`]: what a program does with the words it is given.
    pub(super) fn access_words(&self, a: &Access, ws: &[Word], stdin: Stdin, depth: usize) -> Vec<u8> {
        let lower = to_lower_bytes(base_name(&ws[0].text));
        let prog = lower.strip_suffix(".exe").unwrap_or(&lower);
        let args = &ws[1..];
        if let Some(name) = grant_set(&ws[0].text) {
            return sets(name);
        }
        // the parser reads `F=(a b)` as a command in a subshell: its first word is no program
        let why = self.named(a, "the command", &ws[0].text, Use::Look, true);
        if !why.is_empty() {
            return why;
        }

        if let Some(spec) = wrapper(prog) {
            // its own options and assignments; the command it runs is judged as what it is
            let unwrapped = unwrap(prog, &spec, args);
            let judged_later = !unwrapped.unsure && !matches!(prog, "script" | "parallel");
            let own = &args[..args.len() - if judged_later { unwrapped.rest.len() } else { 0 }];
            if let Some(name) = own.iter().filter(|w| w.text.contains(&b'=')).find_map(|w| grant_set(&w.text)) {
                return sets(name);
            }
            let why = self.all_named(a, prog, own, Use::Change);
            if !why.is_empty() || unwrapped.unsure {
                return why;
            }
            return self.wrapped(prog, &spec, args, stdin, depth).0;
        }

        let why = more_access(prog, args);
        if !why.is_empty() {
            return why;
        }
        let names_as = |how: Use| self.all_named(a, prog, args, how);
        let ready = match prog {
            // texts, not paths: only a word that is the file and nothing else counts
            "echo" | "printf" => {
                if let Some(into) = args.get(1).filter(|_| args[0].text == b"-v") {
                    if let Some(name) = grant_set(&into.text) {
                        return sets(name);
                    }
                    let text = printf_text(&args[2..]);
                    a.give(&into.text, [unescape(&text, false), text]);
                }
                args.iter().map(|w| self.named(a, prog, &w.text, Use::Look, true)).find(|why| !why.is_empty()).unwrap_or_default()
            }
            "cd" | "pushd" => {
                let why = names_as(Use::Look);
                if why.is_empty() {
                    self.enter(a, prog, args);
                }
                why
            }
            "eval" => return self.nested(&joined(args, b" "), true, &stdin.all()),
            "trap" => match args.iter().find(|w| !starts(&w.text, "-")) {
                Some(w) => return self.nested(&w.text, true, &no_text()),
                None => Vec::new(),
            },
            "alias" => {
                let values = args.iter().filter_map(|w| w.text.iter().position(|&c| c == b'=').map(|i| &w.text[i + 1..]));
                return values.map(|v| self.nested(v, true, &no_text())).find(|why| !why.is_empty()).unwrap_or_default();
            }
            _ if declares(prog.as_bytes()) || matches!(prog, "read" | "mapfile" | "readarray" | "getopts" | "let") => {
                if let Some(name) = args.iter().find_map(|w| grant_set(&w.text)).filter(|_| !has_flag(args, b'p', &[]) || prog == "read") {
                    return sets(name);
                }
                if prog == "read" {
                    for name in args.iter().filter(|w| !starts(&w.text, "-")) {
                        // a field of the line, or the whole of it
                        a.give(
                            &name.text,
                            stdin.texts().flat_map(|t| t.split(u8::is_ascii_whitespace).chain([t.trim_ascii()]).map(<[u8]>::to_vec)),
                        );
                        a.give(&name.text, [vec![DYN]]);
                    }
                }
                names_as(Use::Look)
            }
            "source" | "." => {
                let why = names_as(Use::Change);
                if why.is_empty() {
                    return self.sourced(args, stdin);
                }
                why
            }
            "find" => return self.access_find(a, args, depth),
            "git" => self.access_git(a, args),
            "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag" | "ack" => self.access_grep(a, prog, args),
            "cp" | "mv" | "ln" | "install" | "rsync" | "scp" => self.placed(a, prog, args),
            "rm" | "rmdir" | "unlink" | "shred" if !a.alone => names_as(Use::Change),
            "rm" | "rmdir" | "unlink" | "shred" | "trash" | "trash-put" | "zip" | "7z" => names_as(Use::Tree),
            "tar" | "bsdtar" => {
                // the folder it works in is named, not taken
                let folder = |i: usize| i > 0 && matches!(args[i - 1].text.as_slice(), b"-C" | b"--directory");
                let how = |i: usize| if folder(i) || starts(&args[i].text, "--directory=") { Use::Change } else { Use::Tree };
                (0..args.len()).map(|i| self.named(a, prog, &args[i].text, how(i), false)).find(|why| !why.is_empty()).unwrap_or_default()
            }
            "sed" if !has_flag(args, b'i', &["--in-place"]) => names_as(Use::Look),
            _ if LOOKS.contains(&prog) => names_as(Use::Look),
            "systemctl" => match self.access_systemctl(args) {
                why if why.is_empty() => names_as(Use::Change),
                why => why,
            },
            _ => names_as(Use::Change),
        };
        if !ready.is_empty() {
            return ready;
        }

        // what hands a variable on to programs started later
        if matches!(
            prog,
            "systemctl"
                | "systemd-run"
                | "dbus-update-activation-environment"
                | "busctl"
                | "gdbus"
                | "dbus-send"
                | "tmux"
                | "screen"
                | "crontab"
        ) {
            if let Some(name) = args.iter().map(|w| &w.text).chain(stdin.texts()).find_map(|t| grant_in(t)) {
                return sets(name);
            }
            // this run's whole environment, with the tier it runs at, handed to the session
            let whole = match prog {
                "systemctl" => args.last().is_some_and(|w| w.text == b"import-environment"),
                _ => args.iter().any(|w| w.text == b"--all") && prog == "dbus-update-activation-environment",
            };
            if whole && a.owner.0.env.contains_key(GRANTS[0].as_bytes()) {
                return sets(GRANTS[0]);
            }
        }
        if is_shell(prog) {
            return self.shell(args, stdin, Member::default()).0;
        }
        let code = match prog {
            "sed" => Some(joined(args, b" ")),
            // an editor's commands (-c), and those it reads
            "vi" | "vim" | "nvim" | "view" | "ex" | "ed" | "emacs" | "nano" | "crontab" => {
                let texts = args.iter().map(|w| &w.text).chain(stdin.texts());
                Some(texts.fold(Vec::new(), |all, t| cat(&[&all, b"\n", t])))
            }
            _ if prog.ends_with("awk") || self.interpreter(prog, args, Stdin::none(&no_text())).is_some() => {
                match self.inline_code(prog, args, stdin) {
                    Some(code) => Some(code),
                    None => return s(TOO_MUCH),
                }
            }
            _ => None,
        };
        if let Some(code) = code {
            return self.access_code(a, prog, &code);
        }
        if matches!(prog, "at" | "batch") {
            return stdin.texts().map(|t| self.nested(t, false, &no_text())).find(|why| !why.is_empty()).unwrap_or_default();
        }
        // a program that starts another one (systemd-run, tmux, a terminal): a shell among its words, or a command line
        // that is one of them
        if !LOOKS.contains(&prog) {
            if let Some(i) = args.iter().position(|w| is_shell(&lossy(base_name(&w.text)))) {
                return self.words(&args[i..], stdin, depth + 1).0;
            }
        }
        if matches!(prog, "systemd-run" | "tmux" | "screen") {
            for line in args.iter().filter(|w| w.text.contains(&b' ') && shellparse::parse(&w.text).is_ok()) {
                let why = self.nested(&line.text, false, &no_text());
                if !why.is_empty() {
                    return why;
                }
            }
        }
        if ws[0].text.contains(&b'/') {
            return self.script_file(&ws[0].text, false);
        }
        Vec::new()
    }

    /// `cd` and `pushd`, with the home folder written out for the checker, which follows no `~`.
    fn enter(&self, a: &Access, prog: &str, args: &[Word]) {
        let homes = &a.owner.0.homes;
        let target = args.iter().position(|w| !starts(&w.text, "-"));
        let rest = match target.map(|i| args[i].text.as_slice()) {
            None if prog == "cd" && args.iter().all(|w| w.text != b"-") => &b""[..],
            Some(t) if t == b"~" || t.starts_with(b"~/") => &t[1..],
            _ => return self.change_folder(prog, args),
        };
        if homes.is_empty() {
            return self.change_folder(prog, args);
        }
        for home in homes {
            let mut args = args.to_vec();
            let to = Word { text: cat(&[home, rest]), ..Word::default() };
            match target {
                Some(i) => args[i] = to,
                None => args.push(to),
            }
            self.change_folder(prog, &args);
        }
    }

    /// `cp`, `mv`, `ln`, `install`, `rsync` and `scp`: their operands, and where the sources come to lie in a folder that holds a
    /// protected one.
    fn placed(&self, a: &Access, prog: &str, args: &[Word]) -> Vec<u8> {
        let why = self.all_named(a, prog, args, Use::Change);
        if !why.is_empty() {
            return why;
        }
        let into = args.iter().enumerate().find_map(|(i, w)| match w.text.as_slice() {
            b"-t" | b"--target-directory" => args.get(i + 1).map(|w| w.text.clone()),
            t => t.strip_prefix(b"--target-directory=").map(<[u8]>::to_vec),
        });
        let mut from: Vec<&[u8]> = args.iter().map(|w| w.text.as_slice()).filter(|t| !starts(t, "-")).collect();
        let named_last = into.is_none();
        let Some(to) = into.or_else(|| (from.len() > 1).then(|| from.pop().unwrap_or_default().to_vec())) else {
            // `ln -s TARGET`: the link comes to lie here
            return if prog == "ln" { self.all_named(a, prog, args, Use::Tree) } else { Vec::new() };
        };
        // it takes, or leads to, everything under its sources
        let tree = matches!(prog, "mv" | "ln")
            || has_flag(args, b'r', &["--recursive"])
            || has_flag(args, b'R', &["--archive"])
            || has_flag(args, b'a', &[]);
        let same = named_last && has_flag(args, b'T', &["--no-target-directory"]);
        for source in from {
            if tree {
                let mut why = self.named(a, prog, source, Use::Tree, true);
                if prog == "ln" && why.is_empty() && source.first().is_some_and(|c| ![b'/', b'~', DYN].contains(c)) {
                    // a link's relative target counts from the link's own folder
                    let from = [gopath::dir(&to), to.clone()].map(|dir| self.named(a, prog, &cat(&[&dir, b"/", source]), Use::Tree, true));
                    why = from.into_iter().find(|why| !why.is_empty()).unwrap_or_default();
                }
                if !why.is_empty() {
                    return why;
                }
            }
            let name = gopath::base(source);
            let merged = same || source.ends_with(b"/.") || prog == "rsync" && source.ends_with(b"/");
            if !merged && literal(&name) == 0 {
                continue;
            }
            let lands = if merged { to.clone() } else { cat(&[&to, b"/", &name]) };
            let why = self.named(a, prog, &lands, if tree { Use::Tree } else { Use::Change }, true);
            if !why.is_empty() {
                return why;
            }
        }
        Vec::new()
    }

    /// `find`: its words, what it would find, and what it does with that.
    fn access_find(&self, a: &Access, args: &[Word], depth: usize) -> Vec<u8> {
        let tests =
            args.iter().position(|w| starts(&w.text, "-") && !matches!(w.text.as_slice(), b"-L" | b"-H" | b"-P")).unwrap_or(args.len());
        let starts_at = if tests == 0 { vec![s(".")] } else { args[..tests].iter().map(|w| w.text.clone()).collect() };
        // the names it is limited to, and what it does
        let (mut limited, mut found, mut missed, mut acts) = (false, false, false, false);
        let any = args.iter().any(|w| matches!(w.text.as_slice(), b"-o" | b"-or"));
        let mut i = tests;
        while i < args.len() {
            let not = i > 0 && matches!(args[i - 1].text.as_slice(), b"!" | b"-not");
            match args[i].text.as_slice() {
                b"-name" | b"-iname" | b"-path" | b"-ipath" | b"-wholename" if !not => {
                    limited = true;
                    i += 1;
                    let pattern = args.get(i).map(|w| to_lower_bytes(base_name(&w.text)).into_bytes()).unwrap_or_default();
                    let fit = SETTINGS.iter().any(|name| fits(&pattern, name.as_bytes()));
                    found |= fit;
                    missed |= !fit;
                }
                b"-delete" => acts = true,
                b"-exec" | b"-execdir" | b"-ok" | b"-okdir" => {
                    let end = args[i + 1..].iter().position(|w| w.text == b";" || w.text == b"+").map_or(args.len(), |n| i + 1 + n);
                    let made: Vec<Word> =
                        args[i + 1..end].iter().map(|w| Word { text: replace_bytes(&w.text, b"{}", &[DYN]), ..w.clone() }).collect();
                    let (why, _) = self.words(&made, Stdin::none(&no_text()), depth + 1);
                    if !why.is_empty() {
                        return why;
                    }
                    acts |= made.first().is_some_and(|w| !LOOKS.contains(&&lossy(base_name(&w.text))[..]) && !w.text.ends_with(b"grep"));
                    i = end;
                }
                _ => {
                    let why = self.named(a, "find", &args[i].text, Use::Look, false);
                    if !why.is_empty() {
                        return why;
                    }
                }
            }
            i += 1;
        }
        let finds = if limited { found && (any || !missed) } else { acts || a.grants.get() };
        let how = if finds { Use::Tree } else { Use::Look };
        for start in &starts_at {
            let why = self.named(a, "find", start, how, true);
            if !why.is_empty() {
                return why;
            }
            // every file of the folder itself, read
            let reads = !limited && args[tests..].iter().any(|w| starts(&w.text, "-exec") || starts(&w.text, "-ok"));
            let why = if reads { self.named(a, "find", start, Use::Change, true) } else { Vec::new() };
            if !why.is_empty() {
                return why;
            }
        }
        Vec::new()
    }

    /// `git`: its words without the texts it is given (a message, a pattern to look for).
    fn access_git(&self, a: &Access, args: &[Word]) -> Vec<u8> {
        if let Some(i) = args.iter().position(|w| w.text == b"grep") {
            let why = self.all_named(a, "git", &args[..i], Use::Change);
            return if why.is_empty() { self.access_grep(a, "git grep", &args[i + 1..]) } else { why };
        }
        let mut text = false;
        for w in args {
            let t = &w.text;
            let is_text =
                std::mem::take(&mut text) || ["--message=", "--grep=", "-S", "-G"].iter().any(|o| starts(t, o) && t.len() > o.len());
            if is_text {
                continue;
            }
            text =
                matches!(t.as_slice(), b"--message" | b"--grep" | b"-S" | b"-G") || starts(t, "-") && !starts(t, "--") && t.ends_with(b"m");
            let why = self.named(a, "git", t, Use::Change, false);
            if !why.is_empty() {
                return why;
            }
        }
        Vec::new()
    }

    /// `grep` and its kind: the files, not the pattern.
    fn access_grep(&self, a: &Access, prog: &str, args: &[Word]) -> Vec<u8> {
        // the options that take a value, and whether it goes through folders by itself
        let (valued, mut deep): (&[u8], bool) =
            if matches!(prog, "rg" | "ag" | "ack") { (b"ABCMTdgjmrt", true) } else { (b"ABCDdm", false) };
        let mut files: Vec<&[u8]> = Vec::new();
        let (mut given, mut only_files) = (false, false);
        let mut i = 0;
        while i < args.len() {
            let t = args[i].text.as_slice();
            i += 1;
            if only_files || !starts(t, "-") || t == b"-" {
                files.push(t);
            } else if t == b"--" {
                only_files = true;
            } else if starts(t, "--") {
                deep |= matches!(t, b"--recursive" | b"--dereference-recursive" | b"--directories=recurse");
                let (name, value) = t.iter().position(|&c| c == b'=').map_or((t, None), |j| (&t[..j], Some(&t[j + 1..])));
                if matches!(name, b"--regexp" | b"--file") {
                    given = true;
                    let from = value.or_else(|| args.get(i).map(|w| w.text.as_slice()));
                    files.extend(from.filter(|_| name == b"--file"));
                    i += usize::from(value.is_none());
                }
            } else {
                for (j, c) in t.iter().enumerate().skip(1) {
                    let takes = matches!(c, b'e' | b'f') || valued.contains(c);
                    deep |= !takes && matches!(c, b'r' | b'R');
                    if takes {
                        let value = if j + 1 < t.len() { Some(&t[j + 1..]) } else { args.get(i).map(|w| w.text.as_slice()) };
                        i += usize::from(j + 1 == t.len());
                        files.extend(value.filter(|_| *c == b'f'));
                        given |= matches!(c, b'e' | b'f');
                        break;
                    }
                }
            }
        }
        if !given && !files.is_empty() {
            files.remove(0);
        }
        if files.is_empty() && deep {
            files.push(b".");
        }
        // a search from a folder above finds the file when the command is about the tier
        let how = match deep {
            true if a.grants.get() => Use::Tree,
            true => Use::Change,
            false => Use::Look,
        };
        files.iter().map(|f| self.named(a, prog, f, how, true)).find(|why| !why.is_empty()).unwrap_or_default()
    }

    /// `systemctl`: a unit of Sarina's changed by name.
    fn access_systemctl(&self, args: &[Word]) -> Vec<u8> {
        let mut words = args.iter().map(|w| w.text.as_slice()).filter(|t| !starts(t, "-"));
        let verb = words.next().unwrap_or_default();
        let sarinas = |t: &&[u8]| starts(base_name(t), "sarina");
        match verb {
            b"edit" | b"set-property" if words.clone().any(|t| sarinas(&t)) => {}
            b"link" | b"enable" | b"reenable" if words.clone().any(|t| t.contains(&b'/') && sarinas(&t)) => {}
            _ => return Vec::new(),
        }
        s(&format!("systemctl {} changes a systemd unit of Sarina's, where the access tier can be set", lossy(verb)))
    }

    /// Code an interpreter or an editor is given: it names the settings file as the home folder has it, or it names the
    /// tier's variable and starts a program.
    fn access_code(&self, a: &Access, prog: &str, code: &[u8]) -> Vec<u8> {
        /// What code asks for the home folder with, or starts a program with.
        static HOME_OR_RUN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"expanduser|homedir|environ([^a-z]|$)|getenv|process\.env|\$ENV|ENV\[|ENVIRON|Path\.home|expand_path|subprocess|child_process|(^|[^a-zA-Z0-9_])(system|popen|(exec|spawn)[a-zA-Z]*)[\t\n ]*[("'\[]|`"#,
            )
            .expect("regex")
        });
        for place in a.owner.0.places.iter().filter(|p| matches!(p.kind, Kind::Settings | Kind::Heimdall) && p.dir[0] != b"etc") {
            let dir = cat(&[b"/", &place.dir.join(&b'/'), b"/", place.names.first().unwrap_or(&"").as_bytes()]);
            if contains(code, &dir) {
                return place.reason(&format!("{prog} code"), Reach::Entry, &parts_of(&dir), true);
            }
        }
        let runs = || HOME_OR_RUN.is_match(&lossy(code));
        // an editor and a crontab's shell read ~ themselves
        let shell_like = matches!(prog, "vi" | "vim" | "nvim" | "view" | "ex" | "ed" | "emacs" | "nano" | "crontab");
        let file = contains(code, b"sarina.env");
        if file && ((contains(code, b"labyrinth") || contains(code, b".sarina")) && (shell_like || runs()) || self.in_settings(a)) {
            return s(&format!("{prog} code names Sarina's settings file (sarina.env), which holds the access tier and the owner's keys"));
        }
        let flag = || GRANT_FLAGS.iter().copied().find(|f| contains(code, format!("-{f}").as_bytes()));
        if let Some(name) = grant_in(code).or_else(|| flag().filter(|_| contains(code, b"sarina"))).filter(|_| runs()) {
            return s(&format!("{prog} code names {name}, which decides what a Sarina started with it may do"));
        }
        if (contains(code, b"import ladder") || contains(code, b"from ladder"))
            && (contains(code, b"set_env_tier") || contains(code, b"main("))
        {
            return s("it runs evals/ladder.py to change the access tier");
        }
        Vec::new()
    }

    /// The text of a shell script in the workspace that the command runs, checked like a command of its own: each file
    /// once, as far as it can be read. `same_shell`: it is sourced.
    pub(super) fn script_file(&self, name: &[u8], same_shell: bool) -> Vec<u8> {
        let Some(a) = &self.access else { return Vec::new() };
        for path in self.paths(a, name, true) {
            if path.iter().any(|p| wild(p)) {
                continue;
            }
            let file = cat(&[b"/", &path.join(&b'/')]);
            if self.outside_root(&file) || a.read.borrow().len() >= MAX_SCRIPTS || !a.read.borrow_mut().insert(file.clone()) {
                continue;
            }
            let at = gopath::os_path(&file);
            if !std::fs::metadata(at).is_ok_and(|m| m.is_file() && m.len() <= MAX_SCRIPT) {
                continue;
            }
            let Ok(text) = std::fs::read(at) else { continue };
            // another interpreter's script is not a shell's
            let first = text.split(|&c| c == b'\n').next().unwrap_or_default();
            let shell = |t: &[u8]| t.split(|c| c.is_ascii_whitespace() || *c == b'/').any(|w| is_shell(&lossy(w)));
            if text.contains(&0) || first.starts_with(b"#!") && !shell(first) {
                continue;
            }
            let mut sub = self.inner(&no_text());
            sub.left = Rc::new(Cell::new(MAX_CHECKED));
            sub.access = Some(Rc::new(Access {
                owner: a.owner.clone(),
                alone: a.alone,
                vars: a.vars.clone(),
                links: Rc::clone(&a.links),
                grants: Cell::new(a.grants.get()),
                read: Rc::clone(&a.read),
                file: true,
            }));
            let why = sub.script(&text);
            if !why.is_empty() && sub.left.get() > 0 {
                return cat(&[b"in ", name, b", ", &why]);
            }
            if same_shell {
                self.place.borrow_mut().changed.get_or_insert(None);
            }
        }
        Vec::new()
    }
}

/// Programs that only look at what they are given by name, and go into no folder to read what is there.
const LOOKS: &[&str] = &[
    "ls", "stat", "du", "tree", "test", "[", "[[", "realpath", "readlink", "basename", "dirname", "file", "mkdir", "cat", "bat", "head",
    "tail", "wc", "less", "more", "echo", "printf", "cd", "pushd", "printenv", "unset",
];

/// Another Sarina started with a flag that lets it do more, and `evals/ladder.py` told to write the tier.
fn more_access(prog: &str, args: &[Word]) -> Vec<u8> {
    if LOOKS.contains(&prog) || prog.ends_with("grep") || matches!(prog, "git" | "rg" | "ag" | "ack" | "sed" | "man" | "find") {
        return Vec::new();
    }
    let words: Vec<&[u8]> = std::iter::once(prog.as_bytes()).chain(args.iter().map(|w| w.text.as_slice())).collect();
    let after = |is: &dyn Fn(&[u8]) -> bool| words.iter().position(|w| is(base_name(w))).map(|i| &words[i + 1..]);
    let voice = |w: &[u8]| matches!(w, b"labyrinth-ask-sarina" | b"sarina-voice");
    if let Some(rest) = after(&|w| matches!(w, b"sarina" | b"sarina-rs" | b"sarina-gui" | b"sarina-service") || voice(w)) {
        for w in rest.iter().filter(|w| w.starts_with(b"-")) {
            let flag = w.strip_prefix(b"--").unwrap_or(&w[1..]);
            let flag = flag.split(|&c| c == b'=').next().unwrap_or_default();
            let grants = |f: &&str| fits(flag, f.as_bytes()) && literal(flag) >= 4;
            if GRANT_FLAGS.iter().any(grants) || ["shell", "write"].iter().any(grants) && after(&voice).is_some() {
                return cat(&[b"it starts another Sarina with ", w, b", a flag that lets it do more than the access tier says"]);
            }
        }
    }
    let ladder = after(&|w| w == b"ladder.py" || w == b"ladder" && args.iter().any(|a| a.text == b"-m"));
    if ladder.is_some_and(|rest| rest.iter().any(|w| matches!(*w, b"apply" | b"lower"))) {
        return s("it runs evals/ladder.py to change the access tier");
    }
    Vec::new()
}

fn folder_parts(dir: &Option<Vec<u8>>) -> Parts {
    dir.as_ref().map_or_else(|| vec![vec![DYN]], |d| parts_of(d))
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
