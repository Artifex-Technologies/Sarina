//! A made-up vault, as a window is told of it (SAR-264).

use super::*;
use crate::gojson::Value;
use std::path::PathBuf;

struct Made(PathBuf);

impl Made {
    fn new(name: &str) -> Made {
        let d = std::env::temp_dir().join(format!("sarina-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("vault")).unwrap();
        Made(d)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join("vault").join(name)
    }

    fn put(&self, name: &str, text: &str) {
        let p = self.path(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn vault(&self) -> Vault {
        Vault::open(&self.0.join("vault").to_string_lossy()).unwrap()
    }

    fn look(&self, i: &mut Index) {
        i.look(&self.vault().files().0, &same);
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn same(s: &str) -> String {
    s.to_owned()
}

fn parse(text: &str) -> Value {
    crate::gojson::parse(text.as_bytes()).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

fn at<'a>(v: &'a Value, key: &str) -> &'a Value {
    let Value::Object(m) = v else { panic!("{v:?}") };
    &m.iter().find(|(k, _)| k == key).unwrap_or_else(|| panic!("no {key} in {v:?}")).1
}

fn text(v: &Value, key: &str) -> String {
    match at(v, key) {
        Value::String(s) | Value::Number(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        other => panic!("{key}: {other:?}"),
    }
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    let Value::Array(a) = at(v, key) else { panic!("{key} in {v:?}") };
    a
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    items(v, key).iter().map(|x| if let Value::String(s) = x { s.clone() } else { panic!("{x:?}") }).collect()
}

fn paths(v: &Value) -> Vec<String> {
    items(v, "notes").iter().map(|n| text(n, "path")).collect()
}

fn number(v: &Value, key: &str) -> u64 {
    text(v, key).parse().unwrap()
}

/// What a client that has everything up to `after` is told.
fn news(i: &Index, after: u64) -> Value {
    let v = parse(&i.part(Some(&i.id), after));
    assert_eq!(text(&v, "reset"), "false");
    v
}

#[test]
fn a_note_is_told_of_with_its_folder_tags_date_and_links_but_not_its_text() {
    let m = Made::new("row");
    m.put("Home.md", "# Start\n#hub see [[Lessons/Water|the lesson]], [[water]], [[Nowhere]] and [[Home]]. my-own-words\n");
    m.put("Lessons/Water.md", "---\ntags: [garden, tea]\n---\nNo heading. [[Home#Start]]\n");
    let (mut i, v) = (Index::new(), m.vault());
    m.look(&mut i);
    let part = i.part(None, 0);
    assert!(!part.contains("my-own-words"), "{part}");
    let part = parse(&part);
    assert_eq!((text(&part, "reset"), text(&part, "more"), text(&part, "total")), ("true".into(), "false".into(), "2".into()));
    let [home, water] = items(&part, "notes") else { panic!("{part:?}") };
    assert_eq!((text(home, "path"), text(home, "folder"), text(home, "title")), ("Home.md".into(), "".into(), "Start".into()));
    assert_eq!((strings(home, "tags"), strings(home, "links")), (vec!["hub".into()], vec!["Lessons/Water.md".into()]));
    assert_eq!((text(water, "folder"), text(water, "title")), ("Lessons".into(), "Water".into()));
    assert_eq!((strings(water, "tags"), strings(water, "links")), (vec!["garden".to_string(), "tea".into()], vec!["Home.md".into()]));
    let written = std::fs::metadata(m.path("Home.md")).unwrap().modified().unwrap();
    let written = written.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(number(home, "modified_at"), written);

    let one = parse(&i.note(&v, "Home.md", &same).unwrap());
    assert!(text(&one, "text").contains("my-own-words") && text(&one, "redacted") == "false");
    assert_eq!(strings(&one, "linked_from"), ["Lessons/Water.md"]);
    let to = at(&one, "targets");
    assert_eq!(
        (text(to, "Lessons/Water"), text(to, "water"), text(to, "Home")),
        ("Lessons/Water.md".into(), "Lessons/Water.md".into(), "Home.md".into())
    );
    assert!(!format!("{to:?}").contains("Nowhere"));
}

#[test]
fn a_change_brings_what_changed_and_nothing_else() {
    let m = Made::new("change");
    for n in 0..5 {
        m.put(&format!("n{n}.md"), &format!("[[n{}]] [[later]]", (n + 1) % 5));
    }
    let mut i = Index::new();
    m.look(&mut i);
    let had = i.last;
    m.look(&mut i);
    assert_eq!(i.last, had, "nothing changed");
    let v = news(&i, had);
    assert!(paths(&v).is_empty() && items(&v, "removed").is_empty());

    m.put("n2.md", "now without links, and longer");
    m.look(&mut i);
    assert_eq!(paths(&news(&i, had)), ["n2.md"]);

    // a note that others already linked to: they changed too
    let had = i.last;
    m.put("later.md", "here now");
    m.look(&mut i);
    let mut p = paths(&news(&i, had));
    p.sort();
    assert_eq!(p, ["later.md", "n0.md", "n1.md", "n3.md", "n4.md"]);

    let had = i.last;
    std::fs::rename(m.path("later.md"), m.path("other.md")).unwrap();
    m.look(&mut i);
    let v = news(&i, had);
    assert_eq!(strings(&v, "removed"), ["later.md"]);
    assert_eq!(paths(&v).len(), 5, "the renamed one and those that lost their link: {v:?}");

    // it comes back under its old name: no longer among the removed, for whoever asks from before
    std::fs::rename(m.path("other.md"), m.path("later.md")).unwrap();
    m.look(&mut i);
    let v = news(&i, had);
    assert_eq!(strings(&v, "removed"), ["other.md"]);
    assert!(paths(&v).contains(&"later.md".to_string()));
}

#[test]
fn a_client_of_another_index_or_too_far_behind_begins_again() {
    let m = Made::new("reset");
    m.put("a.md", "x");
    let mut i = Index::new();
    m.look(&mut i);
    let reset = |i: &Index, index: Option<&str>, after| text(&parse(&i.part(index, after)), "reset");
    let id = i.id.clone();
    assert_eq!(reset(&i, Some("another"), 1), "true");
    assert_eq!(reset(&i, None, 1), "true");
    assert_eq!(reset(&i, Some(&id), 99), "true", "a number it never gave");
    assert_eq!(reset(&i, Some(&id), 1), "false");
    assert_ne!(Index::new().id, id);
    for n in 0..MOST_GONE + 2 {
        i.last += 1;
        i.gone.push_back((i.last, format!("g{n}.md")));
    }
    std::fs::remove_file(m.path("a.md")).unwrap();
    m.look(&mut i);
    assert_eq!(i.gone.len(), MOST_GONE);
    assert_eq!(reset(&i, Some(&id), 1), "true", "removals it never heard of are forgotten");
    assert_eq!(reset(&i, Some(&id), i.last - 1), "false");
}

#[test]
fn nothing_hidden_or_outside_the_vault_is_told_of() {
    let m = Made::new("outside");
    m.put("in.md", "[[secret]]");
    m.put(".trash/old.md", "hidden");
    m.put(".hidden.md", "hidden");
    m.put("plain.txt", "no note");
    std::fs::write(m.0.join("secret.md"), "outside").unwrap();
    std::os::unix::fs::symlink(m.0.join("secret.md"), m.path("secret.md")).unwrap();
    std::os::unix::fs::symlink(&m.0, m.path("up")).unwrap();
    std::os::unix::fs::symlink(m.path("in.md"), m.path("twin.md")).unwrap();
    let c = std::ffi::CString::new(m.path("pipe.md").to_string_lossy().as_bytes()).unwrap();
    // SAFETY: a path of our own.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let (mut i, v) = (Index::new(), m.vault());
    m.look(&mut i);
    let part = parse(&i.part(None, 0));
    assert_eq!(paths(&part), ["in.md", "twin.md"], "a link to a note inside is one");
    for no in ["secret.md", "../secret.md", "up/secret.md", ".hidden.md", "/etc/passwd", "pipe.md", "plain.txt", "in", ""] {
        assert!(i.note(&v, no, &same).is_none(), "{no}");
    }
    // a link put in a note's place after the last look
    std::fs::remove_file(m.path("in.md")).unwrap();
    std::os::unix::fs::symlink(m.0.join("secret.md"), m.path("in.md")).unwrap();
    assert!(i.note(&v, "in.md", &same).is_none());
}

#[test]
fn keys_do_not_leave() {
    let m = Made::new("keys");
    m.put("a.md", "# About KEY\n#KEY [[KEY]] the KEY is here");
    m.put("KEY.md", "x");
    let scrub = |s: &str| s.replace("KEY", "***").replace("key", "***");
    let (mut i, v) = (Index::new(), m.vault());
    i.look(&v.files().0, &scrub);
    let part = i.part(None, 0);
    let one = i.note(&v, "a.md", &scrub).unwrap();
    assert!(!format!("{part}{one}").to_lowercase().contains("key"), "{part}\n{one}");
    assert_eq!(text(&parse(&one), "redacted"), "true", "a window must not write this text back");
    // nor is there anything a guess at the key could be held against
    assert_eq!((text(&parse(&one), "editable"), text(&parse(&one), "version")), ("false".into(), "".into()));
    assert_eq!(paths(&parse(&part)), ["a.md"]);
}

/// Five thousand notes in 50 folders, each linking to eight: loaded in parts that hold together while a note changes
/// between two of them.
#[test]
fn five_thousand_notes_come_in_parts() {
    let m = Made::new("many");
    let name = |n: usize| format!("Folder {:02}/Note {n}", n % 50);
    for n in 0..5000 {
        let links: Vec<String> = (1..=8).map(|k| format!("[[{}]]", name((n * k + 7) % 5000))).collect();
        m.put(&format!("{}.md", name(n)), &format!("# Title {n}\n#tag{} {}\n{}", n % 20, links.join(" "), "words ".repeat(200)));
    }
    let mut i = Index::new();
    m.look(&mut i);
    let (mut have, mut after, mut parts) = (BTreeMap::new(), 0, 0);
    loop {
        let line = i.part(Some(&i.id), after);
        assert!(line.len() < PART_BYTES + (64 << 10), "{}", line.len());
        let v = parse(&line);
        assert!(items(&v, "notes").len() <= PART_NOTES);
        for n in items(&v, "notes") {
            have.insert(text(n, "path"), text(n, "title"));
        }
        for gone in strings(&v, "removed") {
            have.remove(&gone);
        }
        assert!(number(&v, "last") > after);
        after = number(&v, "last");
        parts += 1;
        if parts == 3 {
            // the first is already told of, the last is not yet
            m.put(&format!("{}.md", name(0)), "# Changed 0\n");
            std::fs::remove_file(m.path(&format!("{}.md", name(50)))).unwrap();
            std::fs::remove_file(m.path(&format!("{}.md", name(4999)))).unwrap();
            m.look(&mut i);
        }
        if text(&v, "more") == "false" {
            break;
        }
    }
    assert!(parts > 9, "{parts}");
    let on_disk: BTreeMap<String, String> = m.vault().notes().into_iter().map(|n| (n.path, n.title)).collect();
    assert_eq!((have.len(), &have[&format!("{}.md", name(0))][..]), (4998, "Changed 0"));
    assert!(have == on_disk);
}

/// The index follows links as the vault's own tools do, also where a link could mean several notes.
#[test]
fn links_mean_what_her_own_tools_say() {
    let m = Made::new("same");
    for (n, (path, body)) in
        [("a/Tea.md", "x"), ("b/Tea.md", "[[Tea]]"), ("c/x.md", "# Tea\n[[Tea]] [[b/tea]]"), ("d.md", "[[Tea]] [[x]]")].iter().enumerate()
    {
        m.put(path, body);
        let f = std::fs::File::options().write(true).open(m.path(path)).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + n as u64 / 2)).unwrap();
    }
    let mut i = Index::new();
    m.look(&mut i);
    let notes = m.vault().notes();
    for n in &notes {
        let linked: Vec<&String> = i.rows.iter().filter(|(_, r)| r.links.contains(&n.path)).map(|(p, _)| p).collect();
        assert_eq!(linked, crate::vault::backlinks(&notes, &n.path).iter().collect::<Vec<_>>(), "{}", n.path);
    }
}
