//! `evals/install-dev.sh` installs the build the evals measure as ~/.local/bin/sarina. It never installs a build with
//! the test hooks (the cargo feature `testhook`), whose variables point Heimdall's lock and signed list at other
//! files: a program that holds their names is refused, however it came to be in the target folder. Cargo is a
//! stand-in here that puts a prepared file where the build would be; the home is a made-up one.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use common::Top;

/// The script run with a made-up home, and a `cargo` that "builds" `program`.
fn install(top: &Top, program: &[u8]) -> std::process::Output {
    let stub = top.write("built", program);
    let cargo = top.write(
        "bin/cargo",
        // the script's own line: cargo build --release --locked --bin sarina-rs --target-dir DIR
        "#!/bin/sh\nfor a in \"$@\"; do dir=$a; done\nmkdir -p \"$dir/release\" && cp \"$STUB\" \"$dir/release/sarina-rs\"\n",
    );
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/install-dev.sh");
    Command::new("bash")
        .arg(script)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", top.s("bin")))
        .env("HOME", top.dir("home"))
        .env("CARGO_TARGET_DIR", top.s("target"))
        .env("STUB", stub)
        .output()
        .unwrap()
}

#[test]
fn a_build_with_the_test_hooks_is_not_installed() {
    for name in ["SARINA_CONTAINED_PATH", "SARINA_TRUST_DIR"] {
        let top = Top::new("install-dev-hooked");
        // a program's bytes with one of the names among them
        let mut program = b"\x7fELF\0\0\x01\0other text\0".to_vec();
        program.extend_from_slice(name.as_bytes());
        program.extend_from_slice(b"\0more\0");
        let out = install(&top, &program);
        let err = common::shown(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{name}: {err}");
        assert!(err.contains("was built with the test hooks") && err.ends_with("not installed\n"), "{name}: {err}");
        assert!(
            !top.0.join("home/.local/bin/sarina").exists() && !top.0.join("home/.local/bin/sarina.new").exists(),
            "{name}: it was installed"
        );
    }
    // a build without them is installed as before
    let top = Top::new("install-dev-plain");
    let out = install(&top, b"#!/bin/sh\necho '{\"commit\":\"0000\"}'\n");
    assert!(out.status.success(), "{}", common::shown(&out.stderr));
    assert!(
        common::shown(&out.stdout).starts_with(&format!("installed {}: 0000", top.s("home/.local/bin/sarina"))),
        "{}",
        common::shown(&out.stdout)
    );
    assert_eq!(std::fs::read(top.0.join("home/.local/bin/sarina")).unwrap(), b"#!/bin/sh\necho '{\"commit\":\"0000\"}'\n");
}
