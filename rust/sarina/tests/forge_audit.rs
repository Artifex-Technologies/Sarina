//! No agent runs unrecorded: a run's "started" line is written before the guest is asked for, a log that cannot be
//! added to refuses the run before the runner is called, a line that cannot be written after a run stops further
//! runs, and a run counts once towards the hourly limit, whichever build wrote its lines. The runner is a stand-in:
//! nothing here reaches Limbo, and the store's folders are made up.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use common::Top;
use sarina::forge::{Files, Manifest, Runner, Store, MAX_PER_HOUR};
use sarina::goctx::Ctx;

/// A stand-in for Limbo: counts its runs, remembers whether the context it got was live, and may do something to the
/// made-up state folder while "the guest runs".
#[derive(Default)]
struct StandIn {
    runs: AtomicUsize,
    cancelled: Mutex<Vec<bool>>,
    during: Option<Box<dyn Fn() + Sync>>,
    answer: Option<Result<(String, bool), String>>,
}

impl Runner for StandIn {
    fn run_bundle(&self, ctx: &Ctx, _: &str, _: &str, _: &[u8], _: i64) -> Result<(String, bool), String> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.cancelled.lock().unwrap().push(ctx.err().is_some());
        if let Some(f) = &self.during {
            f();
        }
        self.answer.clone().unwrap_or(Ok(("the agent's output".into(), false)))
    }
}

fn store(top: &Top) -> Store {
    let s = Store::new(&top.s("agents"), &top.s("state"));
    let m = Manifest {
        name: "probe".into(),
        purpose: "A test agent.".into(),
        language: "sh".into(),
        command: "sh main.sh".into(),
        timeout_seconds: 0,
    };
    let files: Files = [("main.sh".to_string(), b"echo hello\n".to_vec())].into();
    s.create(&m, &files).unwrap();
    s
}

fn log(top: &Top) -> std::path::PathBuf {
    top.0.join("state/forge-audit.jsonl")
}

fn chmod(p: &Path, mode: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The log's "run" lines, as (outcome, detail).
fn run_lines(top: &Top) -> Vec<(String, String)> {
    std::fs::read_to_string(log(top))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["action"] == "run")
        .map(|v| (v["outcome"].as_str().unwrap().to_owned(), v["detail"].as_str().unwrap().to_owned()))
        .collect()
}

fn now_line(outcome: &str) -> String {
    let (y, mo, d, h, mi, s, _) = sarina::gotime::Time::now().civil();
    format!(
        "{{\"action\":\"run\",\"agent\":\"other\",\"detail\":\"\",\"hash\":\"abc\",\"outcome\":\"{outcome}\",\"time\":\"{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z\"}}\n"
    )
}

const CANNOT: &str = "the forge's audit log cannot be written (";
const UNTIL: &str = "): no agent runs until the owner looks at it";

#[test]
fn a_run_is_recorded_before_it_starts() {
    let top = Top::new("forge-audit-order");
    let s = store(&top);
    let seen_during = std::sync::Arc::new(Mutex::new(Vec::new()));
    let (seen, path) = (seen_during.clone(), log(&top));
    let r = StandIn {
        during: Some(Box::new(move || {
            *seen.lock().unwrap() = std::fs::read_to_string(&path).unwrap().lines().map(str::to_owned).collect()
        })),
        ..StandIn::default()
    };
    let out = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap();
    assert!(out.starts_with("the agent's output\n\n[Evidence from a disposable guest"), "{out}");
    // while the guest ran, its line was already there
    let during = seen_during.lock().unwrap().clone();
    assert!(during.last().unwrap().contains(r#""outcome":"started""#), "{during:?}");
    assert_eq!(run_lines(&top), [("started".into(), "profile agent-run".into()), ("ok".into(), "profile agent-run".into())]);
    // a runner's error and Limbo's own failure are lines too
    let fails = StandIn { answer: Some(Err("could not reach Limbo".into())), ..StandIn::default() };
    assert_eq!(s.run_with_input(&Ctx::background(), &fails, "probe", "agent-run", "a").unwrap_err(), "could not reach Limbo");
    let infra = StandIn { answer: Some(Ok(("LIMBO COULD NOT RUN THIS COMMAND".into(), true))), ..StandIn::default() };
    assert_eq!(s.run_with_input(&Ctx::background(), &infra, "probe", "agent-run", "b").unwrap_err(), "LIMBO COULD NOT RUN THIS COMMAND");
    let outcomes: Vec<String> = run_lines(&top).into_iter().map(|(o, _)| o).collect();
    assert_eq!(outcomes, ["started", "ok", "started", "error", "started", "infrastructure"]);
}

#[test]
fn an_unwritable_log_refuses_the_run() {
    // (a process that may write anything, as root may, cannot be refused by a mode: nothing to test then)
    // SAFETY: geteuid has no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    // the log readable but not writable: one chmod from a shell
    let top = Top::new("forge-audit-mode");
    let s = store(&top);
    chmod(&log(&top), 0o400);
    let before = std::fs::read(log(&top)).unwrap();
    let r = StandIn::default();
    let e = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap_err();
    assert!(e.starts_with(CANNOT) && e.ends_with(UNTIL) && e.contains("permission denied"), "{e}");
    assert_eq!(r.runs.load(Ordering::SeqCst), 0, "the agent ran with no line in the log");
    assert_eq!(std::fs::read(log(&top)).unwrap(), before);
    // writable again: it runs
    chmod(&log(&top), 0o600);
    s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap();
    assert_eq!(r.runs.load(Ordering::SeqCst), 1);

    // no log, and a state folder nothing can be made in
    let top = Top::new("forge-audit-folder");
    let s = store(&top);
    std::fs::remove_file(log(&top)).unwrap();
    chmod(&top.0.join("state"), 0o500);
    let r = StandIn::default();
    let e = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap_err();
    chmod(&top.0.join("state"), 0o700);
    assert!(e.starts_with(CANNOT) && e.ends_with(UNTIL), "{e}");
    assert_eq!(r.runs.load(Ordering::SeqCst), 0);

    // a link or a folder in the log's place: as before, none runs
    for plant in ["link", "folder"] {
        let top = Top::new(&format!("forge-audit-{plant}"));
        let s = store(&top);
        std::fs::remove_file(log(&top)).unwrap();
        if plant == "link" {
            top.write("elsewhere.jsonl", "");
            std::os::unix::fs::symlink(top.0.join("elsewhere.jsonl"), log(&top)).unwrap();
        } else {
            std::fs::create_dir(log(&top)).unwrap();
        }
        let r = StandIn::default();
        let e = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap_err();
        assert!(e.starts_with("the forge's audit log cannot be read (") && e.ends_with(UNTIL), "{plant}: {e}");
        assert_eq!(r.runs.load(Ordering::SeqCst), 0, "{plant}");
        if plant == "link" {
            assert_eq!(std::fs::read(top.0.join("elsewhere.jsonl")).unwrap(), b"", "a line was written through the link");
        }
    }
}

#[test]
fn a_failed_write_after_a_run_stops_further_runs() {
    // SAFETY: as above.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let top = Top::new("forge-audit-midrun");
    let s = store(&top);
    let path = log(&top);
    let r = StandIn { during: Some(Box::new(move || chmod(&path, 0o400))), ..StandIn::default() };
    // the run that was under way is told as it was, with what happened to the log
    let out = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "one").unwrap();
    assert!(out.starts_with("the agent's output") && out.contains("[The forge's audit log could not be written after this run ("), "{out}");
    assert_eq!(run_lines(&top).len(), 1);
    // and no other starts, also once the log can be written again: the owner looks first
    chmod(&log(&top), 0o600);
    let next = StandIn::default();
    let e = s.run_with_input(&Ctx::background(), &next, "probe", "agent-run", "two").unwrap_err();
    // said as it is: what lifts this is a new start, not the mended log
    assert!(
        e.starts_with("the forge's audit log could not be written after an earlier run (")
            && e.ends_with("): no agent runs until the owner has looked at it and Sarina is started again"),
        "{e}"
    );
    assert_eq!(next.runs.load(Ordering::SeqCst), 0);
    assert_eq!(run_lines(&top).len(), 1);
    // a new start of Sarina (a new store) reads the log afresh
    let again = Store::new(&top.s("agents"), &top.s("state"));
    again.run_with_input(&Ctx::background(), &next, "probe", "agent-run", "two").unwrap();
    assert_eq!(next.runs.load(Ordering::SeqCst), 1);
}

#[test]
fn a_run_counts_once_towards_the_hourly_limit() {
    // twenty runs, each with its two lines: the twenty-first is refused, not the eleventh
    let top = Top::new("forge-audit-limit");
    let s = store(&top);
    let r = StandIn::default();
    for i in 0..MAX_PER_HOUR {
        s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", &format!("input {i}")).unwrap_or_else(|e| panic!("run {i}: {e}"));
    }
    assert_eq!(run_lines(&top).len(), 2 * MAX_PER_HOUR);
    let e = s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "one more").unwrap_err();
    assert_eq!(e, format!("that is {MAX_PER_HOUR} runs in the last hour: wait a while"));
    assert_eq!(r.runs.load(Ordering::SeqCst), MAX_PER_HOUR);
    assert_eq!(run_lines(&top).last().unwrap().0, "refused");

    // runs that started and never got their second line (Sarina was stopped) count
    let top = Top::new("forge-audit-started");
    let s = store(&top);
    std::fs::write(log(&top), now_line("started").repeat(MAX_PER_HOUR - 1)).unwrap();
    let r = StandIn::default();
    s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap();
    assert!(s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "x").unwrap_err().contains("runs in the last hour"));
    assert_eq!(r.runs.load(Ordering::SeqCst), 1);

    // a log an older build wrote (one line a run, after it) counts as it did
    let top = Top::new("forge-audit-old");
    let s = store(&top);
    std::fs::write(
        log(&top),
        (now_line("ok") + &now_line("error") + &now_line("refused")).repeat(MAX_PER_HOUR / 2 - 1) + &now_line("infrastructure"),
    )
    .unwrap();
    let r = StandIn::default();
    s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap();
    assert!(s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "x").unwrap_err().contains("runs in the last hour"));
    assert_eq!(r.runs.load(Ordering::SeqCst), 1);
}

#[test]
fn a_line_cut_short_does_not_swallow_the_next_run() {
    // a line that was cut short (a crash, a full disk) is the log's end: the next run's "started" line must not be
    // glued to it, or it does not read and the run is not counted
    let top = Top::new("forge-audit-cut");
    let s = store(&top);
    std::fs::write(log(&top), now_line("started").repeat(MAX_PER_HOUR - 1) + "{\"action\":\"run\",\"agent\":\"oth").unwrap();
    let r = StandIn::default();
    s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "").unwrap();
    let text = std::fs::read_to_string(log(&top)).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[MAX_PER_HOUR - 1], "{\"action\":\"run\",\"agent\":\"oth", "the cut line was not left as it was");
    for l in &lines[MAX_PER_HOUR..] {
        assert!(serde_json::from_str::<serde_json::Value>(l).is_ok(), "not a line of its own: {l}");
    }
    assert_eq!(lines.len(), MAX_PER_HOUR + 2);
    // that run was the twentieth of the hour
    assert!(s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "x").unwrap_err().contains("runs in the last hour"));
    assert_eq!(r.runs.load(Ordering::SeqCst), 1);
}

#[test]
fn the_context_reaches_the_runner() {
    let top = Top::new("forge-audit-ctx");
    let s = store(&top);
    let r = StandIn::default();
    s.run_with_input(&Ctx::background(), &r, "probe", "agent-run", "live").unwrap();
    let ctx = Ctx::background();
    ctx.cancel();
    s.run_with_input(&ctx, &r, "probe", "agent-run", "cancelled").unwrap();
    assert_eq!(*r.cancelled.lock().unwrap(), [false, true]);
}
