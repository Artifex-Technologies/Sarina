//! The vault where the Go build's fixture does not go (docs/RUST_PORT.md "Differences from Go"): a note is never
//! written out of the vault through a folder still to be made, the link lookup made once answers as the walk it
//! replaced, a write hands back the notes it read, and vault_read reads a long note whole with `offset`. Made-up vaults.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{names, shown, Top};
use sarina::gotext;
use sarina::vault::write::Unchanged;
use sarina::vault::{self, Note, Resolver, Vault, ERR_OUTSIDE};
use serde_json::{json, Value};

#[test]
fn a_note_is_never_written_out_of_the_vault_through_a_folder_still_to_be_made() {
    let top = Top::new("vault-path");
    let root = top.dir("vault");
    let outside = top.dir("outside");
    std::fs::create_dir_all(root.join("Lessons")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("Out")).unwrap();
    std::os::unix::fs::symlink(top.0.join("not-there"), root.join("Dead")).unwrap();
    std::os::unix::fs::symlink("Lessons", root.join("In")).unwrap();
    std::os::unix::fs::symlink("Loop", root.join("Loop")).unwrap();
    let v = Vault::open(root.to_str().unwrap()).unwrap();
    for name in ["Out/Note", "Out/new/Note", "Out/a/b/Note", "Dead/Note", "Dead/new/Note", "Loop/new/Note", "In/../../x/Note"] {
        assert_eq!(v.safe_path(name), Err(ERR_OUTSIDE.to_string()), "{name}");
        assert_eq!(v.write(None, name, "text", "create", "2026-12-09").map(|r| r.path), Err(ERR_OUTSIDE.to_string()), "{name}");
    }
    assert!(names(&outside).is_empty(), "something was made outside the vault: {:?}", names(&outside));
    assert!(std::fs::symlink_metadata(top.0.join("not-there")).is_err());

    // folders that do not exist yet are made inside the vault, below a link that stays inside too
    for (name, file) in [
        ("Lessons/new/Note", "Lessons/new/Note.md"),
        ("Brand/New/Note", "Brand/New/Note.md"),
        ("In/deep/er/Note", "Lessons/deep/er/Note.md"),
    ] {
        assert_eq!(v.safe_path(name).map(|p| p.0), Ok(format!("{name}.md")));
        let r = v.write(None, name, "text", "create", "2026-12-09").unwrap();
        assert!(r.created && r.path == format!("{name}.md"));
        assert!(std::fs::read_to_string(root.join(file)).unwrap().ends_with("\n\ntext\n"), "{file}");
    }
    assert_eq!(std::fs::metadata(root.join("Brand/New")).unwrap().permissions().mode() & 0o777, 0o755 & !umask());
    // no copy is left beside a note, and an existing note in a linked folder is appended to where it is
    assert_eq!(names(&root.join("Lessons/new")), ["Note.md"]);
    v.write(None, "In/new/Note", "more", "append", "2026-12-10").unwrap();
    assert!(std::fs::read_to_string(root.join("Lessons/new/Note.md")).unwrap().ends_with("text\n\nmore\n"));
}

#[test]
fn a_link_inside_the_vault_gives_the_owners_notes_no_second_name() {
    let top = Top::new("vault-owner");
    let root = top.dir("vault");
    top.write("vault/Playbooks/Pentest.md", "the owner's\n");
    top.write("vault/Persona.md", "the owner's\n");
    top.write("vault/.git/config", "[core]\n");
    std::fs::create_dir_all(root.join("Lessons")).unwrap();
    std::os::unix::fs::symlink("Playbooks", root.join("Mine")).unwrap();
    std::os::unix::fs::symlink(".", root.join("Here")).unwrap();
    std::os::unix::fs::symlink(".git", root.join("Repo")).unwrap();
    std::os::unix::fs::symlink("Lessons", root.join("In")).unwrap();
    let v = Vault::open(root.to_str().unwrap()).unwrap();
    for (name, mode) in [
        ("Mine/Pentest", "append"),
        ("Mine/Pentest", "replace"),
        ("Mine/New", "create"),
        ("Mine/deeper/New", "create"),
        ("Here/Persona", "replace"),
        ("Here/Home", "create"),
        ("Here/playbooks/New", "create"),
        ("In/../Mine/New", "create"),
    ] {
        let e = v.write(None, name, "text", mode, "2026-12-09").map(|r| r.path).unwrap_err();
        assert!(e.contains("belongs to the owner") || e == ERR_OUTSIDE, "{name} ({mode}): {e}");
    }
    for name in ["Repo/hooks/x", "Repo/x", "Here/Repo/x"] {
        assert_eq!(v.write(None, name, "text", "create", "2026-12-09").map(|r| r.path), Err(ERR_OUTSIDE.to_string()), "{name}");
    }
    assert_eq!(names(&root.join("Playbooks")), ["Pentest.md"]);
    assert_eq!(std::fs::read_to_string(root.join("Playbooks/Pentest.md")).unwrap(), "the owner's\n");
    assert_eq!(std::fs::read_to_string(root.join("Persona.md")).unwrap(), "the owner's\n");
    assert_eq!(names(&root.join(".git")), ["config"]);
    assert!(std::fs::symlink_metadata(root.join("Home.md")).is_err());
    // a link to a folder that is Sarina's to write still works, under either name
    v.write(None, "In/Note", "text", "create", "2026-12-09").unwrap();
    v.write(None, "Here/Lessons/Other", "text", "create", "2026-12-09").unwrap();
    assert_eq!(names(&root.join("Lessons")), ["Note.md", "Other.md"]);
}

/// A note as a program keeps it (`Vault::change`, the tarot add-on's notes) is held to the rules of `vault_write` about its
/// place, and leaves alone what is no note: a pipe, a link, text that is not UTF-8.
#[test]
fn a_programs_own_note_keeps_every_rule_of_a_vault_write() {
    let top = Top::new("vault-change");
    let root = top.dir("vault");
    let outside = top.dir("outside");
    top.write("vault/Persona.md", "the owner's\n");
    top.write("vault/Playbooks/Pentest.md", "the owner's\n");
    top.write("vault/.git/config", "[core]\n");
    top.write("outside/Mine.md", "mine\n");
    for (to, at) in [(outside.as_path(), "Out"), ("Playbooks".as_ref(), "Mine"), (".git".as_ref(), "Git"), ("nowhere".as_ref(), "Dead")] {
        std::os::unix::fs::symlink(to, root.join(at)).unwrap();
    }
    std::fs::create_dir_all(root.join("Own")).unwrap();
    std::os::unix::fs::symlink(outside.join("Mine.md"), root.join("Own/Link.md")).unwrap();
    std::fs::write(root.join("Own/Latin.md"), b"caf\xe9").unwrap();
    assert!(std::process::Command::new("/usr/bin/mkfifo").arg(root.join("Own/Pipe.md")).status().unwrap().success());
    let v = Vault::open(root.to_str().unwrap()).unwrap();
    let wait = Duration::from_millis(50);
    for name in [
        "Out/Note",
        "Out/new/Note",
        "Dead/Note",
        "../Note",
        "Persona",
        "Playbooks/Pentest",
        "Playbooks/New",
        "Mine/Pentest",
        "Git/config",
        ".git/Note",
        "Own/Link",
        "Own/Latin",
        "Own/Pipe",
    ] {
        let got = v.change(name, wait, &|_| Some("changed".into()));
        assert!(matches!(got, Err(Unchanged::Refused(_))), "{name}: {got:?}");
    }
    assert_eq!((names(&outside), std::fs::read_to_string(outside.join("Mine.md")).unwrap()), (vec!["Mine.md".into()], "mine\n".into()));
    assert_eq!((names(&root.join("Playbooks")), names(&root.join(".git"))), (vec!["Pentest.md".into()], vec!["config".into()]));
    assert_eq!(std::fs::read(root.join("Own/Latin.md")).unwrap(), b"caf\xe9");

    // a new note and its folders are made with the modes of any other, and nothing is left beside it
    let mode = |name: &str| std::fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777;
    v.change("New/er/Note", wait, &|old| Some(format!("{old}one\n"))).unwrap();
    assert_eq!((mode("New/er"), mode("New/er/Note.md")), (0o755 & !umask(), 0o644 & !umask()));
    // one that exists is given as it is and keeps its mode; None, and the same text, leave it alone
    let file = root.join("New/er/Note.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    v.change("New/er/Note", wait, &|old| Some(format!("{old}two\n"))).unwrap();
    assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), mode("New/er/Note.md")), ("one\ntwo\n", 0o600));
    let written = std::fs::metadata(&file).unwrap().modified().unwrap();
    v.change("New/er/Note", wait, &|_| None).unwrap();
    v.change("New/er/Note", wait, &|old| Some(old.to_owned())).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), written);
    let large = v.change("New/er/Note", wait, &|_| Some("x".repeat(vault::MAX_NOTE_BYTES as usize + 1)));
    assert!(matches!(large, Err(Unchanged::Refused(_))), "{large:?}");

    // a folder somebody else writes in: not written without the lock, and worth another try
    let held = sarina::dirlock::exclusive(root.join("New/er").to_str().unwrap().as_bytes()).unwrap();
    let busy = v.change("New/er/Note", wait, &|_| Some("changed".into()));
    assert!(matches!(busy, Err(Unchanged::Later(_))), "{busy:?}");
    drop(held);
    assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), names(&root.join("New/er"))), ("one\ntwo\n", vec!["Note.md".into()]));
}

#[test]
fn a_new_vault_is_not_begun_through_links_that_lead_nowhere() {
    let top = Top::new("vault-init");
    let root = top.dir("vault");
    for name in ["Home.md", ".gitignore", "Lessons", ".git"] {
        std::os::unix::fs::symlink(top.0.join(format!("planted-{name}")), root.join(name)).unwrap();
    }
    let v = Vault::open(root.to_str().unwrap()).unwrap();
    let made = v.init("2026-12-09").unwrap();
    assert!(!made.iter().any(|m| ["Home.md", ".gitignore", "Lessons/"].contains(&m.as_str())), "{made:?}");
    assert!(made.contains(&"Inbox/".to_string()), "{made:?}");
    let planted: Vec<String> = names(&top.0).into_iter().filter(|n| n.starts_with("planted-")).collect();
    assert!(planted.is_empty(), "made through a link: {planted:?}");
    // a vault without them gets its files, with the mode they always had
    let fresh = top.dir("fresh");
    let made = Vault::open(fresh.to_str().unwrap()).unwrap().init("2026-12-09").unwrap();
    assert!(made.contains(&"Home.md".to_string()) && made.contains(&".gitignore".to_string()), "{made:?}");
    assert!(std::fs::read_to_string(fresh.join("Home.md")).unwrap().contains("# Home\n"));
    assert_eq!(std::fs::metadata(fresh.join("Home.md")).unwrap().permissions().mode() & 0o777, 0o644 & !umask());
}

fn umask() -> u32 {
    // SAFETY: the process's file mode mask, read by setting it and setting it back
    unsafe {
        let m = libc::umask(0o022);
        libc::umask(m);
        m as u32
    }
}

#[test]
fn eval_existing_follows_what_exists_and_refuses_what_does_not_resolve() {
    let top = Top::new("eval-existing");
    let base = top.0.to_str().unwrap().to_owned();
    top.dir("real/sub");
    top.write("real/file", "x");
    std::os::unix::fs::symlink(top.0.join("real"), top.0.join("link")).unwrap();
    std::os::unix::fs::symlink(top.0.join("gone"), top.0.join("dead")).unwrap();
    let eval = |rel: &str| sarina::gopath::eval_existing(format!("{base}/{rel}").as_bytes()).map(|p| shown(&p));
    assert_eq!(eval("real/sub"), Ok(format!("{base}/real/sub")));
    assert_eq!(eval("link/sub"), Ok(format!("{base}/real/sub")));
    assert_eq!(eval("link/new/deeper/x"), Ok(format!("{base}/real/new/deeper/x")));
    assert_eq!(eval("new/x"), Ok(format!("{base}/new/x")));
    assert_eq!(eval("real/file/x"), Ok(format!("{base}/real/file/x")), "a file in the way is for the write to refuse");
    assert!(eval("dead").is_err());
    assert!(eval("dead/new/x").is_err());
}

// ---- links: one lookup for all, with the answers of the walk it replaced --------------------------------------------

/// The walk the lookup replaced (Go's `Resolve`, as it was ported): every note looked at for every link.
fn resolve_by_walking(notes: &[Note], target: &str) -> String {
    let s = gotext::trim_space(target).trim_start_matches('/');
    let t = gotext::to_lower(s.strip_suffix(".md").unwrap_or(s));
    for n in notes {
        let p = gotext::to_lower(n.path.strip_suffix(".md").unwrap_or(&n.path));
        if p == t || p.ends_with(&format!("/{t}")) {
            return n.path.clone();
        }
    }
    let want = gotext::trim_space(target.strip_suffix(".md").unwrap_or(target));
    for n in notes {
        if gotext::equal_fold(gotext::trim_space(&n.title), want) {
            return n.path.clone();
        }
    }
    String::new()
}

fn note(path: &str, title: &str, links: &[&str]) -> Note {
    Note { path: path.into(), title: title.into(), links: links.iter().map(|l| l.to_string()).collect(), ..Note::default() }
}

/// A made-up vault of some hundred notes, with what makes a link ambiguous: one file name in several folders, a title
/// that is another note's path, titles that differ only by case or by a letter `EqualFold` folds.
fn made_up_notes() -> Vec<Note> {
    let folders = ["Lessons", "Projects", "Entities", "Archive/Lessons", "Archive/2025/Projects", "Daily", "a/b/c/d"];
    let mut notes = Vec::new();
    for i in 0..420 {
        let folder = folders[i % folders.len()];
        let name = match i % 6 {
            0 => format!("Note {}", i % 40),
            1 => format!("note {}", i % 25),
            2 => format!("Ünïcode {}", i % 9),
            3 => format!("Plan.{}", i % 11),
            4 => format!("x{}", i % 3),
            _ => format!("Topic {i}"),
        };
        let title = match i % 7 {
            0 => format!("Lessons/Note {}", i % 40),
            1 => format!("  Topic {}  ", (i * 3) % 420),
            2 => "İstanbul".to_string(),
            3 => "ſtrasse K".to_string(),
            4 => format!("NOTE {}", i % 25),
            _ => name.clone(),
        };
        notes.push(note(&format!("{folder}/{name}.md"), &title, &[]));
    }
    notes.push(note("Home.md", "Home", &[]));
    notes.push(note("Top.md", "Lessons/Top", &[]));
    notes.push(note("odd/.md", "", &[]));
    notes
}

fn made_up_targets(notes: &[Note]) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for (i, n) in notes.iter().enumerate() {
        let stem = n.path.strip_suffix(".md").unwrap_or(&n.path);
        let file = &stem[stem.rfind('/').map_or(0, |at| at + 1)..];
        targets.extend([
            n.path.clone(),
            stem.to_uppercase(),
            file.to_string(),
            format!("/{stem}"),
            format!("  {file}.md  "),
            n.title.clone(),
            n.title.to_lowercase(),
            format!("{}.md", n.title),
        ]);
        if let Some((_, tail)) = stem.split_once('/') {
            targets.push(tail.to_string());
            targets.push(format!("//{tail}"));
        }
        if i % 50 == 0 {
            targets.push(format!("nothing like {i}"));
        }
    }
    for t in [
        "",
        " ",
        "/",
        ".md",
        "md",
        "Lessons",
        "Lessons/",
        "istanbul",
        "i̇stanbul",
        "İSTANBUL",
        "strasse k",
        "STRASSE K",
        "ſtrasse k",
        "b/c/d/x0",
        "c/d/X1.MD",
    ] {
        targets.push(t.to_string());
    }
    targets
}

#[test]
fn the_link_lookup_answers_as_the_walk_did() {
    let notes = made_up_notes();
    let names = Resolver::new(&notes);
    let targets = made_up_targets(&notes);
    assert!(targets.len() > 3000);
    let mut found = 0;
    for t in &targets {
        let want = resolve_by_walking(&notes, t);
        assert_eq!(names.resolve(t), want, "[[{t}]]");
        found += usize::from(!want.is_empty());
    }
    assert!(found > 2500 && found < targets.len(), "{found} of {}", targets.len());

    // the rules, each on its own
    let notes = [
        note("Archive/Lessons/Foo.md", "Old foo", &[]),
        note("Lessons/Foo.md", "Bar", &[]),
        note("Lessons/Bar.md", "Something", &[]),
        note("Entities/City.md", "İstanbul", &[]),
        note("Entities/Road.md", "ſtrasse", &[]),
    ];
    let names = Resolver::new(&notes);
    assert_eq!(names.resolve("Foo"), "Archive/Lessons/Foo.md", "one file name in two folders: the first note in the list");
    assert_eq!(names.resolve("Lessons/Foo"), "Archive/Lessons/Foo.md", "a link with a folder matches a deeper path");
    assert_eq!(names.resolve("/lessons/foo.md"), "Archive/Lessons/Foo.md");
    assert_eq!(names.resolve("Bar"), "Lessons/Bar.md", "a path before a title, whichever note comes first");
    assert_eq!(names.resolve("old FOO"), "Archive/Lessons/Foo.md");
    assert_eq!(names.resolve("istanbul"), "", "EqualFold does not fold a dotted capital I to i");
    assert_eq!(names.resolve("İSTANBUL"), "Entities/City.md");
    assert_eq!(names.resolve("STRASSE"), "Entities/Road.md", "EqualFold folds a long s to s");
    assert_eq!(names.resolve("essons/Foo"), "");
}

#[test]
fn links_are_looked_up_once_however_many_there_are() {
    // 4,000 notes with three links each: the walk lower-cased every path for every link (some hundred million strings)
    let mut notes = Vec::new();
    for i in 0..4000usize {
        let links = [
            format!("Note {}", (i * 7 + 1) % 4000),
            format!("Folder {}/Note {}", (i * 13) % 4000 % 50, (i * 13) % 4000),
            format!("no such note {i}"),
        ];
        let refs: Vec<&str> = links.iter().map(String::as_str).collect();
        let mut n = note(&format!("Folder {}/Note {i}.md", i % 50), &format!("Title {i}"), &refs);
        n.body = format!("thing {i} about widgets");
        n.front.insert("created".into(), "2026-01-01".into());
        notes.push(n);
    }
    let started = Instant::now();
    let problems = vault::lint(&notes);
    assert_eq!(problems.len(), 4000, "one broken link a note, no orphan");
    assert_eq!(vault::backlinks(&notes, "Folder 1/Note 1.md"), ["Folder 0/Note 0.md", "Folder 27/Note 3077.md"]);
    assert!(!vault::search(&notes, "widgets thing 17", 8).is_empty());
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}

#[test]
fn a_write_hands_back_the_notes_it_read_with_the_new_note_among_them() {
    let top = Top::new("vault-write-notes");
    let root = top.dir("vault");
    top.write("vault/Lessons/Old.md", "---\ncreated: 2026-01-01\n---\n\n# Old\n");
    let v = Vault::open(root.to_str().unwrap()).unwrap();
    let r = v.write(None, "Lessons/Fresh", "# Fresh start\n\n[[Fresh]] [[Fresh start]] [[Old]] [[Olde]]", "create", "2026-12-09").unwrap();
    assert_eq!(r.broken_links, ["Olde"], "a note's links to itself, by name and by title, are not broken");
    let mut paths: Vec<&str> = r.notes.iter().map(|n| n.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["Lessons/Fresh.md", "Lessons/Old.md"]);
    assert_eq!(vault::suggest(&r.notes, "Fresh starts"), "Lessons/Fresh");
}

// ---- vault_read: the rest of a long note ---------------------------------------------------------------------------

/// Two long texts are the same (a difference is shown by its place and what is around it, not by 12,000 characters).
#[track_caller]
fn same(got: &str, want: &str) {
    if got != want {
        let at = got.chars().zip(want.chars()).take_while(|(a, b)| a == b).count();
        let around = |t: &str| t.chars().skip(at.saturating_sub(40)).take(120).collect::<String>();
        panic!(
            "{} and {} characters, different from character {at}:\n got: {:?}\nwant: {:?}",
            got.chars().count(),
            want.chars().count(),
            around(got),
            around(want)
        );
    }
}

#[test]
fn vault_read_reads_a_long_note_whole_with_offset() {
    common::alone::alone!(); // SARINA_VAULT belongs to the whole process
    let top = Top::new("vault-read");
    let root = top.dir("vault");
    // as long as one vault_write may make a note
    let body: String = (0..12_000).map(|i| ['a', 'é', '語', '\n', 'z'][i % 5]).collect();
    let total = body.chars().count();
    assert!(total == sarina::vault::write::MAX_NOTE_CHARS && body.len() > total && body.ends_with('z'));
    top.write("vault/Lessons/Long.md", format!("---\ncreated: 2026-01-01\n---\n\n{body}\n"));
    top.write("vault/Lessons/Short.md", "---\ncreated: 2026-01-01\n---\n\nshort [[Long]]\n");
    std::env::set_var("SARINA_VAULT", &root);
    let tools = sarina::vault::tools::tools();
    std::env::remove_var("SARINA_VAULT");
    let read = tools.iter().find(|t| t.spec.name == "vault_read").expect("vault_read");
    let vault_dir = root.to_str().unwrap().to_owned();
    let tc = sarina::tools::registry::Context {
        environ: Some(Arc::new(move || vec![format!("SARINA_VAULT={vault_dir}").into_bytes()])),
        ..Default::default()
    };
    let call = |args: Value| match &sarina::gojson::unmarshal_any(args.to_string().as_bytes()).0 {
        sarina::goany::Any::Object(m) => (read.handler)(m, &tc),
        _ => panic!("arguments"),
    };

    let part = |from: usize, to: usize| body.chars().skip(from).take(to - from).collect::<String>();
    let first = call(json!({"path": "Long"}));
    assert_eq!(first.error, None);
    same(
        &first.content,
        &format!(
            "Lessons/Long.md\n\n{}\n[cut: the note is longer; read on with offset 6000]\nLinked from: Lessons/Short.md",
            part(0, 6000)
        ),
    );

    // the offset is in characters, so the rest starts where the first part ended, never inside a character
    let second = call(json!({"path": "Long", "offset": 6000}));
    assert_eq!(second.error, None);
    same(&second.content, &format!("Lessons/Long.md (from character 6000)\n\n{}\n\nLinked from: Lessons/Short.md", part(6000, total)));
    assert!(!second.content.contains("[cut"), "the note's last line end is not a part to come back for");
    same(&format!("{}{}", part(0, 6000), part(6000, total)), &body);

    // a part from the middle says where the next one starts; a number as text is read as one
    let middle = call(json!({"path": "Long", "offset": "100"}));
    same(
        &middle.content,
        &format!("Lessons/Long.md (from character 100)\n\n{}\n[cut: the note is longer; read on with offset 6100]\nLinked from: Lessons/Short.md", part(100, 6100)),
    );
    same(&call(json!({"path": "Long", "offset": 0})).content, &first.content);
    same(&call(json!({"path": "Long", "offset": -5})).content, &first.content);
    for past in [total, total + 1, usize::MAX >> 12] {
        let out = call(json!({"path": "Long", "offset": past}));
        assert_eq!(
            out.error,
            Some(sarina::tools::registry::ToolError::Failed(format!("Lessons/Long.md has {total} characters: nothing at offset {past}"))),
        );
    }
    // a short note is as it was, and the model is told of `offset` in as few bytes as it takes
    let short = call(json!({"path": "Short"})).content;
    assert!(
        short.starts_with("Lessons/Short.md\n\nshort [[Long]]\n")
            && short.ends_with("\nLinks to: Lessons/Long.md")
            && !short.contains("[cut"),
        "{short}"
    );
    let spec = read.spec.to_json().unwrap();
    assert!(spec.contains(r#""properties":{"offset":{"type":"integer"},"path":{"#), "{spec}");
    assert!(spec.contains(r#""required":["path"]"#));
}
