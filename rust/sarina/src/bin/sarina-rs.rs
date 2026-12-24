//! `sarina-rs`: the Rust build's entry point, installed as `/usr/bin/sarina` (and its `sarina-service` and `sarina-gui`
//! names). As Go's `cmd/sarina`: the name it was started as picks the command, then Heimdall's containment lock is checked
//! before anything runs. Every command is in `cli::COMMANDS`, and the usage (no command, `help`, an unknown one) is
//! answered here too. A command whose arguments are not all UTF-8 is refused (one line on standard error, exit status 2,
//! nothing run): the commands take text. Nothing is handed to the Go build any more (since 2026-11-18).

use std::os::unix::ffi::OsStringExt;

use sarina::cli::entry;

fn getenv(k: &str) -> Vec<u8> {
    if k == sarina::spoken::SAID {
        return sarina::spoken::said().into_bytes();
    }
    std::env::var_os(k).map(OsStringExt::into_vec).unwrap_or_default()
}

fn main() {
    // what was said (SARINA_SAID) is kept and taken out of the environment at once, before any thread is started, so no
    // program Sarina starts sees it; it is read through `spoken::said` from here on
    sarina::spoken::take_said();
    let mut args: Vec<Vec<u8>> = std::env::args_os().map(OsStringExt::into_vec).collect();
    let argv0 = if args.is_empty() { Vec::new() } else { args.remove(0) };
    if let Some(c) = entry::alias_command(&argv0) {
        args.insert(0, c.as_bytes().to_vec());
    }
    let mut env =
        sarina::cli::Env { sink: Some(Box::new(write_through)), screens: sarina::cli::screen::of_process(), ..Default::default() };
    let (on, why) = sarina::trust::contained(&|k: &str| sarina::gotext::lossy(&getenv(k)));
    if on && !entry::allowed_when_contained(&args) {
        env.stderr = entry::contained_message(&why).into_bytes();
        env.flush();
        std::process::exit(3);
    }
    // Go's cli.Main: no command, help, or one not in the table
    if let Some((code, out, err)) = sarina::cli::not_a_command(&args) {
        (env.stdout, env.stderr) = (out, err);
        env.flush();
        std::process::exit(code);
    }
    // a command in the table (so its name is UTF-8); its arguments must be text, or nothing runs
    let command = String::from_utf8_lossy(&args[0]).into_owned();
    let words = match entry::text_arguments(&command, &args[1..]) {
        Ok(w) => w,
        Err(refusal) => {
            env.stderr = refusal.into_bytes();
            env.flush();
            std::process::exit(sarina::cli::EXIT_USAGE);
        }
    };
    let Some(run) = sarina::cli::ported(&command) else { unreachable!("not_a_command answers a command not in the table") };
    // the add-on files are the packages' folder unless the environment names another (or, empty, none): the library reads
    // only the variable, so no test of it sees this machine's add-ons
    if std::env::var_os(sarina::addons::ENV).is_none() {
        // at the start of main, before any thread is started
        std::env::set_var(sarina::addons::ENV, sarina::addons::DEFAULT_DIR);
    }
    // Go's cli.Main: SARINA_CRYPTO=auto and SARINA_MATH=auto decided for every command, in the process's environment (the
    // commands' children see it); not Go's: from the question alone (what was said, or the command's positional words),
    // and for a resumed session from the sets a run noted it using (`session::usedsets`, never the session file's calls).
    // With SARINA_TOOLSETS=auto nothing is decided here: the two sets are loaded per message like every other
    // (`tools::sets`)
    let line: Vec<String> = std::iter::once(command).chain(words.iter().cloned()).collect();
    let var = |k: &str| sarina::gotext::lossy(&getenv(k));
    if sarina::tools::sets::mode(&var) != Ok(sarina::tools::sets::Mode::Auto) {
        for (k, v) in sarina::trachtenberg::auto_decisions(&var, &line) {
            // at the start of main, before any thread is started
            std::env::set_var(k, v);
        }
    }
    let code = run(&mut env, &words);
    env.flush();
    sarina::tools::tierwatch::last_look();
    std::process::exit(code);
}

/// Writes to standard output (1) or error (2) at once, as Go's unbuffered os.Stdout: a prompt without a newline ("Launch?
/// [y/N] ") must be out before a program started next writes to the same terminal. A closed pipe ends the process by
/// SIGPIPE, as Go's runtime does (`os.epipecheck`: the default disposition put back and the signal raised, even when the
/// caller started it with SIGPIPE ignored; the differential checks both).
fn write_through(fd: i32, b: &[u8]) {
    use std::io::Write;
    let r = if fd == 1 {
        let mut o = std::io::stdout().lock();
        o.write_all(b).and_then(|()| o.flush())
    } else {
        std::io::stderr().lock().write_all(b)
    };
    if matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe) {
        // SAFETY: the default disposition restored and the signal raised; the process ends here as Go's would.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::raise(libc::SIGPIPE);
        }
    }
}
