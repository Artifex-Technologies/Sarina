//! Brings an app forward or starts it, as a click on its icon does.
//!
//! It runs in a systemd unit of the session's own, not as a child of Sarina: with the session's environment (not Sarina's,
//! which can hold keys), outside Sarina's limits, and it stays when Sarina ends. Labyrinth's own starter (`labyrinth-launch`, what
//! the dock and the start menu use: the app's network rules, its sandbox) is asked first; without it, or when it can't, the
//! entry's command is started as it stands. Every program gets its arguments one by one; there is no shell.

use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use super::entries::{program, App};
use super::Getenv;
use crate::tools::exec::{run_group, GroupKill};

/// How long the system may take to say that an app was started.
const START_TIME: Duration = Duration::from_secs(10);
/// How long the lock state and the window list may take.
const ASK_TIME: Duration = Duration::from_secs(2);
/// The window list read at most.
const MAX_WINDOWS: u64 = 1 << 20;
/// What the two programs of systemd's need of the environment.
const ENV: &[&str] = &["PATH", "HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "LANG"];
/// Terminals, the one to take first, each with what comes before the command it runs.
const TERMINALS: &[(&str, &[&str])] = &[
    ("ghostty", &["-e"]),
    ("foot", &[]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("konsole", &["-e"]),
    ("gnome-terminal", &["--"]),
    ("xterm", &["-e"]),
];

/// Runs the program `name` of PATH: whether it ended well, and its standard output. None when it isn't there.
fn run(name: &str, args: &[String], time: Duration, getenv: Getenv) -> Option<(bool, String)> {
    let path = program(name, &getenv("PATH")).filter(|p| crate::testguard::may_run(p))?;
    let env: Vec<Vec<u8>> =
        ENV.iter().map(|k| (k, getenv(k))).filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={v}").into()).collect();
    let mut out = Vec::new();
    let mut keep = |stream: &'static str, b: &[u8]| {
        if stream == "stdout" && out.len() < 4096 {
            out.extend_from_slice(b);
        }
    };
    let ctx = crate::goctx::Ctx::background();
    let end = run_group(&path, args, &env, None, Instant::now() + time, &ctx, GroupKill::Group, &mut keep).ok()?;
    Some((end.status.is_some_and(|s| s.success()), crate::gotext::lossy(&out)))
}

/// [`TERMINALS`], the one `$TERMINAL` names before the others.
pub fn terminals(getenv: Getenv) -> Vec<(&'static str, &'static [&'static str])> {
    let wanted = getenv("TERMINAL");
    let (mut first, others): (Vec<_>, Vec<_>) = TERMINALS.iter().partition(|(t, _)| *t == wanted);
    first.extend(others);
    first
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// Why no app may be opened now: Heimdall contains Sarina, or the screen is locked (or nothing says that it isn't).
pub fn refused(getenv: Getenv) -> Option<String> {
    if crate::trust::contained(getenv).0 {
        return Some("Heimdall has locked me down, so I can't open apps right now.".into());
    }
    let ask = strings(&[
        "--system",
        "get-property",
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session",
        "LockedHint",
    ]);
    match run("busctl", &ask, ASK_TIME, getenv) {
        Some((true, v)) if v.trim() == "b false" => None,
        Some((true, v)) if v.trim() == "b true" => Some("Your screen is locked. Unlock it, then ask me again.".into()),
        _ => Some("I can't tell if your screen is locked, so I didn't open anything.".into()),
    }
}

/// Opens `app`: its window when it has one, else the app. What to say; Err when it didn't start.
pub fn open(app: &App, getenv: Getenv) -> Result<String, String> {
    if forward(app, getenv).is_some() {
        return Ok(format!("Here's {}.", app.name));
    }
    if by_the_system(app, getenv) || by_itself(app, getenv).is_some() {
        return Ok(format!("Opening {}.", app.name));
    }
    Err(format!("{} didn't start.", app.name))
}

/// One command to Yggdrasil's compositor: its answer's lines. None on another desktop.
fn compositor(line: &str, getenv: Getenv) -> Option<Vec<String>> {
    let run = crate::testguard::checked_dir("XDG_RUNTIME_DIR", getenv("XDG_RUNTIME_DIR"));
    let display = getenv("WAYLAND_DISPLAY");
    if !run.starts_with('/') || display.is_empty() || display.contains('/') {
        return None;
    }
    let p = Path::new(&run).join(format!("yggdrasil-compositor-{display}.ctl"));
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    std::fs::symlink_metadata(&p).ok().filter(|m| m.file_type().is_socket() && m.uid() == uid)?;
    let mut s = UnixStream::connect(p).ok()?;
    s.set_read_timeout(Some(ASK_TIME)).ok()?;
    s.set_write_timeout(Some(ASK_TIME)).ok()?;
    s.write_all(format!("{line}\n").as_bytes()).ok()?;
    let mut b = Vec::new();
    s.take(MAX_WINDOWS).read_to_end(&mut b).ok()?;
    let mut lines: Vec<String> = crate::gotext::lossy(&b).lines().map(str::to_owned).collect();
    (lines.pop()? == "ok").then_some(lines)
}

/// Whether a window with this app id is `app`'s, as the dock decides it.
fn owns(app: &App, window: &str) -> bool {
    let is = |s: &str| !s.is_empty() && s.eq_ignore_ascii_case(window);
    let game = || {
        let n = window.strip_prefix("steam_app_")?;
        Some(app.icon == format!("steam_icon_{n}") || app.command.iter().any(|w| *w == format!("steam://rungameid/{n}")))
    };
    is(&app.id) || is(&app.wm_class) || game() == Some(true)
}

/// Brings the app's window forward: the one in use, else one that isn't minimized, else any. None when it has none.
fn forward(app: &App, getenv: Getenv) -> Option<()> {
    let windows = compositor("clients", getenv)?;
    // id, app id, title, place, size, workspace, states, output, process
    let mine = windows.iter().filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        let (id, states) = (f.first()?.parse::<u64>().ok()?, f.get(6)?);
        let has = |s: &str| states.split(',').any(|x| x == s);
        owns(app, f[1]).then(|| (if has("active") { 0 } else { 1 + u8::from(has("minimized")) }, id))
    });
    let (_, id) = mine.min()?;
    compositor(&format!("activate {id}"), getenv).map(drop)
}

/// A unit of the session's for a program, its arguments passed on as they are. One that isn't done in time goes on by itself
/// (the starter may wait for a password) and counts as started: a second start would be one too many.
fn unit(settings: &[&str], command: &[String], getenv: Getenv) -> bool {
    let mut args = strings(&["--user", "--quiet", "--collect", "--expand-environment=no", "--service-type=exec"]);
    args.extend(strings(settings));
    args.push("--".into());
    args.extend_from_slice(command);
    let end = Instant::now() + START_TIME;
    run("systemd-run", &args, START_TIME, getenv).is_some_and(|(ok, _)| ok || Instant::now() >= end)
}

/// Through Labyrinth's starter, which ends at once and says whether it did it: what it started must outlive its unit.
fn by_the_system(app: &App, getenv: Getenv) -> bool {
    program("labyrinth-launch", &getenv("PATH"))
        .is_some_and(|starter| unit(&["--wait", "-pKillMode=process"], &[starter, app.id.clone()], getenv))
}

/// The entry's own command; the unit lasts as long as anything of the app's does.
fn by_itself(app: &App, getenv: Getenv) -> Option<()> {
    let path = getenv("PATH");
    let mut command = app.command.clone();
    command[0] = program(&command[0], &path)?;
    if app.terminal {
        let (terminal, before) = terminals(getenv).into_iter().find_map(|(t, before)| Some((program(t, &path)?, before)))?;
        command = [terminal].into_iter().chain(strings(before)).chain(command).collect();
    }
    let folder = format!("--working-directory={}", app.path);
    let mut settings = vec!["-pExitType=cgroup"];
    if app.path.starts_with('/') && Path::new(&app.path).is_dir() {
        settings.push(&folder);
    }
    unit(&settings, &command, getenv).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_known_by_id_class_or_steams_number() {
        let app = App {
            id: "org.example.Notes".into(),
            wm_class: "Notes".into(),
            command: strings(&["steam", "steam://rungameid/42"]),
            ..App::default()
        };
        for w in ["org.example.Notes", "org.example.notes", "notes", "steam_app_42"] {
            assert!(owns(&app, w), "{w}");
        }
        for w in ["", "steam", "steam_app_4", "org.example"] {
            assert!(!owns(&app, w), "{w}");
        }
        assert!(!owns(&App::default(), ""));
    }

    #[test]
    fn a_test_runs_no_program_of_the_computer() {
        let real = |k: &str| if k == "PATH" { "/usr/bin:/bin".to_owned() } else { String::new() };
        assert!(program("sh", "/usr/bin:/bin").is_some());
        assert_eq!(run("sh", &strings(&["-c", "true"]), ASK_TIME, &real), None);
    }
}
