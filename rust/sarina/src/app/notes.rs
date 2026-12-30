//! Not in Go (SAR-264): the vault as a window on this machine is told of it: every note's name, folder, tags, date and
//! links, and one note's text when it is asked for. It only reads, and only what [`Vault::files`] finds: nothing hidden,
//! nothing outside the vault (what a person changed is saved by [`crate::vault::edit`]). No note's text is kept here, put into an event or written to a log.
//!
//! Every change has a number, counted up for the index's life: a note gets the next one when it is new, when its file
//! changed, and when what it links to did (another note came, went or was renamed); a removed note leaves its path under
//! a number of its own. A client asks for what comes after the last number it has, a part at a time, so the first load
//! and every later change are the same question, and a change in the middle of a load comes at the load's end. An index
//! has a made-up id, so a client that comes back to a new host is told to begin again.

use std::collections::{BTreeMap, HashSet, VecDeque};

use super::host::{json_str, raw_obj};
use crate::vault::{newest_first, Note, NoteFile, Resolver, Vault, MAX_NOTE_BYTES};

/// The most notes, and the most bytes of them (more or less), in one answer.
const PART_NOTES: usize = 500;
const PART_BYTES: usize = 1 << 20;
/// The most links of one note that are listed; `more_links` says how many are not.
const MOST_LINKS: usize = 1000;
/// The removed notes remembered; a client that missed more begins again.
const MOST_GONE: usize = 4096;

struct Row {
    file: NoteFile,
    /// title, links as written and time; its body is dropped
    note: Note,
    /// each link as it is written, once, in the text's order, and the path of the note it means
    means: Vec<(String, String)>,
    /// the paths of the notes it links to, each once, itself left out
    links: Vec<String>,
    number: u64,
}

pub struct Index {
    id: String,
    last: u64,
    /// the newest number clients were told of (an event, or the first look)
    told: u64,
    rows: BTreeMap<String, Row>,
    /// (number, path), oldest first
    gone: VecDeque<(u64, String)>,
    /// removals up to this number are forgotten
    forgotten: u64,
}

impl Index {
    #[allow(clippy::new_without_default)] // each has an id of its own
    pub fn new() -> Index {
        let mut b = [0u8; 8];
        crate::goos::getrandom(&mut b);
        Index {
            id: format!("{:016x}", u64::from_be_bytes(b)),
            last: 0,
            told: 0,
            rows: BTreeMap::new(),
            gone: VecDeque::new(),
            forgotten: 0,
        }
    }

    /// The index's id and its newest number when clients were not told of that one yet; they count as told now.
    pub fn untold(&mut self) -> Option<(String, u64)> {
        let new = self.last > self.told;
        self.told = self.last;
        new.then(|| (self.id.clone(), self.last))
    }

    /// Brings the index to `files` (the walk's order), reading only those that changed. A note whose path the scrubber
    /// would change (a key in a file's name) is left out: its real name must not leave, and it could not be asked for.
    pub fn look(&mut self, files: &[NoteFile], scrub: &dyn Fn(&str) -> String) {
        let mut changed: HashSet<String> = HashSet::new();
        let mut there: HashSet<&str> = HashSet::with_capacity(files.len());
        for f in files {
            if self.rows.get(&f.path).is_some_and(|r| r.file == *f) {
                there.insert(&f.path);
                continue;
            }
            if scrub(&f.path) != f.path {
                continue;
            }
            // one that cannot be read is as one that is not there
            let Some(mut note) = f.read() else { continue };
            there.insert(&f.path);
            note.body = String::new();
            note.front.clear();
            note.title = scrub(&note.title);
            for t in &mut note.tags {
                *t = scrub(t);
            }
            changed.insert(f.path.clone());
            self.rows.insert(f.path.clone(), Row { file: f.clone(), note, means: Vec::new(), links: Vec::new(), number: 0 });
        }
        let gone: Vec<String> = self.rows.keys().filter(|p| !there.contains(p.as_str())).cloned().collect();
        if changed.is_empty() && gone.is_empty() {
            return;
        }
        for path in gone {
            self.rows.remove(&path);
            self.last += 1;
            self.gone.push_back((self.last, path));
        }
        self.gone.retain(|(_, path)| !self.rows.contains_key(path));
        while self.gone.len() > MOST_GONE {
            self.forgotten = self.gone.pop_front().map_or(self.forgotten, |g| g.0);
        }
        // the links as the vault's own tools read them: the same order of the notes, the same resolver
        let mut notes: Vec<Note> = files.iter().filter_map(|f| self.rows.get(&f.path)).map(|r| slim(&r.note)).collect();
        newest_first(&mut notes);
        let names = Resolver::new(&notes);
        for (path, row) in &mut self.rows {
            let mut seen = HashSet::new();
            let to = row.note.links.iter().filter(|l| seen.insert(l.as_str())).map(|l| (l.clone(), names.resolve(l).to_owned()));
            let means: Vec<(String, String)> = to.filter(|(_, to)| !to.is_empty()).collect();
            if means != row.means || changed.contains(path) {
                let mut seen = HashSet::new();
                row.links = means.iter().map(|m| &m.1).filter(|to| *to != path && seen.insert(to.as_str())).cloned().collect();
                row.means = means;
                self.last += 1;
                row.number = self.last;
            }
        }
    }

    /// The changes after `after`, oldest first, as many as one answer holds. A client without this index's id, or whose
    /// number is none of it, gets them from the start and `reset`: what it has is to be dropped.
    pub fn part(&self, index: Option<&str>, after: u64) -> String {
        let known = index == Some(self.id.as_str()) && after <= self.last && (after == 0 || after >= self.forgotten);
        let after = if known { after } else { 0 };
        let mut all: Vec<(u64, Result<&Row, &str>)> = self.rows.values().filter(|r| r.number > after).map(|r| (r.number, Ok(r))).collect();
        // a client that begins has nothing to remove
        if after > 0 {
            all.extend(self.gone.iter().filter(|g| g.0 > after).map(|(n, path)| (*n, Err(path.as_str()))));
        }
        all.sort_by_key(|x| x.0);
        let (mut notes, mut removed, mut bytes, mut to) = (Vec::new(), Vec::new(), 0, self.last);
        let mut more = false;
        for (i, (number, what)) in all.iter().enumerate() {
            if i >= PART_NOTES || bytes >= PART_BYTES {
                more = true;
                break;
            }
            let text = match what {
                Ok(row) => row_json(row, None),
                Err(path) => json_str(path),
            };
            bytes += text.len();
            to = *number;
            if what.is_ok() { &mut notes } else { &mut removed }.push(text);
        }
        let m = BTreeMap::from([
            ("index", json_str(&self.id)),
            ("reset", (!known).to_string()),
            ("last", if more { to } else { self.last }.to_string()),
            ("more", more.to_string()),
            ("total", self.rows.len().to_string()),
            ("notes", format!("[{}]", notes.join(","))),
            ("removed", format!("[{}]", removed.join(","))),
        ]);
        raw_obj(&m)
    }

    pub fn has(&self, path: &str) -> bool {
        self.rows.contains_key(path)
    }

    /// One note with its text as it is on the disk now; None when there is none under exactly this path.
    pub fn note(&self, vault: &Vault, path: &str, scrub: &dyn Fn(&str) -> String) -> Option<String> {
        let row = self.rows.get(path)?;
        // walked and found inside the vault a moment ago; a link put in its place since is not followed out of it
        let led = vault.note_file(path)?;
        let bytes = crate::session::readfile::read_regular(&led, MAX_NOTE_BYTES).ok()?;
        let text = crate::gotext::lossy(&bytes);
        let shown = scrub(&text);
        // what is shown must be all there is, or saving it would lose the rest
        let whole = shown == text && text.as_bytes() == bytes;
        let protected = vault.is_protected(path, &led);
        let file = crate::gotext::lossy(&crate::gopath::join(&[vault.root.as_bytes(), path.as_bytes()]));
        let means: Vec<String> =
            row.means.iter().take(MOST_LINKS).map(|(l, to)| format!("{}:{}", json_str(&scrub(l)), json_str(to))).collect();
        let by = self.rows.iter().filter(|(_, r)| r.links.iter().any(|l| l == path));
        let by: Vec<String> = by.take(MOST_LINKS).map(|(p, _)| json_str(p)).collect();
        Some(row_json(
            row,
            Some(vec![
                ("redacted", (shown != text).to_string()),
                ("protected", protected.to_string()),
                ("editable", (whole && !protected).to_string()),
                // (of a note with a key none: it would tell a good guess at the key from a bad one)
                ("version", json_str(&if whole { crate::vault::edit::version(&bytes) } else { String::new() })),
                ("file", json_str(if scrub(&file) == file { &file } else { "" })),
                ("text", json_str(&shown)),
                ("targets", format!("{{{}}}", means.join(","))),
                ("linked_from", format!("[{}]", by.join(","))),
            ]),
        ))
    }
}

/// What the resolver needs of a note.
fn slim(n: &Note) -> Note {
    Note { path: n.path.clone(), title: n.title.clone(), modified: n.modified, ..Note::default() }
}

fn row_json(r: &Row, more: Option<Vec<(&'static str, String)>>) -> String {
    let list = |l: &[String]| format!("[{}]", l.iter().map(|x| json_str(x)).collect::<Vec<_>>().join(","));
    let path = &r.file.path;
    let mut m = BTreeMap::from([
        ("path", json_str(path)),
        ("folder", json_str(path.rsplit_once('/').map_or("", |(d, _)| d))),
        ("title", json_str(&r.note.title)),
        ("tags", list(&r.note.tags)),
        ("modified_at", r.note.modified.div_euclid(1_000_000_000).to_string()),
        ("links", list(&r.links[..r.links.len().min(MOST_LINKS)])),
    ]);
    if r.links.len() > MOST_LINKS {
        m.insert("more_links", (r.links.len() - MOST_LINKS).to_string());
    }
    m.extend(more.into_iter().flatten());
    raw_obj(&m)
}

#[cfg(test)]
#[path = "notes_tests.rs"]
mod tests;
