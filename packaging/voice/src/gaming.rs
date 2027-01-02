//! Once a week, the check-up's look at the gaming setup: what `labyrinth-gaming check` (Labyrinth's; its docs/PROTON_GAMES.md)
//! warns about or finds broken, as one line for the day's note. That check asks nvidia-smi and vulkaninfo, which can wake a
//! graphics card that sleeps, so it waits for another day while one does, and while a game runs.

use crate::checkup::{argv, run};
use crate::py::{self, LocalTime};

/// Whether the last answer (a date, "" for none) is a week old. One from the future (the clock was wrong) does not count.
pub fn due(last: &str) -> bool {
    let now = LocalTime::now();
    last <= now.minus_seconds(7 * 86400).date_iso().as_str() || last > now.date_iso().as_str()
}

/// Whether a graphics card under `sys` (/sys) is switched off to save power. Reading this does not wake it.
pub fn card_asleep(sys: &str) -> bool {
    let Ok(devices) = std::fs::read_dir(py::join(sys, "bus/pci/devices")) else { return false };
    let reads = |p: std::path::PathBuf, start: &str| std::fs::read_to_string(p).is_ok_and(|t| t.starts_with(start));
    devices.flatten().map(|d| d.path()).any(|d| reads(d.join("class"), "0x03") && reads(d.join("power/runtime_status"), "suspend"))
}

/// Whether a game runs, as the core decides it (`game_running` in rust/sarina/src/sysinfo/gaming.rs).
pub fn game_runs() -> bool {
    run(&argv(&["gamemoded", "-s"]), 10.0).contains("is active")
        || !run(&argv(&["pgrep", "-f", "SteamLaunch AppId="]), 10.0).is_empty()
        || !run(&argv(&["pgrep", "-x", "gamescope"]), 10.0).is_empty()
}

/// What `program check` says needs a look: "" when nothing is wrong or Steam is not installed (the program is on every Labyrinth
/// computer, games or not), None when it is not there or gave no whole answer in time.
pub fn setup_line(program: &str, timeout: f64) -> Option<String> {
    let out = run(&argv(&[program, "check"]), timeout);
    let lines: Vec<&str> = py::splitlines(&out).into_iter().map(py::strip).collect();
    lines.iter().find(|l| l.starts_with("Result:"))?;
    if lines.contains(&"[FAIL] steam missing") {
        return Some(String::new());
    }
    let of = |mark: &'static str| lines.iter().filter_map(move |l| l.strip_prefix(mark));
    let all: Vec<String> = of("[FAIL] ").chain(of("[WARN] ").filter(|l| !not_set_up(l))).map(short).collect();
    Some(match all.as_slice() {
        [] => String::new(),
        [one] => format!("The gaming setup needs a look: {one}."),
        [one, two] => format!("2 things in the gaming setup need a look: {one}; {two}."),
        [one, two, more @ ..] => format!(
            "{} things in the gaming setup need a look: {one}; {two}; and {} more. To see them all, run labyrinth-gaming check.",
            all.len(),
            more.len()
        ),
    })
}

/// Whether a warning is only about something that nobody has set up, and nothing is wrong: it says so with "optional" or "yet".
fn not_set_up(warning: &str) -> bool {
    warning.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w == "optional" || w == "yet")
}

/// A finding in few words: its first sentence, and when that is long, without what it has in parentheses (a command, a list).
fn short(finding: &str) -> String {
    let first = finding.split(". ").next().unwrap_or(finding).trim_end_matches('.');
    let first = if first.chars().count() > 100 { first.split(" (").next().unwrap_or(first) } else { first };
    match py::take(first, 100) {
        cut if cut.len() < first.len() => format!("{}...", cut.trim_end()),
        whole => whole.to_string(),
    }
}
