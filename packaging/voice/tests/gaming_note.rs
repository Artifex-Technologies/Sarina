//! The check-up's weekly line about the gaming setup, with a stand-in for `labyrinth-gaming`. The whole check-up runs in a
//! network and mount namespace of its own with a made-up /sys, so neither the real Heimdall nor the real graphics card is asked.

use sarina_voice::gaming::setup_line;
use sarina_voice::py::LocalTime;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};

const PASS: &str = "  [PASS] steam installed";
const LIMIT: &str = "  [WARN] vm.max_map_count=65530 (some games crash below 1048576)";
const STEAM: &str = "  [WARN] Steam has not been run yet (no steamapps folder). Start Steam once, sign in, then re-run.";
const TOOLS: &str = "  [WARN] no extra tools (Proton-CachyOS/GE); optional";
const MESA: &str = "  [WARN] the 32-bit graphics driver is a development version (the stable one: run0 pacman -Syu --asdeps lib32-mesa \
                    lib32-vulkan-radeon)";
const FILES: &str = "  [WARN] open-file hard limit 4096 (esync wants 524288)";
const PLAY: &str = "  [WARN] Steam Play for all titles not enabled yet (run: labyrinth-gaming setup)";
const DRIVER: &str = "  [FAIL] nvidia-smi cannot talk to the driver";

/// A test's folder. One test at a time: a stand-in that is being written while another test starts a program cannot be started.
struct Top(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

static ONE: Mutex<()> = Mutex::new(());

impl Top {
    fn new(name: &str) -> Top {
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("sarina-voice-gaming-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["bin", "home", "state/sarina", "vault"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        Top(root, one)
    }

    fn at(&self, rel: &str) -> String {
        self.0.join(rel).to_str().unwrap().to_string()
    }

    fn program(&self, name: &str, body: &str) -> String {
        let p = self.0.join("bin").join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        self.at(&format!("bin/{name}"))
    }

    /// labyrinth-gaming with these lines; each start is counted in `asked`.
    fn gaming(&self, lines: &[&str], rc: i32) -> String {
        let asked = self.at("asked");
        self.program(
            "labyrinth-gaming",
            &format!("echo \"$@\" >> {asked}\ncat <<'END'\nPackages\n{}\n\nResult: done\nEND\nexit {rc}", lines.join("\n"))
                .replace("cat", "/bin/cat"),
        )
    }

    fn times_asked(&self) -> usize {
        std::fs::read_to_string(self.0.join("asked")).unwrap_or_default().lines().filter(|l| *l == "check").count()
    }

    /// The day's note without its times of day.
    fn lines(&self) -> Vec<String> {
        let day = format!("vault/Daily/{}.md", LocalTime::now().date_iso());
        let text = std::fs::read_to_string(self.0.join(day)).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once(" check-up: ")).map(|(_, l)| l.to_string()).collect()
    }

    fn state(&self) -> String {
        std::fs::read_to_string(self.0.join("state/sarina/checkup.json")).unwrap_or_default()
    }

    /// The whole check-up with a graphics card in this state ("active", "suspended"). False: it cannot run here.
    fn check_up(&self, card: &str) -> bool {
        let sh = "mount -t tmpfs none /sys && d=/sys/bus/pci/devices/0000:01:00.0 && mkdir -p $d/power && echo 0x030000 > $d/class \
                  && echo \"$CARD\" > $d/power/runtime_status && PATH=$BIN exec \"$0\" checkup";
        let inside = ["-rnm", "/bin/sh", "-c"];
        if !Command::new("unshare").args(inside).arg("mount -t tmpfs none /sys").status().is_ok_and(|s| s.success()) {
            assert!(std::env::var_os("SARINA_VOICE_NO_SKIPS").is_none_or(|v| v != "1"), "needs unshare -rnm");
            eprintln!("skipped: needs unshare -rnm: the whole check-up did not run");
            return false;
        }
        let out = Command::new("unshare")
            .args(inside)
            .args([sh, env!("CARGO_BIN_EXE_sarina-voice")])
            .env_clear()
            .envs([("PATH", "/usr/bin:/bin".to_string()), ("BIN", self.at("bin")), ("CARD", card.to_string())])
            .envs([("HOME", self.at("home")), ("XDG_STATE_HOME", self.at("state")), ("SARINA_VAULT", self.at("vault"))])
            .envs(std::env::var_os("TZ").map(|tz| ("TZ".to_string(), tz.to_string_lossy().into_owned())))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!((out.status.code(), said.as_str()), (Some(0), "all fine\n"));
        true
    }
}

impl Drop for Top {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn what_needs_a_look_is_one_short_line() {
    let top = Top::new("line");
    let line = |lines: &[&str], rc| setup_line(&top.gaming(lines, rc), 30.0).expect("an answer");
    assert_eq!(line(&[PASS, LIMIT], 0), "The gaming setup needs a look: vm.max_map_count=65530 (some games crash below 1048576).");
    assert_eq!(line(&[PASS, DRIVER], 1), "The gaming setup needs a look: nvidia-smi cannot talk to the driver.");
    // a failure first
    assert_eq!(
        line(&[FILES, DRIVER], 1),
        "2 things in the gaming setup need a look: nvidia-smi cannot talk to the driver; open-file hard limit 4096 (esync wants 524288)."
    );
    assert_eq!(
        line(&[LIMIT, PASS, FILES, STEAM, MESA, TOOLS], 0),
        "3 things in the gaming setup need a look: vm.max_map_count=65530 (some games crash below 1048576); open-file hard limit 4096 \
         (esync wants 524288); and 1 more. To see them all, run labyrinth-gaming check."
    );
    // nothing is wrong where something is only not set up
    assert_eq!(line(&[PASS, STEAM, TOOLS, PLAY], 0), "");
    // no half of a command
    assert_eq!(line(&[PASS, MESA], 0), "The gaming setup needs a look: the 32-bit graphics driver is a development version.");
    assert!(line(&[&format!("  [WARN] {}", "x".repeat(300))], 0).len() < 150);
    assert_eq!(line(&[PASS, PASS], 0), "");
    // a computer without Steam: the program is there all the same, with everything games need missing
    assert_eq!(line(&["  [FAIL] steam missing", "  [FAIL] gamemode missing", TOOLS, LIMIT], 1), "");
}

#[test]
fn no_answer_is_no_line() {
    let top = Top::new("none");
    assert_eq!(setup_line(&top.at("bin/labyrinth-gaming"), 30.0), None, "not installed");
    let started = std::time::Instant::now();
    let hangs = top.program("hangs", &format!("echo '{DRIVER}'\nexec /bin/sleep 60"));
    assert_eq!(setup_line(&hangs, 0.5), None, "hanging");
    assert!(started.elapsed().as_secs() < 20);
    let ends_early = top.program("ends-early", &format!("echo '{DRIVER}'\nexit 101"));
    assert_eq!(setup_line(&ends_early, 30.0), None, "ended before its result");
}

#[test]
fn the_check_up_says_it_once_a_week() {
    let top = Top::new("week");
    top.gaming(&[PASS, LIMIT], 0);
    if !top.check_up("active") {
        return;
    }
    let found = "The gaming setup needs a look: vm.max_map_count=65530 (some games crash below 1048576).";
    assert_eq!(top.lines(), ["all fine", found]);
    // not again within the week
    assert!(top.check_up("active"));
    assert_eq!((top.lines().len(), top.times_asked()), (3, 1));
    // a week later it is asked again; all passes, so nothing is said
    let (now, today) = (LocalTime::now(), LocalTime::now().date_iso());
    let old =
        top.state().replace(&format!("\"gaming\": \"{today}\""), &format!("\"gaming\": \"{}\"", now.minus_seconds(7 * 86400).date_iso()));
    assert_ne!(old, top.state(), "{old}");
    std::fs::write(top.0.join("state/sarina/checkup.json"), old).unwrap();
    top.gaming(&[PASS], 0);
    assert!(top.check_up("active"));
    assert_eq!((top.lines().len(), top.times_asked()), (4, 2));
    assert!(top.state().contains(&format!("\"gaming\": \"{today}\"")), "{}", top.state());
}

#[test]
fn a_sleeping_card_or_a_game_is_left_alone() {
    let top = Top::new("wait");
    top.gaming(&[DRIVER], 1);
    if !top.check_up("suspended") {
        return;
    }
    // nvidia-smi, which the check-up asks first, wakes the card
    top.program("nvidia-smi", "echo active > /sys/bus/pci/devices/0000:01:00.0/power/runtime_status\necho 0");
    assert!(top.check_up("suspended"));
    for (program, body) in [
        ("gamemoded", "echo 'gamemode is active'"),
        ("pgrep", "[ \"$2\" = 'SteamLaunch AppId=' ] && echo 4242"),
        ("pgrep", "[ \"$2\" = gamescope ] && echo 4242"),
    ] {
        top.program(program, body);
        assert!(top.check_up("active"));
        std::fs::remove_file(Path::new(&top.at("bin")).join(program)).unwrap();
    }
    assert_eq!((top.lines(), top.times_asked()), (vec!["all fine".to_string(); 5], 0));
    // the next day it is asked after all
    assert!(!top.state().contains("gaming"), "{}", top.state());
    assert!(top.check_up("active"));
    assert_eq!(top.times_asked(), 1);
}
