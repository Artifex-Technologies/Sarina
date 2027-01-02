//! Go: `service/command.go`: `sarina service` (and the `sarina-service` name): the flags with the environment's
//! defaults (the token and API key read after parsing, never shown in the usage), the refusal to listen beyond loopback
//! (not Go's, which allowed it with a token: the service answers only a loopback `Host`, so such a listener could
//! answer no one, and docs/CONTRACTS.md says loopback only), the banner, then the service until SIGINT or SIGTERM
//! (Go's `Shutdown`: 5 s for the busy connections).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;

use super::tiercmd::{escalation_options, register_escalation};
use super::{Env, Getenv, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};
use crate::config::model_from_env;
use crate::goflag::{FlagSet, HELP};
use crate::gotext;
use crate::service::{is_loopback_host, parse_ip, serve, Config, Server};

/// Go's `triBool.resolve`: the flag when given, else the environment's value when it reads as a bool, else `def`.
fn resolve(fs: &FlagSet, name: &str, env: &str, def: bool) -> bool {
    if fs.is_set(name) {
        return fs.str(name) == "true";
    }
    let e = gotext::trim_space(env);
    match crate::goflag::parse_bool(e) {
        Some(v) if !e.is_empty() => v,
        _ => def,
    }
}

/// Go's `net.Listen("tcp", JoinHostPort(host, port))` with its error texts, for the hosts the service and the console
/// accept (a loopback address or `localhost`; both refuse any other before they listen): a port out of range, a host
/// that is no address (a loopback address in brackets), the kernel's refusal to bind. Not Go's: an address that is not
/// a loopback one is refused here as well, whatever the caller checked, so nothing of Sarina's can listen beyond this
/// computer through this function.
pub(crate) fn listen(host: &str, port: i64) -> Result<TcpListener, String> {
    let ps = port.to_string();
    if !(0..=65535).contains(&port) {
        return Err(format!("listen tcp: address {ps}: invalid port"));
    }
    let ip: IpAddr = if let Some(ip) = parse_ip(host) {
        ip
    } else if gotext::equal_fold(host, "localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        return Err(format!("listen tcp: lookup {host}: no such host"));
    };
    if !ip.is_loopback() {
        return Err(format!("listen tcp: {host} is not a loopback address"));
    }
    let addr = SocketAddr::new(ip, port as u16);
    TcpListener::bind(addr).map_err(|e| format!("listen tcp {addr}: bind: {}", crate::goerr::text(&e)))
}

/// SIGINT and SIGTERM blocked in this thread (and the threads it starts) and taken by one thread of their own, which
/// tells `stop` (Go's `signal.NotifyContext`).
pub(crate) fn signals(stop: std::sync::mpsc::Sender<()>) {
    // SAFETY: a signal set built and used locally; pthread_sigmask on the calling thread only.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
    let _ = std::thread::Builder::new().name("signals".into()).spawn(move || loop {
        let mut sig: libc::c_int = 0;
        // SAFETY: as above; sigwait fills `sig`.
        let r = unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigwait(&set, &mut sig)
        };
        if r == 0 {
            let _ = stop.send(());
        }
    });
}

/// `sarina service [flags]`.
pub fn service(env: &mut Env, args: &[String]) -> i32 {
    let getenv: Getenv = match &env.getenv {
        Some(g) => g.clone(),
        None => Arc::new(|k: &str| Env::default().getenv(k)),
    };
    let d = model_from_env(&*getenv);
    let mut fs = FlagSet::new("service");
    fs.string("host", "127.0.0.1", "address to listen on (only your own computer's: 127.0.0.1, ::1, or localhost)");
    fs.int("port", 8899, "port to listen on");
    fs.string("token", "", "bearer token needed for everything except /healthz (env SARINA_SERVICE_TOKEN); empty: no authentication");
    fs.string("model", &d.model, "default model (env OPENAI_MODEL)");
    fs.string("base-url", &d.base_url, "default OpenAI-compatible endpoint (env OPENAI_BASE_URL)");
    fs.string("api-key", "", "default API key (env OPENAI_API_KEY)");
    fs.string("session-dir", ".port_sessions/agent", "where sessions are saved");
    fs.string("scratchpad-root", ".port_sessions/scratchpad", "where temporary files go");
    fs.int("max-sessions", 20, "how many sessions to keep open (the least recently used is closed first)");
    fs.tribool(
        "permit-shell",
        "let callers allow shell commands with allow_shell (default: only if there's a token; env SARINA_SERVICE_PERMIT_SHELL)",
    );
    fs.tribool(
        "permit-write",
        "let callers allow file changes with allow_write (default: only if there's a token; env SARINA_SERVICE_PERMIT_WRITE)",
    );
    fs.tribool(
        "permit-backend-override",
        "let callers set base_url and api_key (default: only if there's a token; env SARINA_SERVICE_PERMIT_BACKEND)",
    );
    fs.list(
        "cwd-root",
        "only let sessions work in this folder (repeatable; env SARINA_SERVICE_CWD_ROOTS, a path list); without it: anywhere",
    );
    register_escalation(&mut fs);
    let mut err = Vec::new();
    let parsed = fs.parse(args, &mut err);
    env.stderr.extend_from_slice(&err);
    env.flush();
    if let Err(e) = parsed {
        return if e == HELP { EXIT_OK } else { EXIT_USAGE };
    }
    let token = if fs.is_set("token") { fs.str("token") } else { getenv("SARINA_SERVICE_TOKEN") };
    let api_key = if fs.is_set("api-key") { fs.str("api-key") } else { d.api_key.clone() };
    let mut roots = fs.values("cwd-root");
    for r in getenv("SARINA_SERVICE_CWD_ROOTS").split(':') {
        if !r.is_empty() {
            roots.push(r.to_owned());
        }
    }
    let host = fs.str("host");
    if !is_loopback_host(&host) {
        env.eprintln(&format!(
            "sarina service: can't listen on {host}. The service is only available on your own computer (127.0.0.1, ::1, or localhost)."
        ));
        return EXIT_USAGE;
    }
    let trusted = !token.is_empty();
    let abs_dir = |p: &str| crate::gopath::abs(p.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or_else(|_| p.to_owned());
    let cfg = Config {
        token: token.clone(),
        model: fs.str("model"),
        base_url: fs.str("base-url"),
        api_key,
        session_dir: abs_dir(&fs.str("session-dir")),
        scratchpad_root: abs_dir(&fs.str("scratchpad-root")),
        max_sessions: fs.num("max-sessions"),
        permit_shell: resolve(&fs, "permit-shell", &getenv("SARINA_SERVICE_PERMIT_SHELL"), trusted),
        permit_write: resolve(&fs, "permit-write", &getenv("SARINA_SERVICE_PERMIT_WRITE"), trusted),
        permit_backend_override: resolve(&fs, "permit-backend-override", &getenv("SARINA_SERVICE_PERMIT_BACKEND"), trusted),
        cwd_roots: roots,
        home: env.home.clone(),
        getenv: getenv.clone(),
        discover: true,
        escalation: escalation_options(&fs),
    };
    let server = Arc::new(Server::new(cfg.clone()));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    signals(stop_tx);
    let ln = match listen(&host, fs.num("port")) {
        Ok(l) => l,
        Err(e) => {
            env.eprintln(&format!("sarina service: {e}"));
            return EXIT_FAILURE;
        }
    };
    let addr = ln.local_addr().map(|a| a.to_string()).unwrap_or_default();
    banner(env, &cfg, &addr);
    serve(server, ln, stop_rx);
    EXIT_OK
}

/// Go's `banner`.
fn banner(env: &mut Env, cfg: &Config, addr: &str) {
    if cfg.token.is_empty() {
        env.eprintln("WARNING: no token is set, so any program on your computer can use this service.");
        env.eprintln(
            "         Set SARINA_SERVICE_TOKEN or --token. Without a token, callers can't turn on commands, file changes, or another model server unless a --permit flag allows it.",
        );
    }
    let auth = if cfg.token.is_empty() { "OFF" } else { "on" };
    let yn = |b: bool| if b { "yes" } else { "no" };
    let roots = if cfg.cwd_roots.is_empty() { "anywhere".to_owned() } else { cfg.cwd_roots.join(", ") };
    let mut b = format!("sarina service listening on http://{addr}  auth={auth}\n");
    b.push_str(&format!("  model={} base_url={}\n  session_dir={} pool={}\n", cfg.model, cfg.base_url, cfg.session_dir, cfg.max_sessions));
    if cfg.escalation.is_some() {
        b.push_str("  claude_cli escalation tier: on (operator flag)\n");
    }
    b.push_str(&format!(
        "  callers may set: shell={} write={} backend={}; cwd roots: {roots}\n",
        yn(cfg.permit_shell),
        yn(cfg.permit_write),
        yn(cfg.permit_backend_override)
    ));
    env.stderr.extend_from_slice(b.as_bytes());
    env.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that is not a loopback address is refused before anything listens, with a token or without one; the
    /// refusal does not print the token.
    #[test]
    fn a_host_beyond_loopback_is_refused() {
        for host in ["0.0.0.0", "::", "192.0.2.7", "example.invalid", ""] {
            for token in [&["--token", "made-up-token-123456"][..], &[][..]] {
                let mut env = Env { home: "/nonexistent".into(), getenv: Some(Arc::new(|_: &str| String::new())), ..Env::default() };
                let args: Vec<String> = ["--host", host, "--port", "0"].iter().chain(token).map(|s| s.to_string()).collect();
                assert_eq!(service(&mut env, &args), EXIT_USAGE, "--host {host:?} {token:?}");
                let err = String::from_utf8_lossy(&env.stderr).into_owned();
                let want = format!(
                    "sarina service: can't listen on {host}. The service is only available on your own computer (127.0.0.1, ::1, or localhost).\n"
                );
                assert_eq!(err, want);
            }
        }
    }

    #[test]
    fn listen_takes_loopback_hosts_only() {
        for host in ["127.0.0.1", "localhost", "LOCALHOST", "127.0.0.2"] {
            let ln = listen(host, 0).unwrap_or_else(|e| panic!("{host}: {e}"));
            assert!(ln.local_addr().unwrap().ip().is_loopback(), "{host}");
        }
        assert_eq!(listen("[::1]", 0).err().as_deref(), Some("listen tcp: lookup [::1]: no such host"));
        // refused before anything is bound, also for a caller that did not ask `is_loopback_host` first
        for host in ["0.0.0.0", "::", "192.0.2.7", "2001:db8::7", "::ffff:192.0.2.7"] {
            assert_eq!(listen(host, 0).err(), Some(format!("listen tcp: {host} is not a loopback address")));
        }
        assert_eq!(listen("example.invalid", 0).err().as_deref(), Some("listen tcp: lookup example.invalid: no such host"));
        assert_eq!(listen("127.0.0.1", 70000).err().as_deref(), Some("listen tcp: address 70000: invalid port"));
    }
}
