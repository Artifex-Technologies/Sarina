//! Not in Go (docs/ACCESS_LADDER.md): what a Sarina started later may do is said by files her own account can write. Nothing
//! that runs in this account can keep another program of it from writing them; what holds a tier is a file only root can
//! write (Heimdall's grant gate). This notices what a tool call did to them, undoes it and tells the owner.
//!
//! Every tool call stands between two looks ([`TierWatch`], in `Registry::run`), and a background command from its start
//! to its end. There is one picture of "before" for all that run at a time. It is taken when nothing runs, so a second
//! command never takes for old what a first one has raised.
//!
//! The rule is about lines, not about what they come to: a new line that names one of the variables is a raise, whatever
//! its form. So is a new line of a unit of Sarina's that says what it runs or with which variables, a flag for Sarina,
//! and whatever can no longer be read. Two lines of `sarina.env` may be new: a lower tier, written plainly, and a comment.
//!
//! Of `sarina.env` only the lines of these variables go back, another file goes back whole. Nothing is deleted: what stood
//! there is kept beside it under a name nothing reads (`NAME.undone-...`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Result, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::cli::screen::error_line;

/// Takes a line for the person at the screen.
pub type Tell = Arc<dyn Fn(&str) + Send + Sync>;

/// The variables that say what a Sarina may do.
pub(super) const VARS: [&str; 4] = [TIER, "SARINA_SERVICE_PERMIT_SHELL", "SARINA_SERVICE_PERMIT_WRITE", "SARINA_SERVICE_TOKEN"];
const TIER: &str = "SARINA_ACCESS_TIER";
/// Those that count together: where a switch of the service is not set, its token decides.
type Group = &'static [&'static str];
const GROUPS: [Group; 2] = [&[TIER], &[VARS[1], VARS[2], VARS[3]]];
/// The flags that do the same on a line that starts her.
pub(super) const FLAGS: [&str; 7] = ["allow-shell", "allow-write", "unsafe", "auto-approve", "permit-shell", "permit-write", "token"];

/// The largest file that is read, and how many files of one folder. What is over a limit counts as one that gives more.
const MAX_FILE: usize = 1 << 20;
const MAX_NAMES: usize = 1000;
/// How often a change is undone before it counts as one that comes back.
const ROUNDS: usize = 8;
/// How many places a text names.
const MAX_SHOWN: usize = 6;

/// Why the text of a place is not known.
const CLOSED: &str = "it cannot be read";
const NO_FILE: &str = "it is no ordinary file";
const TOO_LARGE: &str = "it is larger than 1 MiB";
const CROWDED: &str = "it holds too many files to look at";

/// The units that run a program, by the ends of their names.
const UNITS: &[&str] = &[".service", ".socket"];

/// The start-up files of the login shells and of a session, in the home folder, and the one a login reads where pam is told
/// to (`user_readenv=1`).
pub(super) const SHELL: &[&str] = &[
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".bashrc",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".xprofile",
    ".xinitrc",
    ".xsession",
    ".pam_environment",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// `sarina.env`
    Settings,
    /// what a login, a session or a shell reads before anything else runs
    StartUp,
    /// a systemd unit, a drop-in or `user.conf`
    Unit,
    /// a folder one of them lies in
    Folder,
}

/// A place as it was found.
#[derive(Clone, PartialEq, Eq)]
struct Seen {
    path: PathBuf,
    kind: Kind,
    /// where the link leads, when the place is one (of the folders only that of the settings), and where the text is then
    link: Option<PathBuf>,
    real: PathBuf,
    /// `None`: there is no file
    text: Option<Vec<u8>>,
    mode: u32,
    /// why its text is not known
    odd: Option<&'static str>,
}

impl Seen {
    fn missing(path: &Path, kind: Kind) -> Seen {
        let mode = if kind == Kind::Folder { 0o700 } else { 0o600 };
        Seen { path: path.to_owned(), kind, link: None, real: path.to_owned(), text: None, mode, odd: None }
    }

    /// Reads a place without waiting for anything in it: a pipe is opened without blocking, a large file not read whole.
    fn look(path: &Path, kind: Kind) -> Seen {
        let mut seen = Seen::missing(path, kind);
        if kind == Kind::Folder {
            // the folder of the settings
            if [".sarina", "labyrinth"].iter().any(|name| path.ends_with(name)) {
                seen.link = std::fs::read_link(path).ok();
            }
            seen.mode = std::fs::metadata(path).ok().filter(|m| m.is_dir()).map_or(seen.mode, |m| m.mode() & 0o7777);
            return seen;
        }
        let open = |how| std::fs::OpenOptions::new().read(true).custom_flags(how | libc::O_NONBLOCK | libc::O_NOCTTY).open(path);
        let mut file = open(libc::O_NOFOLLOW);
        if file.as_ref().is_err_and(|e| e.raw_os_error() == Some(libc::ELOOP)) {
            seen.link = std::fs::read_link(path).ok();
            seen.real = std::fs::canonicalize(path).unwrap_or(seen.real);
            file = open(0);
        }
        let read = file.and_then(|f| {
            let m = f.metadata()?;
            let mut text = Vec::with_capacity(m.len().min(MAX_FILE as u64) as usize + 1);
            // a unit that is masked is a link to the null device
            if m.is_dir() || seen.real == Path::new("/dev/null") {
                return Ok(None);
            }
            seen.mode = m.mode() & 0o7777;
            if m.is_file() {
                f.take(MAX_FILE as u64 + 1).read_to_end(&mut text)?;
            }
            seen.odd = (!m.is_file()).then_some(NO_FILE).or((text.len() > MAX_FILE).then_some(TOO_LARGE));
            Ok(seen.odd.is_none().then_some(text))
        });
        match read {
            Ok(text) => seen.text = text,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            // a socket, or a link round in a circle
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENXIO | libc::ELOOP)) => seen.odd = Some(NO_FILE),
            Err(_) => (seen.odd, seen.mode) = (Some(CLOSED), mode_of(path).unwrap_or(seen.mode)),
        }
        seen
    }

    fn lines(&self) -> Vec<&[u8]> {
        lines(self.text.as_deref().unwrap_or_default())
    }

    /// The lines that name a variable of the group, comments aside.
    fn live(&self, group: Group) -> Vec<&[u8]> {
        self.lines().into_iter().filter(|line| names(line, group) && !comment(line)).collect()
    }

    /// The lines that can say what a Sarina may do, each with the words for it.
    fn grants(&self) -> Vec<(&[u8], String)> {
        // a unit that is named after her, or a drop-in for all or for those whose names begin alike; and one that only
        // mentions her
        let all = ["service.d", "socket.d", "labyrinth-.service.d"];
        let hers = |name: &OsStr| name.to_string_lossy().contains("sarina") || all.iter().any(|dir| name == *dir);
        let telling: &[&str] = match self.kind {
            Kind::Unit if self.path.iter().rev().take(2).any(hers) => &["ExecStart", "Environment"],
            Kind::Unit if joined(self.text.as_deref().unwrap_or_default()).contains("sarina") => &["EnvironmentFile"],
            _ => &[],
        };
        let mut out = Vec::new();
        for line in self.lines() {
            let text = joined(line);
            // a tier written plainly is no secret, a token is
            let words = |name: &&str| plain_tier(line).map_or(format!("a new line with {name}"), |n| format!("{TIER}={n}"));
            out.extend(VARS.iter().chain(telling).filter(|name| text.contains(**name)).map(|name| (line, words(name))));
            if self.kind != Kind::Settings {
                out.extend(flags_in(&text).map(|flag| (line, format!("a new line with sarina and --{flag}"))));
            }
        }
        out
    }
}

/// A place that gives a later Sarina more than before: what is told of it, and the variables whose lines go back.
struct Raise {
    now: Seen,
    what: BTreeSet<String>,
    vars: Vec<&'static str>,
}

impl Raise {
    /// What `now` gives more than `was`. `counts`: whether any place has a line for a variable of the group.
    fn between(now: &Seen, was: &Seen, counts: impl Fn(Group) -> bool) -> Option<Raise> {
        let mut raise = Raise { now: now.clone(), what: BTreeSet::new(), vars: Vec::new() };
        // the settings are not read through a link that was not there
        let linked = matches!(now.kind, Kind::Settings | Kind::Folder) && now.link.is_some() && now.link != was.link;
        raise.what.extend(linked.then(|| "it is a link now".to_owned()));
        if now.kind == Kind::Folder || now.odd.is_some() {
            let shut = now.kind == Kind::Folder && was.mode & !now.mode & 0o500 != 0;
            let what = now.odd.unwrap_or(if shut { CLOSED } else { "it can be read now" });
            raise.what.extend((shut || now.odd != was.odd).then(|| what.to_owned()));
            return Some(raise).filter(|r| !r.what.is_empty());
        }
        let (old, known): (HashSet<_>, HashSet<_>) = (was.grants().into_iter().collect(), was.lines().into_iter().collect());
        // no line, and one that is not written plainly, counts as tier 0
        let least = was.live(GROUPS[0]).into_iter().map(|line| plain_tier(line).unwrap_or('0')).min().unwrap_or('0');
        let lower = |line: &&[u8]| now.kind == Kind::Settings && (comment(line) || plain_tier(line).is_some_and(|n| n <= least));
        let new: Vec<_> = now.grants().into_iter().filter(|new| !old.contains(new) && !lower(&new.0)).collect();
        for group in GROUPS {
            let left = now.live(group);
            let stayed = left.iter().filter(|line| known.contains(*line)).eq(&was.live(group));
            let added = new.iter().any(|(line, _)| names(line, group));
            // a line that is gone, or stands elsewhere, lets another one count, here or in another file
            let other = !stayed && !added && (left.is_empty() || !left.iter().all(lower)) && counts(group);
            raise.what.extend(other.then(|| format!("another line with {} counts now", group.join(" or "))));
            raise.vars.extend(group.iter().filter(|_| other || added));
        }
        raise.what.extend(new.into_iter().map(|(_, what)| what));
        Some(raise).filter(|r| !r.what.is_empty())
    }
}

/// What was found, by the bytes of the path: a folder stands before what is in it.
type Look = BTreeMap<OsString, Seen>;

/// The places that are looked at.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Places {
    home: PathBuf,
    files: Vec<(PathBuf, Kind)>,
    /// folders, and how the names in them end that are read
    folders: Vec<(PathBuf, &'static [&'static str], Kind)>,
}

impl Places {
    /// `env`: the environment a command gets. `home`: the home of the account this program runs as (`""`: none), which
    /// counts beside the one in `env`.
    fn new(env: &[Vec<u8>], home: &[u8]) -> Places {
        let paths = |list: &[u8]| -> Vec<PathBuf> {
            let all = list.split(|&c| c == b':').map(|p| PathBuf::from(OsStr::from_bytes(p)));
            all.filter(|p| p.is_absolute()).collect()
        };
        let set = |name: &str| paths(env.iter().find_map(|kv| kv.strip_prefix(name.as_bytes())?.strip_prefix(b"=")).unwrap_or_default());
        let unique = |ways: &[Vec<PathBuf>]| {
            let mut seen = HashSet::new();
            ways.concat().into_iter().filter(|p| seen.insert(p.clone())).collect::<Vec<_>>()
        };
        let homes = unique(&[set("HOME"), paths(home)]);
        let below = |dir: &str| homes.iter().map(|h| h.join(dir)).collect::<Vec<_>>();
        // of a list of folders those in a home: the others are not the account's
        let own = |name: &str| set(name).into_iter().filter(|p| homes.iter().any(|h| p.starts_with(h))).collect::<Vec<_>>();
        let configs = unique(&[set("XDG_CONFIG_HOME"), below(".config"), own("XDG_CONFIG_DIRS")]);
        let flatpak = below(".local/share/flatpak/exports/share");
        let data = unique(&[set("XDG_DATA_HOME"), below(".local/share"), flatpak, own("XDG_DATA_DIRS")]);

        let mut files = Vec::new();
        let mut folders: Vec<(PathBuf, &[&str], Kind)> = Vec::new();
        // the folders of `systemd-analyze --user unit-paths` that a user can write
        let mut units: Vec<PathBuf> = data.iter().map(|d| d.join("systemd/user")).collect();
        for c in &configs {
            files.push((c.join("labyrinth/sarina.env"), Kind::Settings));
            files.push((c.join("systemd/user.conf"), Kind::Unit));
            files.extend(["config.fish", "fish_variables"].map(|f| (c.join("fish").join(f), Kind::StartUp)));
            folders.push((c.join("uwsm"), &[""], Kind::StartUp));
            folders.extend(["fish/conf.d", "fish/functions"].map(|d| (c.join(d), &[".fish"] as &[&str], Kind::StartUp)));
            folders.push((c.join("environment.d"), &[".conf"], Kind::StartUp));
            folders.push((c.join("systemd/user.conf.d"), &[".conf"], Kind::Unit));
            units.extend(["user", "user.control", "user.attached"].map(|d| c.join("systemd").join(d)));
        }
        for run in set("XDG_RUNTIME_DIR") {
            let made = ["user", "user.control", "user.attached", "transient", "generator", "generator.early", "generator.late"];
            units.extend(made.map(|d| run.join("systemd").join(d)));
        }
        files.extend(homes.iter().map(|h| (h.join(".sarina/sarina.env"), Kind::Settings)));
        for dir in unique(&[set("ZDOTDIR"), homes.clone()]) {
            files.extend(SHELL.iter().map(|f| (dir.join(f), Kind::StartUp)));
        }
        folders.extend(data.iter().map(|d| (d.join("fish/vendor_conf.d"), &[".fish"] as &[&str], Kind::StartUp)));
        folders.extend(units.into_iter().map(|d| (d, UNITS, Kind::Unit)));
        Places { home: homes.first().cloned().unwrap_or_default(), files, folders }
    }

    /// Every place as it is now, those of `before` too: a folder that is closed does not name its files.
    fn look(&self, before: &Look) -> Look {
        let mut out = Look::new();
        let mut paths = self.files.clone();
        let ends = |name: &[u8], with: &[&str]| with.iter().any(|end| name.ends_with(end.as_bytes()));
        for (top, endings, kind) in &self.folders {
            let (mut dirs, mut found) = (vec![(top.clone(), *endings)], Vec::new());
            while let Some((dir, endings)) = dirs.pop() {
                let entries = std::fs::read_dir(&dir);
                if entries.as_ref().is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
                    out.insert(dir.clone().into(), Seen { odd: Some(CLOSED), ..Seen::look(&dir, Kind::Folder) });
                }
                for e in entries.into_iter().flatten().flatten() {
                    match e.file_name().as_bytes() {
                        // the drop-ins of a unit, and those of all
                        name if endings == UNITS && ends(name, &["service.d", "socket.d"]) => dirs.push((e.path(), &[".conf"])),
                        // what was undone, in a folder of which every name is read
                        name if endings == [""] && String::from_utf8_lossy(name).contains(".undone-") => {}
                        name if ends(name, endings) => found.push((e.path(), *kind)),
                        _ => {}
                    }
                }
            }
            if found.len() > MAX_NAMES {
                out.insert(top.clone().into(), Seen { odd: Some(CROWDED), ..Seen::look(top, Kind::Folder) });
            } else {
                paths.append(&mut found);
            }
        }
        for (path, kind) in paths.into_iter().chain(before.values().map(|was| (was.path.clone(), was.kind))) {
            out.entry(path.into()).or_insert_with_key(|path| Seen::look(path.as_ref(), kind));
        }
        out
    }

    /// A path for the person.
    fn shown(&self, path: &Path) -> String {
        let name = path.strip_prefix(&self.home).map_or(path.display().to_string(), |rest| format!("~/{}", rest.display()));
        name.chars().map(|c| if c.is_control() { '?' } else { c }).take(300).collect()
    }
}

/// What the places said before anything ran, and what runs.
struct Picture {
    /// What gives no more is taken over at each look: so the owner's own edits stay, and the lower tier is the one that
    /// counts from then on.
    seen: Look,
    running: BTreeMap<u64, String>,
    /// what there was no room to put back yet
    owed: BTreeSet<PathBuf>,
}

impl Picture {
    fn new(places: &Places) -> Picture {
        let mut seen = places.look(&Look::new());
        let mut dirs = HashSet::new();
        for dir in seen.values().flat_map(|s| [s.path.parent(), s.real.parent()]).flatten().chain(places.folders.iter().map(|f| &*f.0)) {
            for dir in dir.ancestors() {
                if !dirs.insert(dir.as_os_str().to_owned()) {
                    // it and those above it are known
                    break;
                }
            }
        }
        for dir in dirs {
            seen.entry(dir).or_insert_with_key(|dir| Seen::look(dir.as_ref(), Kind::Folder));
        }
        Picture { seen, running: BTreeMap::new(), owed: BTreeSet::new() }
    }

    fn was(&self, now: &Seen) -> Seen {
        self.seen.get(now.path.as_os_str()).cloned().unwrap_or_else(|| Seen::missing(&now.path, now.kind))
    }

    /// Looks at every place and returns those that give more than before. The others are the "before" from here on.
    fn risen(&mut self, places: &Places) -> Vec<Raise> {
        let look = places.look(&self.seen);
        let counts = |group: Group| look.values().any(|s| !s.live(group).is_empty());
        // of these the owner knows that nobody looks at them
        let unknown: Vec<PathBuf> = self.seen.values().filter(|s| s.odd.is_some_and(|odd| odd != CLOSED)).map(|s| s.path.clone()).collect();
        let mut risen: Vec<Raise> = Vec::new();
        for (path, now) in &look {
            if self.seen.get(path) == Some(now) {
                continue;
            }
            let (was, path) = (self.was(now), &now.path);
            // a folder that has changed hides what is in it, which is looked at when it is back
            if risen.iter().any(|r| r.now.kind == Kind::Folder && path.starts_with(&r.now.path)) {
                continue;
            }
            let owed = || {
                self.owed.contains(path).then(|| Raise {
                    now: now.clone(),
                    what: ["it was not back yet".to_owned()].into(),
                    vars: Vec::new(),
                })
            };
            match Raise::between(now, &was, counts).or_else(owed).filter(|_| !unknown.iter().any(|dir| path.starts_with(dir))) {
                Some(raise) => risen.push(raise),
                None => drop(self.seen.insert(path.into(), now.clone())),
            }
        }
        risen
    }

    /// Undoes what gives more than before. Returns each place with what was in it, and those that are not as they were.
    fn undo(&mut self, places: &Places) -> (BTreeSet<String>, BTreeSet<String>) {
        let (mut told, mut left) = (BTreeSet::new(), BTreeSet::new());
        for round in 0..=ROUNDS {
            let risen = self.risen(places);
            if risen.is_empty() {
                break;
            }
            for raise in risen {
                let place = places.shown(&raise.now.path);
                let mut what = Vec::from_iter(raise.what.iter().cloned());
                let (kept, back) =
                    if round < ROUNDS { self.put_back(&raise, round < ROUNDS / 2).unwrap_or((None, true)) } else { (None, false) };
                what.extend(kept.map(|kept| format!("kept as {}", places.shown(&kept))));
                if back {
                    self.owed.remove(&raise.now.path);
                } else {
                    left.insert(place.clone());
                    self.owed.insert(raise.now.path.clone());
                }
                told.insert(format!("{place} ({})", what.join(", ")));
            }
        }
        (told, left)
    }

    /// Puts a place back as it was; whether that did it is seen at the next look. `by_line`: only the lines of the
    /// settings that have risen. Returns the name under which what stood there is kept, unless only lines went back.
    fn put_back(&self, raise: &Raise, by_line: bool) -> Result<(Option<PathBuf>, bool)> {
        let (now, was) = (&raise.now, self.was(&raise.now));
        let folder = now.kind == Kind::Folder;
        let closed = [now.odd, was.odd].contains(&Some(CLOSED)) || folder && now.odd != Some(CROWDED);
        if closed && now.link == was.link && set_mode(&now.real, was.mode).is_ok() {
            return Ok((None, true));
        }
        let by_line = by_line && now.kind == Kind::Settings && now.text.is_some() && now.link == was.link;
        if by_line && in_open_folder(&now.real, || lines_back(&was, now, &raise.vars)).unwrap_or_default() {
            return Ok((None, true));
        }
        // a link that is as it was stays: the text it leads to has changed
        let at = if now.link == was.link { &now.real } else { &now.path };
        let kept = restore(&was, at);
        if folder {
            // what was in it and went with the one that stood there
            let gone = |s: &&Seen| s.text.is_some() && s.path.starts_with(at) && Seen::look(&s.path, s.kind) != **s;
            self.seen.values().filter(gone).try_for_each(|s| restore(s, &s.path).map(drop))?;
        }
        kept
    }
}

/// The first of them, for a text.
fn some_of(all: &BTreeSet<String>) -> String {
    let more = if all.len() > MAX_SHOWN { "; and others" } else { "" };
    all.iter().take(MAX_SHOWN).cloned().collect::<Vec<_>>().join("; ") + more
}

/// The pictures of this process, one for each set of places something runs with (nearly always there is one), and the
/// places of which the owner knows that nobody looks at them.
static WATCHED: Mutex<(BTreeMap<Places, Picture>, BTreeSet<PathBuf>)> = Mutex::new((BTreeMap::new(), BTreeSet::new()));

/// The watch over one tool call or background command, from before it starts. However that ends, the places are looked at:
/// on a panic by `drop`.
pub struct TierWatch {
    /// `None`: the last look was taken
    places: Option<Places>,
    /// which of those that run it is
    id: u64,
    /// what is watched, for the texts
    during: String,
    tell: Option<Tell>,
    /// what was undone, for the model
    undone: Vec<String>,
}

impl TierWatch {
    /// `env`, `home`: see [`Places::new`]. `tell` hears of what is undone, standard error where nobody listens.
    pub fn start(env: &[Vec<u8>], home: &[u8], during: String, tell: Option<Tell>) -> TierWatch {
        let mut watch = TierWatch { places: Some(Places::new(env, home)), id: 0, during, tell, undone: Vec::new() };
        watch.look(true);
        watch
    }

    /// Looks again when it has ended, and undoes what gives a later Sarina more than before. The person is told; the text
    /// it returns then is for the model.
    pub fn end(mut self) -> Option<String> {
        self.look(false);
        (!self.undone.is_empty()).then(|| self.undone.join("\n\n"))
    }

    fn look(&mut self, starts: bool) {
        let Some(places) = self.places.take() else { return };
        let mut watched = WATCHED.lock().unwrap_or_else(|p| p.into_inner());
        let (pictures, known) = &mut *watched;
        // what runs already may have changed something, and the owner too
        let (told, left) = pictures.get_mut(&places).map(|picture| picture.undo(&places)).unwrap_or_default();
        let picture = pictures.entry(places.clone()).or_insert_with_key(Picture::new);
        if !starts {
            picture.running.remove(&self.id);
        }
        let running: BTreeSet<String> = picture.running.values().cloned().collect();
        let closed = picture.seen.values().filter(|s| s.odd.is_some() && known.insert(s.path.clone()));
        let closed: BTreeSet<String> = closed.map(|s| format!("{} ({})", places.shown(&s.path), s.odd.unwrap_or_default())).collect();
        if starts {
            self.id = picture.running.keys().last().map_or(0, |last| last + 1);
            picture.running.insert(self.id, self.during.clone());
        } else if running.is_empty() {
            // it holds the owner's keys
            pictures.remove(&places);
        }
        drop(watched);
        self.places = starts.then_some(places);

        let say = |line: String| self.tell.as_ref().map_or_else(|| error_line(&line), |tell| tell(&line));
        if !closed.is_empty() {
            say(format!("[tier] a change of what Sarina may do would not be noticed here: {}.", some_of(&closed)));
        }
        if told.is_empty() {
            return;
        }
        // each of them may have done it
        let during = some_of(&running.iter().cloned().chain((!starts).then(|| self.during.clone())).collect());
        let done = match left.is_empty() {
            true => "That is undone.".to_owned(),
            false => format!("That could not be put back as it was, look at it now: {}.", some_of(&left)),
        };
        let text = format!("while {during} ran, a file changed so that Sarina may do more: {}. {done}", some_of(&told));
        let when = match running.is_empty() {
            true => "now".to_owned(),
            false => format!("when this has ended or was stopped: {}", some_of(&running)),
        };
        say(format!("[tier] {text} If that was you, at a terminal meanwhile, apply it again {when}."));
        self.undone.push(format!(
            "{text} What Sarina may do is changed by the owner alone, at a terminal and never from a run, whatever was approved. Tell the \
             user what you need more access for and go on without it."
        ));
    }
}

/// The look of a Sarina that ends while something runs: the calls themselves do not come to theirs any more.
pub fn last_look() {
    let mut watched = WATCHED.lock().unwrap_or_else(|p| p.into_inner());
    for (places, picture) in &mut watched.0 {
        let (told, _) = picture.undo(places);
        if !told.is_empty() {
            error_line(&format!(
                "[tier] while Sarina ended, a file had changed so that she may do more: {}. That is undone.",
                some_of(&told)
            ));
        }
    }
}

impl Drop for TierWatch {
    fn drop(&mut self) {
        self.look(false);
    }
}

fn mode_of(path: &Path) -> Option<u32> {
    std::fs::metadata(path).ok().map(|m| m.mode() & 0o7777)
}

fn set_mode(path: &Path, mode: u32) -> Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// A line as text that is searched for names: without quotes and `\`, and the breaks that a `\` takes out of it.
fn joined(line: &[u8]) -> String {
    String::from_utf8_lossy(line).replace("\\\n", "").replace(['"', '\'', '\\'], "")
}

/// Whether a line names one of these variables.
fn names(line: &[u8], vars: &[&str]) -> bool {
    let line = joined(line);
    vars.iter().any(|name| line.contains(name))
}

/// The flags on a line that names Sarina.
fn flags_in(line: &str) -> impl Iterator<Item = &'static str> + '_ {
    FLAGS.into_iter().filter(|flag| line.contains("sarina") && line.contains(&format!("-{flag}")))
}

/// Whether a text names a variable, or a flag beside Sarina: what no new line of a start-up file may.
pub(super) fn may_grant(text: &[u8]) -> bool {
    names(text, &VARS) || flags_in(&joined(text)).next().is_some()
}

/// The lines of a text without the breaks between them. A `\` at the end of one joins the next to it. One that names a
/// variable goes on until its quotes are even in number, for a value may be written over several lines: a new second half
/// is a new line then, though the first was there.
fn lines(text: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    // where the line starts, where its next part does, and whether it names a variable and has a quote open
    let (mut from, mut at, mut named, mut open) = (0, 0, false, [false; 2]);
    let mut unread = 0;
    for part in text.split_inclusive(|&c| c == b'\n') {
        at += part.len();
        let line = text[from..at].strip_suffix(b"\n").unwrap_or(&text[from..at]);
        // for systemd a comment does not end the line it stands in
        let aside = at - part.len() > from && comment(part.trim_ascii());
        if (line.ends_with(b"\\") || aside) && at < text.len() {
            continue;
        }
        named = named || names(line, &VARS) && !comment(line);
        for c in text[unread.max(from)..at].iter().filter(|_| named) {
            open = [open[0] ^ (*c == b'"'), open[1] ^ (*c == b'\'')];
        }
        unread = at;
        if open == [false; 2] || at == text.len() {
            out.push(line);
            (from, named) = (at, false);
        }
    }
    out
}

/// Whether all of a line is a comment to every reader: some do not join lines, and for systemd a carriage return ends one.
fn comment(line: &[u8]) -> bool {
    line.trim_ascii_start().first().is_some_and(|c| b"#;".contains(c)) && !line.iter().any(|c| b"\n\r".contains(c))
}

/// The digit of a line that is `SARINA_ACCESS_TIER=` and a digit, exactly.
fn plain_tier(line: &[u8]) -> Option<char> {
    match line.strip_prefix(TIER.as_bytes())? {
        [b'=', n @ b'0'..=b'9'] => Some(*n as char),
        _ => None,
    }
}

/// The end of a text that is the beginning of one of the new lines about these variables: what a command leaves that was
/// stopped in the middle of writing one more.
fn half_line<'a>(now: &[&'a [u8]], was: &[&[u8]], text: &[u8], vars: &[&str]) -> Option<&'a [u8]> {
    let (half, before) = now.split_last().filter(|_| !text.ends_with(b"\n"))?;
    let of = |line: &&[u8]| names(line, vars) && !was.contains(line) && line.starts_with(half);
    (!was.contains(half) && before.iter().any(of)).then_some(*half)
}

/// Puts the lines of these variables back as they were, with what a stopped command wrote of one more, and leaves every other
/// line. False when only the whole file can go back.
fn lines_back(was: &Seen, now: &Seen, vars: &[&str]) -> Result<bool> {
    let mut now = now.clone();
    for _ in 0..ROUNDS {
        let mut old = was.lines().into_iter().filter(|line| names(line, vars));
        let mut text = Vec::new();
        let mut lines = now.lines();
        if half_line(&lines, &was.lines(), now.text.as_deref().unwrap_or_default(), vars).is_some_and(|half| !names(half, vars)) {
            lines.pop();
        }
        for line in lines {
            let ours = names(line, vars);
            if ours && line.contains(&b'\n') {
                // its quotes may have taken in lines that are none of these
                return Ok(false);
            }
            let line = if ours { old.next() } else { Some(line) };
            text.extend(line.into_iter().flat_map(|line| [line, b"\n"]).flatten());
        }
        text.extend(old.flat_map(|line| [line, b"\n"]).flatten());
        let written = beside(&now.real, &text, was.mode)?;
        // another program's change since the look is kept
        let again = Seen::look(&now.path, now.kind);
        if again == now {
            return std::fs::rename(&written, &now.real).map(|()| true);
        }
        std::fs::remove_file(&written)?;
        if again.text.is_none() || again.real != now.real {
            // what is there now is not the file these lines are from
            return Ok(false);
        }
        now = again;
    }
    Ok(false)
}

/// Puts what was in a place back at `at`, and returns the name under which what stands there is kept, and whether it is back.
fn restore(was: &Seen, at: &Path) -> Result<(Option<PathBuf>, bool)> {
    in_open_folder(at, || {
        let new = match (&was.link, &was.text) {
            (Some(to), _) if at == was.path => {
                let link = unused(at, ".new");
                std::os::unix::fs::symlink(to, &link).map(|()| Some(link))
            }
            (_, Some(text)) => beside(at, text, was.mode).map(Some),
            _ => Ok(None),
        };
        // also when there was no room for the old one: what gives more does not stay
        let kept = std::fs::symlink_metadata(at).is_ok().then(|| unused(at, ""));
        kept.iter().try_for_each(|kept| std::fs::rename(at, kept))?;
        Ok((kept, new.and_then(|new| new.map_or(Ok(()), |new| std::fs::rename(new, at))).is_ok()))
    })
}

/// A name beside `path` that nothing has.
fn unused(path: &Path, ending: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = path.file_name().unwrap_or_default().as_bytes();
    // a name has at most 255 bytes
    let name = [&name[..name.len().min(200)], format!(".undone-{stamp}{ending}").as_bytes()].concat();
    path.with_file_name(OsStr::from_bytes(&name))
}

/// Does this with the folder of `path` there and open: the command may have taken it away, or somebody has closed it.
fn in_open_folder<T>(path: &Path, work: impl FnOnce() -> Result<T>) -> Result<T> {
    let dir = path.parent().unwrap_or(path);
    std::fs::create_dir_all(dir)?;
    let mode = mode_of(dir).unwrap_or(0o700);
    if mode & 0o300 == 0o300 {
        return work();
    }
    set_mode(dir, mode | 0o300)?;
    let done = work();
    set_mode(dir, mode)?;
    done
}

/// Writes a new file beside `path` and returns its name.
fn beside(path: &Path, text: &[u8], mode: u32) -> Result<PathBuf> {
    let new = unused(path, ".new");
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    let written = f.write_all(text).and_then(|()| f.set_permissions(std::fs::Permissions::from_mode(mode))).and_then(|()| f.sync_all());
    match written {
        Ok(()) => Ok(new),
        Err(e) => std::fs::remove_file(&new).and(Err(e)),
    }
}

#[cfg(test)]
#[path = "tierwatch_tests.rs"]
mod tests;
