//! A made-up computer for the tests that run the programs whole: a folder under the temporary folder with a home, a run
//! folder, a sessions folder and a `bin` that is the whole PATH, holding stand-ins written by the test. Nothing of the real
//! computer is on that PATH, so the real sarina, sarina-tone, player or model can never be started; the embedding address
//! points at a port nothing listens on unless a test gives its own stand-in.
#![allow(dead_code)] // each test file uses its own part of this

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const VOICE: &str = env!("CARGO_BIN_EXE_sarina-voice");

pub struct World {
    pub root: PathBuf,
}

/// `text` as one single-quoted word of a shell script.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The `sleep` program by its full name (the stand-ins' PATH holds nothing of the system).
pub fn sleep_program() -> &'static str {
    ["/usr/bin/sleep", "/bin/sleep"].into_iter().find(|p| Path::new(p).exists()).expect("a sleep program")
}

impl World {
    pub fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("sarina-voice-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["bin", "home/.config/labyrinth", "run/labyrinth-sarina", "sessions", "work"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        World { root }
    }

    pub fn path(&self, rel: &str) -> String {
        self.root.join(rel).to_str().unwrap().to_string()
    }

    pub fn write(&self, rel: &str, text: &str) {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn read(&self, rel: &str) -> Option<String> {
        std::fs::read(self.root.join(rel)).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// A stand-in program `bin/NAME`: a shell script that first writes down how it was called (calls.log) and then runs
    /// `body`. Only what the shell has built in may be used in it, or a program by its full name.
    pub fn stand_in(&self, name: &str, body: &str) {
        let log = quoted(&self.path("calls.log"));
        let script = format!(
            "#!/bin/sh\n{{ printf '%s' {name}; for a in \"$@\"; do printf '\\037%s' \"$a\"; done; printf '\\036'; }} >> {log}\n{body}\n",
            name = quoted(name)
        );
        let p = self.root.join("bin").join(name);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A stand-in `sarina`: `cases` is the body of a `case "$1" in`, one arm per subcommand it answers.
    pub fn sarina(&self, cases: &str) {
        self.stand_in("sarina", &format!("case \"$1\" in\n{cases}\nesac"));
    }

    /// Every call of a stand-in so far: the program's name, then its arguments.
    pub fn calls(&self) -> Vec<Vec<String>> {
        let text = self.read("calls.log").unwrap_or_default();
        text.split('\u{1e}').filter(|c| !c.is_empty()).map(|c| c.split('\u{1f}').map(str::to_string).collect()).collect()
    }

    /// The calls of `sarina SUB`: their arguments after the subcommand.
    pub fn sarina_calls(&self, sub: &str) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|c| c[0] == "sarina" && c.get(1).map(String::as_str) == Some(sub))
            .map(|c| c[2..].to_vec())
            .collect()
    }

    /// The environment of a run: nothing of the test's own, every folder inside the made-up computer.
    pub fn env(&self, more: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = [
            ("PATH", self.path("bin")),
            ("HOME", self.path("home")),
            ("XDG_CONFIG_HOME", self.path("home/.config")),
            ("XDG_RUNTIME_DIR", self.path("run")),
            ("XDG_STATE_HOME", self.path("home/.local/state")),
            ("SARINA_SESSION_DIR", self.path("sessions")),
            ("SARINA_EMBED_URL", "http://127.0.0.1:1/api/embed".to_string()),
            ("LABYRINTH_VOICE_RULES", String::new()),
            ("TZ", "UTC".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (k, v) in more {
            env.retain(|(name, _)| name != k);
            env.push((k.to_string(), v.replace("<D>", self.root.to_str().unwrap())));
        }
        env
    }

    pub fn command(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut c = Command::new(VOICE);
        c.arg(program).args(args).env_clear().envs(self.env(env)).current_dir(self.root.join("work")).stdin(Stdio::null());
        c
    }

    /// labyrinth-ask-sarina, run to its end: (exit status, what it printed).
    pub fn ask(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        let out: Output = self.command("ask-sarina", args, env).output().expect("sarina-voice starts");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
