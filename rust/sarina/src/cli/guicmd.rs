//! Go: `gui/command.go`: `sarina gui` (and the `sarina-gui` name): the flags with the environment's defaults (the API
//! key read after parsing, never shown in the usage), loopback only, the settings the console starts with, the launch
//! link with its token, the browser opened unless --no-browser, then the console until SIGINT or SIGTERM (Go's
//! `Shutdown` with 3 s of grace).

use std::sync::Arc;
use std::time::Duration;

use super::servicecmd::{listen, signals};
use super::tiercmd::{escalation_options, register_escalation};
use super::{Env, Getenv, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};
use crate::config::{default_runtime, model_from_env, DEFAULT_TIMEOUT_SECONDS};
use crate::goflag::{FlagSet, HELP};
use crate::gotext;
use crate::gui::state::{abs_dir, default_state, APPROVAL_AUTO};
use crate::gui::{serve, Config, Server};
use crate::service::is_loopback_host;

/// Go's `openBrowser`: a convenience only (failure ignored); the child's output goes nowhere and it is not waited for.
/// No signal blocked: the browser it may start would otherwise keep this process's blocked SIGINT and SIGTERM.
fn open_browser(url: &str) {
    let mut cmd = crate::tools::exec::command("xdg-open");
    cmd.arg(url).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let _ = cmd.spawn();
}

/// `sarina gui [flags]`.
pub fn gui(env: &mut Env, args: &[String]) -> i32 {
    let getenv: Getenv = match &env.getenv {
        Some(g) => g.clone(),
        None => Arc::new(|k: &str| Env::default().getenv(k)),
    };
    let d = model_from_env(&*getenv);
    let mut fs = FlagSet::new("gui");
    fs.string("host", "127.0.0.1", "address to listen on (only your own computer's: 127.0.0.1, ::1, or localhost)");
    fs.int("port", 8765, "port to listen on");
    fs.string("cwd", ".", "the folder Sarina works in");
    fs.string("model", &d.model, "model name (env OPENAI_MODEL)");
    fs.string("base-url", &d.base_url, "OpenAI-compatible base URL (env OPENAI_BASE_URL)");
    fs.string("api-key", "", "API key (env OPENAI_API_KEY); the console never shows it");
    fs.string("session-dir", "", "where sessions are saved (default <cwd>/.port_sessions/agent)");
    fs.bool("allow-shell", false, "let Sarina run shell commands from the start");
    fs.bool("allow-write", false, "let Sarina change files from the start");
    fs.bool("auto-approve", false, "don't ask before each command or change that's allowed");
    fs.float("temperature", 0.0, "sampling temperature");
    fs.float("timeout-seconds", DEFAULT_TIMEOUT_SECONDS, "seconds to wait for each model call");
    fs.bool("stream", true, "show the reply while it's being written");
    fs.int("max-turns", 12, "model turns for each message");
    fs.string("append-system-prompt", "", "text added after the system prompt");
    fs.bool("no-browser", false, "don't open the console in your browser");
    fs.list("add-dir", "another folder Sarina can work in (repeatable)");
    register_escalation(&mut fs);
    let mut err = Vec::new();
    let parsed = fs.parse(args, &mut err);
    env.stderr.extend_from_slice(&err);
    env.flush();
    if let Err(e) = parsed {
        return if e == HELP { EXIT_OK } else { EXIT_USAGE };
    }
    let api_key = if fs.is_set("api-key") { fs.str("api-key") } else { d.api_key.clone() };
    let host = fs.str("host");
    if !is_loopback_host(&host) {
        env.eprintln(&format!(
            "sarina gui: can't listen on {host}. The console has no sign-in and might be allowed to run commands, so it's only available on your own computer (127.0.0.1, ::1, or localhost)."
        ));
        return EXIT_USAGE;
    }
    let cwd = fs.str("cwd");
    let mut st = default_state(&*getenv, &cwd);
    let abs = match abs_dir(&cwd) {
        Ok(a) => a,
        Err(e) => {
            env.eprintln(&format!("sarina gui: --cwd: {}", e.msg));
            return EXIT_USAGE;
        }
    };
    st.model = fs.str("model");
    st.base_url = fs.str("base-url");
    st.api_key = api_key;
    st.allow_shell = fs.is_true("allow-shell");
    st.allow_write = fs.is_true("allow-write");
    if fs.is_true("auto-approve") {
        st.approval_mode = APPROVAL_AUTO.into();
    }
    st.temperature = fs.f64("temperature");
    st.timeout_seconds = fs.f64("timeout-seconds");
    st.stream = fs.is_true("stream");
    st.max_turns = fs.num("max-turns");
    st.append_system_prompt = fs.str("append-system-prompt");
    let session_dir = fs.str("session-dir");
    if !session_dir.is_empty() {
        st.session_dir = crate::gopath::abs(session_dir.as_bytes()).map(|a| gotext::lossy(&a)).unwrap_or_default();
        st.session_dir_explicit = true;
    }
    for dd in fs.values("add-dir") {
        match abs_dir(&dd) {
            Ok(a) => st.extra_dirs.push(a),
            Err(e) => {
                env.eprintln(&format!("sarina gui: --add-dir: {}", e.msg));
                return EXIT_USAGE;
            }
        }
    }
    st.cwd = abs.clone();
    if !st.session_dir_explicit {
        st.session_dir = default_runtime(&abs).session_directory;
    }
    let banner = format!(
        "  workspace={}\n  model={} base_url={}\n  session_dir={}\n  permissions={} approval={}\n",
        st.cwd,
        st.model,
        st.base_url,
        st.session_dir,
        st.permission_mode(),
        st.approval_mode
    );
    let server = Arc::new(Server::new(Config {
        initial: st,
        token: String::new(),
        home: env.home.clone(),
        getenv,
        discover: true,
        approval_timeout: Duration::ZERO,
        escalation: escalation_options(&fs),
    }));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    signals(stop_tx);
    let ln = match listen(&host, fs.num("port")) {
        Ok(l) => l,
        Err(e) => {
            env.eprintln(&format!("sarina gui: {e}"));
            return EXIT_FAILURE;
        }
    };
    let addr = ln.local_addr().map(|a| a.to_string()).unwrap_or_default();
    let url = format!("http://{addr}/?t={}", server.token);
    env.eprintln(&format!("sarina gui: {url}"));
    env.stderr.extend_from_slice(banner.as_bytes());
    env.eprintln("  Anyone on your computer with this link can use the console. Keep it to yourself.");
    if !fs.is_true("no-browser") {
        open_browser(&url);
    }
    serve(server, ln, stop_rx);
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console listens on this computer only: a host that is not a loopback address is refused before anything
    /// listens, a browser is opened or a workspace is read.
    #[test]
    fn a_host_beyond_loopback_is_refused() {
        for host in ["0.0.0.0", "::", "[::]", "192.0.2.7", "2001:db8::7", "example.invalid", "localhost.example.invalid", ""] {
            let mut env = Env { home: "/nonexistent".into(), getenv: Some(Arc::new(|_: &str| String::new())), ..Env::default() };
            let args: Vec<String> =
                ["--host", host, "--port", "0", "--no-browser", "--cwd", "/nonexistent"].iter().map(|s| s.to_string()).collect();
            assert_eq!(gui(&mut env, &args), EXIT_USAGE, "--host {host:?}");
            let err = String::from_utf8_lossy(&env.stderr).into_owned();
            assert_eq!(
                err,
                format!("sarina gui: can't listen on {host}. The console has no sign-in and might be allowed to run commands, so it's only available on your own computer (127.0.0.1, ::1, or localhost).\n")
            );
        }
    }
}
