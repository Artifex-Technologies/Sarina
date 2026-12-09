//! The command line a question is handed to `sarina` with (ask::command): what a spoken turn may use is this list and nothing
//! else. The tools are written out here on purpose: a change to the port's list fails this test until the list here is changed
//! with it, in the same review.

use sarina_voice::ask::{self, Ctx, SPOKEN_BRIEF, VOICE_TOOLS};
use sarina_voice::py::Env;

/// What a spoken question may use: reading, and the vault (the only place it may write, through the vault's own safety gate).
const TOOLS: &str = "read_file,list_dir,glob_search,grep_search,vault_search,vault_read,vault_write,system_status,crash_detail,\
stage_binary,reverse_engineer,crypto_identify,crypto_decode,crypto_classic,crypto_hash,crypto_modern,stego_inspect";

/// A made-up home that is not there: no sarina.env, no vault, so only what the test passes is used, and nothing is left behind.
fn ctx(name: &str, more: &[(&str, &str)]) -> Ctx {
    let home = std::env::temp_dir().join(format!("sarina-voice-command-{}-{}", std::process::id(), name));
    assert!(!home.exists(), "{} is in the way", home.display());
    let home = home.to_str().expect("a UTF-8 path").to_string();
    let mut vars = vec![
        ("HOME".to_string(), home.clone()),
        ("XDG_CONFIG_HOME".to_string(), format!("{home}/.config")),
        ("SARINA_VAULT".to_string(), format!("{home}/vault")),
        ("SARINA_SESSION_DIR".to_string(), format!("{home}/sessions")),
    ];
    vars.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    Ctx::new(Env { vars })
}

fn command(c: &Ctx, write: bool, shell: bool, voice: bool, resume: Option<&str>, rules: &str) -> Vec<String> {
    ask::command(c, "is my disk full", "/work", write, shell, voice, resume, rules).unwrap_or_else(|e| panic!("command: {}", e.0))
}

fn after<'a>(cmd: &'a [String], flag: &str) -> &'a str {
    let i = cmd.iter().position(|a| a == flag).unwrap_or_else(|| panic!("no {flag} in {cmd:?}"));
    &cmd[i + 1]
}

#[test]
fn a_spoken_turn_gets_the_voice_tools_and_nothing_else() {
    assert_eq!(VOICE_TOOLS, TOOLS, "the list a spoken question may use changed: change it here too, on purpose");
    let c = ctx("voice", &[]);
    let cmd = command(&c, false, false, true, None, "");
    assert_eq!(&cmd[..3], ["sarina", "chat", "is my disk full"]);
    assert_eq!(after(&cmd, "--cwd"), "/work");
    assert_eq!(after(&cmd, "--session-dir"), c.sessions());
    assert_eq!(after(&cmd, "--tools"), TOOLS);
    let tools = cmd.iter().position(|a| a == "--tools").expect("--tools");
    assert_eq!(cmd[tools + 2], "--allow-write", "the vault is the one place a spoken turn may write: {cmd:?}");
    assert_eq!(after(&cmd, "--append-system-prompt"), SPOKEN_BRIEF);
    assert!(!cmd.iter().any(|a| a == "--allow-shell"), "{cmd:?}");
    assert_eq!(cmd.len(), tools + 5, "nothing after the brief: {cmd:?}");
}

#[test]
fn the_shell_is_given_only_when_asked_for() {
    let c = ctx("shell", &[]);
    let cmd = command(&c, true, true, true, None, "");
    assert_eq!(cmd.last().map(String::as_str), Some("--allow-shell"));
    assert_eq!(cmd.iter().filter(|a| *a == "--allow-write").count(), 1, "{cmd:?}");
    assert_eq!(after(&cmd, "--tools"), TOOLS);
}

#[test]
fn extra_tools_are_names_only() {
    // an add-on's tools, from the environment: a name with anything but letters, digits, _ and - is dropped
    let c = ctx("extra", &[("LABYRINTH_VOICE_EXTRA_TOOLS", " tarot_draw ,bash;rm,ok-2,,$(id),--allow-shell x,a b,read_file\n")]);
    let cmd = command(&c, false, false, true, None, "");
    assert_eq!(after(&cmd, "--tools"), format!("{TOOLS},tarot_draw,ok-2,read_file"));
    assert!(!cmd.iter().any(|a| a == "--allow-shell"), "{cmd:?}");
}

#[test]
fn a_resumed_turn_names_its_session_first() {
    let c = ctx("resume", &[]);
    let cmd = command(&c, false, false, true, Some("abc-1"), "");
    assert_eq!(&cmd[..4], ["sarina", "resume", "abc-1", "is my disk full"]);
    assert_eq!(after(&cmd, "--tools"), TOOLS);
}

#[test]
fn a_typed_question_gets_no_tool_list_and_writes_only_when_asked() {
    let c = ctx("typed", &[]);
    let cmd = command(&c, false, false, false, None, "rules that are for the voice");
    assert_eq!(cmd, ["sarina", "chat", "is my disk full", "--cwd", "/work", "--session-dir", c.sessions().as_str()]);
    let cmd = command(&c, true, false, false, None, "");
    assert_eq!(cmd.last().map(String::as_str), Some("--allow-write"));
    assert!(!cmd.iter().any(|a| a == "--tools" || a == "--append-system-prompt"), "{cmd:?}");
}

#[test]
fn the_callers_rules_follow_the_brief_with_the_owner_named() {
    let c = ctx("rules", &[("SARINA_OWNER_NAME", " Sam "), ("SARINA_OWNER_NOTE", "also Sammy")]);
    let cmd = command(&c, false, false, true, None, "Call the person {owner}.{owner_note}");
    assert_eq!(after(&cmd, "--append-system-prompt"), format!("{SPOKEN_BRIEF}\n\nCall the person Sam. also Sammy"));
}
