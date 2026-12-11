//! Not in Go (SAR-138): `sarina app-host`, the interface behind Sarina's local app (docs/CONTRACTS.md "The app host").
//! The socket handed over by the systemd user socket unit (`packaging/arch/sarina-app-host.socket`), or bound here at
//! `$XDG_RUNTIME_DIR/labyrinth-sarina/app.sock`; the model from the environment (`OPENAI_*`, as the unit reads it from
//! sarina.env); what a run may do from the access tier alone; ends after a few idle minutes, on SIGTERM or SIGINT.

use std::sync::Arc;
use std::time::Duration;

use super::servicecmd::signals;
use super::{Env, Getenv, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};
use crate::app::host::{Config, Host, Limits};
use crate::app::socket;
use crate::app::state::{abs_dir, default_state};
use crate::goflag::{FlagSet, HELP};
use crate::gotext;

/// The voice path's session folder (packaging/voice: `SARINA_SESSION_DIR`, else this).
pub const VOICE_SESSIONS: &str = "/var/lib/sarina/sessions";

/// `sarina app-host [flags]`.
pub fn app_host(env: &mut Env, args: &[String]) -> i32 {
    let getenv: Getenv = match &env.getenv {
        Some(g) => g.clone(),
        None => Arc::new(|k: &str| Env::default().getenv(k)),
    };
    let mut fs = FlagSet::new("app-host");
    fs.string("cwd", "", "workspace folder Sarina works in (default: the home folder)");
    fs.string(
        "session-dir",
        "",
        "where conversations are kept (default: SARINA_SESSION_DIR, else /var/lib/sarina/sessions, as the voice path)",
    );
    fs.int("idle-exit", 300, "seconds with no client, no run and no background process before the host ends (0: never)");
    fs.int("approval-timeout", 300, "seconds an approval card waits before it is a deny");
    let mut err = Vec::new();
    let parsed = fs.parse(args, &mut err);
    env.stderr.extend_from_slice(&err);
    env.flush();
    let rest = match parsed {
        Ok(r) => r,
        Err(e) => return if e == HELP { EXIT_OK } else { EXIT_USAGE },
    };
    if !rest.is_empty() {
        env.eprintln("sarina app-host: takes no arguments");
        return EXIT_USAGE;
    }
    let (idle, timeout) = (fs.num("idle-exit"), fs.num("approval-timeout"));
    if idle < 0 || timeout < 1 {
        env.eprintln("sarina app-host: --idle-exit must be 0 or more and --approval-timeout 1 or more");
        return EXIT_USAGE;
    }
    // a subreaper before anything is started: whatever a run starts stays this process's descendant, and is refused
    // at the socket (socket::started_by)
    if let Err(e) = socket::become_subreaper() {
        env.eprintln(&format!("sarina app-host: {e}"));
        return EXIT_FAILURE;
    }
    // the handed-over socket first: its variables leave the environment before anything is started
    let handed = match socket::activated() {
        Ok(l) => l,
        Err(e) => {
            env.eprintln(&format!("sarina app-host: {e}"));
            return EXIT_FAILURE;
        }
    };
    let mut cwd = fs.str("cwd");
    if cwd.is_empty() {
        cwd = env.home_dir();
    }
    let cwd = match abs_dir(&cwd) {
        Ok(a) => a,
        Err(e) => {
            env.eprintln(&format!("sarina app-host: --cwd: {}", e.msg));
            return EXIT_USAGE;
        }
    };
    let mut st = default_state(&*getenv, &cwd);
    st.cwd = cwd;
    let mut sessions = fs.str("session-dir");
    if sessions.is_empty() {
        sessions = getenv("SARINA_SESSION_DIR");
    }
    if sessions.is_empty() {
        sessions = VOICE_SESSIONS.into();
    }
    st.session_dir = crate::gopath::abs(sessions.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or(sessions);
    st.session_dir_explicit = true;
    let (listener, bound) = match handed {
        Some(l) => (l, None),
        None => {
            let path = match socket::socket_path(&*getenv) {
                Ok(p) => p,
                Err(e) => {
                    env.eprintln(&format!("sarina app-host: {e}"));
                    return EXIT_FAILURE;
                }
            };
            match socket::bind(&path) {
                Ok((l, lock)) => (l, Some((path, lock))),
                Err(e) => {
                    env.eprintln(&format!("sarina app-host: {e}"));
                    return EXIT_FAILURE;
                }
            }
        }
    };
    let session_dir = st.session_dir.clone();
    let host = Arc::new(Host::new(Config {
        initial: st,
        home: env.home.clone(),
        getenv,
        discover: true,
        approval_timeout: Duration::from_secs(timeout as u64),
        tier: None,
        limits: Limits { idle_exit: (idle > 0).then(|| Duration::from_secs(idle as u64)), ..Limits::default() },
    }));
    if let Some(w) = crate::app::watch::Watch::start(host.clone(), &session_dir) {
        let _ = host.watch.set(w);
    }
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    signals(stop_tx);
    let ended = socket::serve(host, listener, stop_rx);
    // the socket goes first, then the folder's lock (dropped with `bound`)
    if let Some((p, _lock)) = bound {
        let _ = std::fs::remove_file(p);
    }
    if ended == socket::Ended::Idle {
        env.eprintln("sarina app-host: idle, ending");
    }
    EXIT_OK
}
