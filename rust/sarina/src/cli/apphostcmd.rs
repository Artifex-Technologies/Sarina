//! Not in Go (SAR-138): `sarina app-host`, the interface behind Sarina's local app (docs/CONTRACTS.md "The app host").
//! The socket handed over by the systemd user socket unit (`packaging/arch/sarina-app-host.socket`), or bound here at
//! `$XDG_RUNTIME_DIR/labyrinth-sarina/app.sock`; the model from the environment (`OPENAI_*`, as the unit reads it from
//! sarina.env); the workspace `Sarina` in the documents folder, made when missing (`app::workspace`); what a run may do from the
//! access tier alone; keeps the conversation marker Heimdall waits on while a run is in progress or a window has a
//! conversation open (`convmark`); ends after a few idle minutes, or on SIGTERM, SIGINT or SIGHUP, the same way.

use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use super::{Env, Getenv, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};
use crate::app::host::{Config, Host, Limits};
use crate::app::socket;
use crate::app::state::default_state;
use crate::app::workspace::{self, Chosen};
use crate::goflag::{FlagSet, HELP};
use crate::gotext;

/// The voice path's session folder (packaging/voice: `SARINA_SESSION_DIR`, else this).
pub const VOICE_SESSIONS: &str = "/var/lib/sarina/sessions";

/// The signals that end the host as its idle end does.
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

fn stop_set() -> libc::sigset_t {
    // SAFETY: a signal set built locally.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in STOP_SIGNALS {
            libc::sigaddset(&mut set, sig);
        }
        set
    }
}

/// SIGINT, SIGTERM and SIGHUP blocked in this thread while it is still the process's only one, so every thread the
/// host starts after it inherits the block, and taken by one thread of their own, which tells the serve loop to stop.
/// A process-directed signal goes to any thread that does not block it, and its default action ends the whole
/// process: a thread started before the block (the session folder's watch was) let SIGTERM kill the host, its socket
/// left behind and nothing it started stopped. std's spawn keeps the block in a child, so every program a run starts
/// clears it before it runs (`tools::exec::command`), as under `sarina service` and `sarina gui`, which block
/// SIGINT and SIGTERM the same way.
fn take_stop_signals() -> Result<Receiver<()>, String> {
    let set = stop_set();
    // SAFETY: pthread_sigmask on the calling thread with a set built above.
    let r = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) };
    if r != 0 {
        return Err(format!("couldn't block the stop signals: {}", std::io::Error::from_raw_os_error(r)));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || loop {
            let mut sig: libc::c_int = 0;
            // SAFETY: sigwait on a set built above; it fills `sig`.
            if unsafe { libc::sigwait(&set, &mut sig) } == 0 {
                let _ = tx.send(());
            }
        })
        .map_err(|e| format!("couldn't start the signal thread: {e}"))?;
    Ok(rx)
}

/// Where the host listens: the socket a unit handed over, or one bound here at the path.
enum Listen {
    Handed(std::os::unix::net::UnixListener),
    Bind(std::path::PathBuf),
}

/// `sarina app-host [flags]`.
pub fn app_host(env: &mut Env, args: &[String]) -> i32 {
    let getenv: Getenv = match &env.getenv {
        Some(g) => g.clone(),
        None => Arc::new(|k: &str| Env::default().getenv(k)),
    };
    let mut fs = FlagSet::new("app-host");
    fs.string("cwd", "", "the folder Sarina works in (default: Sarina in your documents folder, created if it's missing)");
    fs.string(
        "session-dir",
        "",
        "where conversations are saved (default SARINA_SESSION_DIR, or /var/lib/sarina/sessions as for spoken questions)",
    );
    fs.int("idle-exit", 300, "seconds to keep running with no window open and nothing to do (0: never stop)");
    fs.int("approval-timeout", 300, "seconds to wait for your answer to a question before it counts as no");
    let mut err = Vec::new();
    let parsed = fs.parse(args, &mut err);
    env.stderr.extend_from_slice(&err);
    env.flush();
    let rest = match parsed {
        Ok(r) => r,
        Err(e) => return if e == HELP { EXIT_OK } else { EXIT_USAGE },
    };
    if !rest.is_empty() {
        env.eprintln("sarina app-host: this command takes no arguments");
        return EXIT_USAGE;
    }
    let (idle, timeout) = (fs.num("idle-exit"), fs.num("approval-timeout"));
    if idle < 0 || timeout < 1 {
        env.eprintln("sarina app-host: --idle-exit must be 0 or more and --approval-timeout 1 or more");
        return EXIT_USAGE;
    }
    // the stop signals first, before any thread is started (every one after this inherits the block)
    let stop_rx = match take_stop_signals() {
        Ok(rx) => rx,
        Err(e) => {
            env.eprintln(&format!("sarina app-host: {e}"));
            return EXIT_FAILURE;
        }
    };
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
    // where the socket goes, before anything is made (a host outside a user session is refused first)
    let listen = match handed {
        Some(l) => Listen::Handed(l),
        None => match socket::socket_path(&*getenv) {
            Ok(p) => Listen::Bind(p),
            Err(e) => {
                env.eprintln(&format!("sarina app-host: {e}"));
                return EXIT_FAILURE;
            }
        },
    };
    let cwd = match workspace::choose(&fs.str("cwd"), &env.home_dir()) {
        Ok(c) => c,
        Err(e) => {
            env.eprintln(&format!("sarina app-host: --cwd: {e}"));
            return EXIT_USAGE;
        }
    };
    match &cwd {
        Chosen::Home { home, default, why } => env.eprintln(&format!(
            "sarina app-host: couldn't use {default} ({why}). Sarina works in your home folder {home} instead and asks before every change to a file"
        )),
        Chosen::Documents { path, wanted, why } => {
            env.eprintln(&format!("sarina app-host: couldn't use {wanted} ({why}). Sarina works in {path} instead"))
        }
        Chosen::Default(_) | Chosen::Given(_) => {}
    }
    let cwd = cwd.path().to_owned();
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
    let (listener, bound) = match listen {
        Listen::Handed(l) => (l, None),
        Listen::Bind(path) => match socket::bind(&path) {
            Ok((l, lock)) => (l, Some((path, lock))),
            Err(e) => {
                env.eprintln(&format!("sarina app-host: {e}"));
                return EXIT_FAILURE;
            }
        },
    };
    let session_dir = st.session_dir.clone();
    // where the conversation marker goes (SAR-171): the run-time folder the socket's folder is in
    let runtime_dir = crate::testguard::checked_dir("XDG_RUNTIME_DIR", getenv("XDG_RUNTIME_DIR"));
    let host = Arc::new(Host::new(Config {
        initial: st,
        home: env.home.clone(),
        getenv,
        discover: true,
        approval_timeout: Duration::from_secs(timeout as u64),
        tier: None,
        limits: Limits { idle_exit: (idle > 0).then(|| Duration::from_secs(idle as u64)), ..Limits::default() },
        runtime_dir,
    }));
    if let Some(w) = crate::app::watch::Watch::start(host.clone(), &session_dir) {
        let _ = host.watch.set(w);
    }
    let ended = socket::serve(host, listener, stop_rx);
    // the socket goes first, then the folder's lock (dropped with `bound`)
    if let Some((p, _lock)) = bound {
        let _ = std::fs::remove_file(p);
    }
    if ended == socket::Ended::Idle {
        env.eprintln("sarina app-host: nothing to do, stopping");
    }
    EXIT_OK
}
