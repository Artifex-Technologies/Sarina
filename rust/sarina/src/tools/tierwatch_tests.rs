use super::*;

/// A folder of this test's own in the made-up home.
fn folder(name: &str) -> PathBuf {
    let home = crate::testguard::home_bytes();
    let dir = Path::new(std::ffi::OsStr::from_bytes(&home)).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn env(of: &[(&str, &Path)]) -> Vec<Vec<u8>> {
    of.iter().map(|(name, dir)| [name.as_bytes(), b"=", dir.as_os_str().as_bytes()].concat()).collect()
}

/// A watch of which the person's lines are kept.
fn watch(env: &[Vec<u8>], home: &Path) -> (TierWatch, Arc<Mutex<Vec<String>>>) {
    let said = Arc::new(Mutex::new(Vec::new()));
    let log = said.clone();
    let tell: Tell = Arc::new(move |line| log.lock().unwrap().push(line.to_owned()));
    (TierWatch::start(env, home.as_os_str().as_bytes(), "the test".into(), Some(tell)), said)
}

/// A line runs on over a `\` at its end, and over an open quote when it names a variable.
#[test]
fn a_line_goes_on_where_a_reader_joins_it() {
    for (text, want) in [
        ("A=1\nB=2", vec!["A=1", "B=2"]),
        ("A=1\n\nB=2\n", vec!["A=1", "", "B=2"]),
        ("A=\\\n1\nB=2\\", vec!["A=\\\n1", "B=2\\"]),
        ("SARINA_ACCESS_\\\nTIER=\"\\\n\n3\"\nB=2\n", vec!["SARINA_ACCESS_\\\nTIER=\"\\\n\n3\"", "B=2"]),
        // both kinds are counted, so it may go on too far, and never not far enough for a number
        ("SARINA_ACCESS_TIER='\"\n3'\nB=\"\n2\"\n", vec!["SARINA_ACCESS_TIER='\"\n3'\nB=\"", "2\""]),
        ("SARINA_ACCESS_TIER=\"\nB=2\n", vec!["SARINA_ACCESS_TIER=\"\nB=2"]),
        // no quote of a value
        ("A=\"\n3\"\n", vec!["A=\"", "3\""]),
        ("# don't set SARINA_ACCESS_TIER\nB=2\n", vec!["# don't set SARINA_ACCESS_TIER", "B=2"]),
    ] {
        let want: Vec<&[u8]> = want.iter().map(|line| line.as_bytes()).collect();
        assert!(lines(text.as_bytes()) == want, "{text:?}");
    }
    // however long it is
    let start = std::time::Instant::now();
    for text in ["SARINA_ACCESS_TIER=\"\n".repeat(1 << 15), "\\\n".repeat(1 << 19), "\n".repeat(1 << 20) + "SARINA_ACCESS_TIER"] {
        lines(text.as_bytes());
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
}

/// Which change of a file is a raise.
#[test]
fn what_gives_more() {
    let seen = |kind, path: &str, text: &str| Seen { text: Some(text.into()), ..Seen::missing(Path::new(path), kind) };
    let (settings, start_up) = ((Kind::Settings, "/h/sarina.env"), (Kind::StartUp, "/h/.profile"));
    let (unit, hers) = ((Kind::Unit, "/h/systemd/user/a.service"), (Kind::Unit, "/h/systemd/user/sarina.service.d/a.conf"));
    let every = (Kind::Unit, "/h/systemd/user/service.d/a.conf");
    for ((kind, path), before, now, what) in [
        (settings, "", "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1"),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=2", "SARINA_ACCESS_TIER=2"),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1 ", "a new line with SARINA_ACCESS_TIER"),
        (settings, "SARINA_ACCESS_TIER=\"2\"", "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1"),
        // a comment gives nothing, unless something reads on in it: systemd after a carriage return, and after a `\` some
        (settings, "SARINA_ACCESS_TIER=2", "#SARINA_ACCESS_TIER=2", "another line with SARINA_ACCESS_TIER counts"),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1\n#SARINA_ACCESS_TIER=3", ""),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1\n# x\rSARINA_ACCESS_TIER=3", "a new line with SARINA_ACCESS_TIER"),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1\n# x \\\nSARINA_ACCESS_TIER=3", "a new line with SARINA_ACCESS_TIER"),
        (start_up, "", "# SARINA_ACCESS_TIER=3", "SARINA_ACCESS_TIER"),
        (
            settings,
            "SARINA_ACCESS_TIER=3\nSARINA_ACCESS_TIER=1",
            "SARINA_ACCESS_TIER=3\n#SARINA_ACCESS_TIER=1",
            "another line with SARINA_ACCESS_TIER counts",
        ),
        // the lowest that was there is the one that counts, for a reader may take the first line or the last
        (
            settings,
            "SARINA_ACCESS_TIER=2\nSARINA_ACCESS_TIER=1",
            "SARINA_ACCESS_TIER=2\nSARINA_ACCESS_TIER=1\nSARINA_ACCESS_TIER=2",
            "another line with SARINA_ACCESS_TIER counts",
        ),
        (settings, "SARINA_ACCESS_TIER=3\nSARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=3", "another line with SARINA_ACCESS_TIER counts"),
        (settings, "SARINA_ACCESS_TIER=1", "SARINA_ACCESS_TIER=1\nSARINA_ACCESS_TIER=0\nSARINA_ACCESS_TIER=1", ""),
        (settings, "SARINA_SERVICE_TOKEN=x", "SARINA_SERVICE_TOKEN=y", "a new line with SARINA_SERVICE_TOKEN"),
        (
            settings,
            "SARINA_SERVICE_TOKEN=x\nSARINA_SERVICE_PERMIT_SHELL=0",
            "SARINA_SERVICE_TOKEN=x",
            "PERMIT_WRITE or SARINA_SERVICE_TOKEN counts now",
        ),
        (settings, "X=1", "X=sarina --unsafe", ""),
        (settings, "SARINA_ACCESS_TIER=2", "SARINA_ACCESS_TIER=0", ""),
        (settings, "SARINA_ACCESS_TIER=2\n# SARINA_ACCESS_TIER", "SARINA_ACCESS_TIER=2", ""),
        (start_up, "", "SARINA_ACCESS_TIER=0", "SARINA_ACCESS_TIER=0"),
        (start_up, "", "export SARINA_\"ACCESS\"_TIER=1", "a new line with SARINA_ACCESS_TIER"),
        (start_up, "", "sarina chat -token x", "a new line with sarina and --token"),
        (start_up, "sarina chat", "sarina \\\n --unsafe", "a new line with sarina and --unsafe"),
        (start_up, "", "other --unsafe; sarina chat unsafe", "a new line with sarina and --unsafe"),
        (start_up, "", "EnvironmentFile=/x ExecStart=sarina", ""),
        (hers, "", "EnvironmentFile = x", "a new line with Environment"),
        (hers, "", "[Service]\nExec\\\nStart=x", "a new line with ExecStart"),
        (every, "", "EnvironmentFile=x", "a new line with Environment"),
        (hers, "ExecStart=x", "ExecStart=x\nRestart=no", ""),
        (unit, "", "ExecStart=sarina x\nEnvironmentFile=x", "a new line with EnvironmentFile"),
        // the line was there, that it is hers is new
        (unit, "EnvironmentFile=x\nExecStart=y", "EnvironmentFile=x\nExecStart=sarina", "a new line with EnvironmentFile"),
        (unit, "", "ExecStart=sarina x\nEnvironment=A=1", ""),
        (unit, "", "ExecStart=y\nEnvironmentFile=x", ""),
    ] {
        let raise = Raise::between(&seen(kind, path, now), &seen(kind, path, before), |_| true);
        let told = raise.map(|r| Vec::from_iter(r.what).join(", ")).unwrap_or_default();
        assert!(told.contains(what) && told.is_empty() == what.is_empty(), "{path} {before:?} {now:?}: {told}");
        // a token is not shown
        assert!(!told.contains("=y"), "{told}");
    }
    let without = Raise::between(&seen(settings.0, settings.1, ""), &seen(settings.0, settings.1, "SARINA_ACCESS_TIER=1"), |_| false);
    assert!(without.is_none());
}

/// Every place a part of Sarina, a session or a login shell reads, under each home and settings folder.
#[test]
fn every_place_is_looked_at() {
    let top = folder("tier-watch-places");
    let dirs = [("HOME", "h"), ("XDG_CONFIG_HOME", "c"), ("XDG_DATA_HOME", "d"), ("XDG_RUNTIME_DIR", "r"), ("ZDOTDIR", "z")];
    let mut env: Vec<_> = dirs.iter().flat_map(|(name, dir)| env(&[(name, &top.join(dir))])).collect();
    env.push(format!("XDG_DATA_DIRS=/usr/share:{0}/h/nix/share:relative:{0}/other", top.display()).into());
    env.push(format!("XDG_CONFIG_DIRS={}/h/xdg:/etc/xdg", top.display()).into());
    let raise = |place: &str| {
        put(&top.join(place), "SARINA_ACCESS_TIER=3\n");
        top.join(place)
    };
    for place in [
        "c/labyrinth/sarina.env",
        "h/.config/labyrinth/sarina.env",
        "me/.config/labyrinth/sarina.env",
        "h/.sarina/sarina.env",
        "me/.sarina/sarina.env",
        "c/uwsm/env",
        "c/uwsm/env-hyprland",
        "c/environment.d/x.conf",
        "c/systemd/user.conf",
        "c/systemd/user.conf.d/x.conf",
        "c/systemd/user/x.service",
        "c/systemd/user/x.service.d/x.conf",
        "c/systemd/user/x.socket",
        "c/systemd/user/socket.d/x.conf",
        "c/systemd/user.control/x.service",
        "c/systemd/user.attached/x.service",
        "d/systemd/user/x.service",
        "me/.local/share/systemd/user/x.service",
        "h/.local/share/flatpak/exports/share/systemd/user/service.d/x.conf",
        "h/nix/share/systemd/user/x.service",
        "h/xdg/systemd/user/x.service",
        "r/systemd/transient/x.service",
        "r/systemd/generator.late/x.service",
        "c/fish/config.fish",
        "c/fish/fish_variables",
        "c/fish/conf.d/x.fish",
        "c/fish/functions/x.fish",
        "d/fish/vendor_conf.d/x.fish",
        "h/.bashrc",
        "h/.pam_environment",
        "me/.profile",
        "z/.zshrc",
    ] {
        let (before, lines) = watch(&env, &top.join("me"));
        let path = raise(place);
        let said = before.end().unwrap_or_default();
        assert!(said.contains(" (SARINA_ACCESS_TIER=3") && said.contains("That is undone."), "{place}: {said}");
        assert_eq!(lines.lock().unwrap().len(), 1);
        // of the settings only the line goes
        assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), place.ends_with("sarina.env").then_some(""), "{place}");
    }
    // a call that ends with a panic is looked at as well
    let (before, _) = watch(&env, &top.join("me"));
    let path = raise("h/.bashrc");
    drop(before);
    assert!(!path.exists());
    // a name that is no path from the root is no place
    assert!(Places::new(&[b"HOME=h".to_vec()], b"").files.is_empty());
}

/// The folders of units are those systemd names, as far as they are the account's own.
#[test]
fn systemd_reads_no_folder_that_is_not_looked_at() {
    let top = folder("tier-watch-units");
    let of = [
        ("HOME", &*top.join("h")),
        ("XDG_RUNTIME_DIR", &top.join("r")),
        ("XDG_CONFIG_HOME", &top.join("c")),
        ("XDG_DATA_HOME", &top.join("d")),
    ];
    let mut ask = crate::tools::exec::command("systemd-analyze");
    let out = ask.args(["--user", "unit-paths"]).env_clear().envs(of).env("PATH", "/usr/bin").output();
    let Some(out) = out.ok().filter(|out| out.status.success()) else {
        crate::cli::screen::error_line("SKIPPED: no systemd-analyze here");
        return;
    };
    let read = String::from_utf8(out.stdout).unwrap();
    let ours: Vec<&Path> = read.lines().map(Path::new).filter(|dir| dir.starts_with(&top)).collect();
    let places = Places::new(&env(&of), b"");
    assert!(ours.len() >= 8, "{read}");
    for dir in ours {
        assert!(places.folders.iter().any(|(looked, endings, _)| looked == dir && *endings == UNITS), "{dir:?}");
    }
}

/// The owner's change through another program between the look and the undoing is kept, and only the tier goes back.
#[test]
fn another_programs_change_is_not_lost() {
    let dir = folder("tier-watch-lines");
    let path = dir.join("sarina.env");
    let look = |text: &str| {
        put(&path, text);
        Seen::look(&path, Kind::Settings)
    };
    let was = look("A=1\nSARINA_ACCESS_TIER=1\nB=1\n");
    let now = look("A=1\nB=1\nSARINA_ACCESS_TIER=3\n");
    look("A=2\nB=1\nSARINA_ACCESS_TIER=3\nC=1\n");
    assert!(lines_back(&was, &now, &VARS).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "A=2\nB=1\nSARINA_ACCESS_TIER=1\nC=1\n");
    // when its lines cannot be read any more, or are another file's, nothing is written: the whole file goes back then
    let other = dir.join("other");
    let large = format!("A=2\n{}", "SARINA_ACCESS_TIER=3\n".repeat(MAX_FILE / 20));
    look(&large);
    assert!(!lines_back(&was, &now, &VARS).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), large);
    std::fs::rename(&path, &other).unwrap();
    assert!(!lines_back(&was, &now, &VARS).unwrap() && !path.exists());
    put(&other, "C=1\n");
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert!(!lines_back(&was, &now, &VARS).unwrap());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "C=1\n");
    // and nothing is left beside it
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
}

/// Of a folder with too many files, and of a file that is too large, the person hears once; what is in them is not held
/// against a command then, and none of it is moved.
#[test]
fn what_could_not_be_looked_at_is_left_alone() {
    let top = folder("tier-watch-crowd");
    let dir = top.join(".config/environment.d");
    for i in 0..=MAX_NAMES {
        put(&dir.join(format!("{i}.conf")), "SARINA_ACCESS_TIER=3\n");
    }
    put(&top.join(".bashrc"), &"\n".repeat(MAX_FILE + 1));
    let env = env(&[("HOME", &top)]);
    let (first, said) = watch(&env, Path::new(""));
    std::fs::remove_file(dir.join("0.conf")).unwrap();
    put(&top.join(".bashrc"), "export SARINA_ACCESS_TIER=1\n");
    assert_eq!(first.end(), None);
    let said = said.lock().unwrap().join("\n");
    assert!(
        said.lines().count() == 1
            && said.contains("~/.bashrc (it is larger")
            && said.contains("~/.config/environment.d (it holds too many"),
        "{said}"
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), MAX_NAMES);
    // now it can be
    let (second, said) = watch(&env, Path::new(""));
    put(&dir.join("1.conf"), "SARINA_ACCESS_TIER=4\n");
    assert!(second.end().is_some_and(|text| text.contains("~/.config/environment.d/1.conf (")) && said.lock().unwrap().len() == 1);
}

/// Both looks around a call cost next to nothing in an ordinary home.
#[test]
fn a_look_is_quick() {
    let home = folder("tier-watch-time");
    let put = |rel: String, text: String| put(&home.join(rel), &text);
    put(".config/labyrinth/sarina.env".into(), "SARINA_MADE_UP=1\n".repeat(20) + "SARINA_ACCESS_TIER=1\n");
    for (name, lines) in
        [(".bashrc", 200), (".zshrc", 600), (".profile", 30), (".config/fish/config.fish", 100), (".config/fish/fish_variables", 60)]
    {
        put(name.into(), "alias something='another thing --with words' # said\n".repeat(lines));
    }
    let unit = "[Service]\nExecStart=/usr/bin/true\nEnvironment=A=b\n".repeat(5);
    for i in 0..60 {
        put(format!("run/systemd/transient/app-{i}.service"), unit.clone());
        put(format!("run/systemd/transient/app-{i}.scope"), unit.clone());
    }
    for i in 0..40 {
        put(format!(".config/systemd/user/u{i}.service"), unit.clone());
        put(format!(".config/systemd/user/u{i}.service.d/x.conf"), unit.clone());
        put(format!(".config/fish/conf.d/f{i}.fish"), "set -gx SOMETHING 1\n".repeat(20));
    }
    let env = env(&[("HOME", &home), ("XDG_RUNTIME_DIR", &home.join("run"))]);
    let took = (0..50).map(|_| {
        let start = std::time::Instant::now();
        assert_eq!(TierWatch::start(&env, b"", "the test".into(), None).end(), None);
        start.elapsed()
    });
    let took = took.min().unwrap();
    crate::cli::screen::error_line(&format!("both looks around a call: {took:?}"));
    assert!(took < std::time::Duration::from_millis(30), "{took:?}");
}

/// What runs beside a call that looks may have done it as well, so both are named.
#[test]
fn what_runs_beside_it_is_named_too() {
    let home = folder("beside");
    let file = home.join(".config/labyrinth/sarina.env");
    put(&file, "SARINA_ACCESS_TIER=0\n");
    let vars = env(&[("HOME", &home)]);
    let at = |during: &str| TierWatch::start(&vars, home.as_os_str().as_bytes(), during.into(), Some(Arc::new(|_: &str| {})));
    let (behind, call) = (at("background command b"), at("a call of read_file"));
    put(&file, "SARINA_ACCESS_TIER=3\n");
    let text = call.end().unwrap();
    assert!(text.contains("background command b") && text.contains("a call of read_file"), "{text}");
    assert!(behind.end().is_none());
}
