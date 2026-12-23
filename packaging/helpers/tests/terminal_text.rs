//! What a search prints of a saved conversation is shown on a terminal, never obeyed by it, as in the core's `sarina`
//! (rust/sarina/src/cli/screen.rs); into a pipe every byte goes as it came. With the stand-in model of the recordings.

#[path = "../../voice/tests/support/terminal.rs"]
mod terminal;

use std::path::Path;
use std::process::{Command, Stdio};
use terminal::on_a_terminal;

#[test]
fn a_saved_conversation_is_shown_on_a_terminal_and_goes_into_a_pipe_as_it_is() {
    let top = std::env::temp_dir().join(format!("sarina-helpers-terminal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(top.join("sessions")).unwrap();
    std::fs::write(
        top.join("sessions/made-up.json"),
        r#"{"session_id": "made-up", "messages": [{"role": "user", "content": "The old \u001b[8mhinge"}, {"role": "assistant", "content": "Oil\u009b2J it.\u202e"}]}"#,
    )
    .unwrap();
    let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/recorded/bert");
    let search = |model: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-helpers"));
        cmd.arg("memory-search").arg("--model-dir").arg(model).arg("--session-dir").arg(top.join("sessions")).arg("hinge");
        cmd.env_clear().env("PATH", "/usr/bin:/bin").env("HOME", &top).current_dir(&top).stdin(Stdio::null());
        cmd.envs(["ORT_DYLIB_PATH", "LD_LIBRARY_PATH"].iter().filter_map(|k| Some((k, std::env::var_os(k)?))));
        cmd
    };
    let piped = |model: &Path| String::from_utf8(search(model).output().unwrap().stdout).unwrap();

    let found = piped(&model);
    if found.contains("missing onnxruntime") {
        assert!(std::env::var_os("SARINA_HELPERS_NEED_ORT").is_none_or(|v| v != "1"), "ONNX Runtime was not found, and this run needs it");
    } else {
        assert!(found.ends_with("  made-up\n  task:    The old \u{1b}[8mhinge\n  outcome: Oil\u{9b}2J it.\u{202e}\n"), "{found:?}");
        let shown = found.replace('\u{1b}', "\\x1b").replace('\u{9b}', "\\x9b").replace('\u{202e}', "\\u{202e}");
        assert_eq!(on_a_terminal(search(&model)), (shown, Some(0)));
    }
    // an error names the folder it was given
    let missing = Path::new("no\u{1b}[8mmodel");
    let error = piped(missing);
    assert!(error.contains("no\u{1b}[8mmodel"), "{error:?}");
    assert_eq!(on_a_terminal(search(missing)), (error.replace('\u{1b}', "\\x1b"), Some(1)));
    let _ = std::fs::remove_dir_all(&top);
}
