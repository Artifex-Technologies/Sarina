use super::*;

struct Made(std::path::PathBuf, Vault);

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn made(name: &str) -> Made {
    let dir = std::env::temp_dir().join(format!("sarina-edit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Guides")).unwrap();
    std::fs::create_dir_all(dir.join("Playbooks")).unwrap();
    let vault = Vault::open(dir.to_str().unwrap()).unwrap();
    Made(dir, vault)
}

const OPEN: Gate = &|_| None;

fn v(text: &str) -> String {
    version(text.as_bytes())
}

fn why(r: Result<(), NotSaved>) -> String {
    match r {
        Err(NotSaved::Refused(w)) => w,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_change_is_written_as_it_came_and_only_over_what_was_read() {
    let m = made("over");
    let file = m.0.join("Guides/a.md");
    std::fs::write(&file, "one").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    // spaces at the ends, Windows line ends, no front matter: all as the person left it
    m.1.save_edit(OPEN, "Guides/a.md", &v("one"), "  two\r\n\n").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"  two\r\n\n");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    // someone else was faster
    assert_eq!(m.1.save_edit(OPEN, "Guides/a.md", &v("one"), "three"), Err(NotSaved::Changed));
    std::fs::write(&file, "hers").unwrap();
    assert_eq!(m.1.save_edit(OPEN, "Guides/a.md", &v("  two\r\n\n"), "three"), Err(NotSaved::Changed));
    assert_eq!(std::fs::read(&file).unwrap(), b"hers");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(m.1.save_edit(OPEN, "Guides/a.md", &v("hers"), "three"), Err(NotSaved::Changed), "a note that is gone is not made again");
    assert!(!file.exists());
    assert_eq!(std::fs::read_dir(m.0.join("Guides")).unwrap().count(), 0, "nothing is left behind");
}

#[test]
fn what_sarina_may_not_change_is_refused_by_every_name_it_has() {
    let m = made("protected");
    for p in ["Persona.md", "Playbooks/p.md", "free.md", "bytes.md"] {
        std::fs::write(m.0.join(p), "mine").unwrap();
    }
    std::os::unix::fs::symlink("../Persona.md", m.0.join("Guides/me.md")).unwrap();
    std::os::unix::fs::symlink("Playbooks", m.0.join("Other")).unwrap();
    for p in ["Persona.md", "Playbooks/p.md", "Guides/me.md", "Other/p.md"] {
        assert!(why(m.1.save_edit(OPEN, p, &v("mine"), "x")).contains("protected"), "{p}");
    }
    assert_eq!(why(m.1.save_edit(OPEN, "free.md", &v("mine"), " \n")), "the note would be empty");
    assert_eq!(why(m.1.save_edit(OPEN, "free.md", &v("mine"), &"x".repeat(MAX_NOTE_BYTES as usize + 1))), "the note is too long");
    let key = |t: &str| t.contains("KEY").then(|| "a key".to_owned());
    assert_eq!(why(m.1.save_edit(&key, "free.md", &v("mine"), "KEY")), "a key");
    // shown without its key, or with signs for bytes that are no text: saving that would lose them
    std::fs::write(m.0.join("free.md"), "KEY").unwrap();
    assert!(why(m.1.save_edit(&key, "free.md", &v("KEY"), "taken out")).contains("not all"));
    std::fs::write(m.0.join("bytes.md"), b"a\xffb").unwrap();
    assert!(why(m.1.save_edit(OPEN, "bytes.md", &version(b"a\xffb"), "a?b")).contains("not all"));
    for (p, has) in [("Persona.md", &b"mine"[..]), ("Playbooks/p.md", b"mine"), ("free.md", b"KEY"), ("bytes.md", b"a\xffb")] {
        assert_eq!(std::fs::read(m.0.join(p)).unwrap(), has, "{p}");
    }
}

#[test]
fn a_link_is_followed_inside_the_vault_and_never_out_of_it() {
    let m = made("links");
    let out = m.0.with_extension("outside.md");
    std::fs::write(&out, "outside").unwrap();
    std::fs::write(m.0.join("real.md"), "in").unwrap();
    std::os::unix::fs::symlink("../real.md", m.0.join("Guides/to.md")).unwrap();
    std::os::unix::fs::symlink(&out, m.0.join("Guides/out.md")).unwrap();
    m.1.save_edit(OPEN, "Guides/to.md", &v("in"), "changed").unwrap();
    assert_eq!(std::fs::read_to_string(m.0.join("real.md")).unwrap(), "changed");
    assert!(m.0.join("Guides/to.md").is_symlink(), "the link stays one");
    assert!(m.1.save_edit(OPEN, "Guides/out.md", &v("outside"), "x").is_err());
    assert!(m.1.save_edit(OPEN, "../links.outside.md", &v("outside"), "x").is_err());
    // a link left where the new copy is made is not written through
    std::os::unix::fs::symlink(&out, m.0.join("real.md.tmp")).unwrap();
    m.1.save_edit(OPEN, "real.md", &v("changed"), "again").unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "outside");
    std::fs::remove_file(&out).unwrap();
}

/// Both texts are in the vault's history, and nothing of what else waits there is committed along.
#[test]
fn the_history_keeps_the_text_before_and_after() {
    let m = made("git");
    let git = |args: &[&str]| {
        let mut c = crate::tools::exec::command("git");
        c.args(["-c", "user.name=t", "-c", "user.email=t@localhost"]).arg("-C").arg(&m.0).args(args);
        let o = c.env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    git(&["init", "-q"]);
    for p in ["Guides/a[1].md", "Guides/a1.md", "staged.md"] {
        std::fs::write(m.0.join(p), "first").unwrap();
    }
    git(&["add", "-A"]);
    git(&["commit", "-qm", "begin"]);
    // changed by hand and in no commit yet
    std::fs::write(m.0.join("Guides/a[1].md"), "by hand").unwrap();
    std::fs::write(m.0.join("Guides/a1.md"), "another").unwrap();
    std::fs::write(m.0.join("staged.md"), "waits").unwrap();
    git(&["add", "staged.md"]);
    m.1.save_edit(OPEN, "Guides/a[1].md", &v("by hand"), "in the window").unwrap();
    let said = git(&["log", "--format=%s"]);
    assert_eq!(said, "Guides/a[1].md changed in the window\nGuides/a[1].md before it was changed in the window\nbegin\n");
    assert_eq!(git(&["show", "HEAD:Guides/a[1].md"]), "in the window");
    assert_eq!(git(&["show", "HEAD~1:Guides/a[1].md"]), "by hand");
    assert_eq!(git(&["status", "--short"]), " M Guides/a1.md\nM  staged.md\n");
    // the same text again is no change
    m.1.save_edit(OPEN, "Guides/a[1].md", &v("in the window"), "in the window").unwrap();
    assert_eq!(git(&["log", "--format=%s"]), said);
}
