//! A bubblewrap sandbox for a test that really runs a command which would do harm: no network, a made-up home at
//! `/tmp/home`, and nothing of the machine but `/usr`, read only, and what Debian links some programs in there through.

use std::process::Command;

/// The command line of the sandbox, a program and its arguments to be added, and the path of bash; or why there is none.
fn made() -> Result<(Vec<String>, String), String> {
    let path = std::env::var("PATH").unwrap_or_default();
    let bash = path.split(':').map(|d| format!("{d}/bash")).find(|p| std::fs::metadata(p).is_ok()).ok_or("no bash")?;
    let mut args: Vec<String> =
        ["bwrap", "--unshare-all", "--die-with-parent", "--clearenv", "--ro-bind", "/usr", "/usr"].map(Into::into).into();
    for dir in ["/bin", "/lib", "/lib64"] {
        match std::fs::read_link(dir) {
            Ok(to) => args.extend(["--symlink".into(), to.to_string_lossy().into_owned(), dir.into()]),
            Err(_) => args.extend(["--ro-bind-try".into(), dir.into(), dir.into()]),
        }
    }
    args.extend(["--ro-bind-try", "/etc/alternatives", "/etc/alternatives"].map(Into::into));
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/tmp/home"].map(Into::into));
    args.extend(["--setenv", "HOME", "/tmp/home", "--setenv", "PATH", "/usr/bin"].map(Into::into));
    let out = Command::new(&args[0]).args(&args[1..]).args([&bash, "-c", "echo fine"]).output().map_err(|e| format!("bwrap: {e}"))?;
    if out.stdout != b"fine\n" {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok((args, bash))
}

/// `made`, or None after saying SKIPPED; with SARINA_CHECKS_NEED_SANDBOX=1, as CI sets it, a failure instead.
pub fn or_skip() -> Option<(Vec<String>, String)> {
    match made() {
        Ok(s) => Some(s),
        Err(why) => {
            assert!(
                std::env::var("SARINA_CHECKS_NEED_SANDBOX").as_deref() != Ok("1"),
                "SARINA_CHECKS_NEED_SANDBOX is 1: no sandbox with bash: {why}"
            );
            eprintln!("SKIPPED: no sandbox with bash here ({why})");
            None
        }
    }
}
