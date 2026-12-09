//! The port against the recorded answers of the Python originals it was written from (tests/run.py, testdata/recorded/): every
//! function-level and program-level case, with stand-ins for everything the programs start, inside a view of the machine of
//! the run's own. It needs the hook binary (`cargo test --features testhook`), python3 and user namespaces; without the
//! feature the test is listed as ignored. SARINA_VOICE_NO_SKIPS=1 (CI): a case that is skipped fails the run.

#[test]
#[cfg_attr(not(feature = "testhook"), ignore = "the recorded cases need the hook binary: cargo test --features testhook")]
fn the_port_answers_as_the_python_originals_did() {
    #[cfg(not(feature = "testhook"))]
    panic!("the recorded cases need the hook binary: cargo test --features testhook");
    #[cfg(feature = "testhook")]
    {
        let run = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run.py");
        let mut cmd = std::process::Command::new("python3");
        cmd.args(["-I", run, "--voice", env!("CARGO_BIN_EXE_sarina-voice"), "--hook", env!("CARGO_BIN_EXE_sarina-voice-testhook")]);
        if std::env::var_os("SARINA_VOICE_NO_SKIPS").is_some_and(|v| v == "1") {
            cmd.arg("--no-skips");
        }
        let out = cmd.output().expect("python3 runs the recorded cases (tests/run.py): it must be on PATH");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        // the last line says how many cases ran against how many recordings
        println!("{}", text.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"));
        assert!(out.status.success(), "the port does not answer as recorded:\n{text}");
        assert!(text.contains("all as recorded"), "tests/run.py ended without its summary:\n{text}");
    }
}
