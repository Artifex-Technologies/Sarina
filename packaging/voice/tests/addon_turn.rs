//! A spoken turn that belongs to an add-on (Sarina's add-on files, docs/CONTRACTS.md "Add-on files"): labyrinth-ask-sarina
//! gives `sarina chat` what was said in SARINA_SAID and runs no add-on's program itself; the core reads the add-on file,
//! chooses the add-on by its words, runs its prefetch once and frames the answer for the model.
//!
//! The first test needs nothing but the stand-ins of tests/support. The second runs the real core (SARINA_VOICE_TEST_CORE,
//! as tests/real_core.rs), and since an add-on file and the programs it names must be root's, the voice program runs as
//! root of a user namespace of its own (`unshare -r -m`) with a copy of the shell put over the machine's in its own mount
//! namespace; without user namespaces it says so and does nothing, and with SARINA_VOICE_NO_SKIPS=1 (CI) that is a
//! failure. The model is a loopback stand-in; home, run folder, sessions, add-on folder and PATH are made up.

mod support;

use sarina_voice::ask::VOICE_TOOLS;
use std::os::unix::fs::PermissionsExt;
use support::{core, Model, World};

/// The shell under /usr, links resolved: what the made-up add-on's server and prefetch are started with.
fn shell() -> String {
    std::fs::canonicalize("/usr/bin/sh").unwrap().to_str().unwrap().to_owned()
}

/// A made-up add-on in `addons/`: its server a small MCP stand-in with one tool, `echo`; its voice part that tool and a
/// prefetch that notes each run (`prefetch-runs`), what it was given (`prefetch-said`, `prefetch-env`) and answers.
fn add_on(w: &World) {
    let init = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}"#;
    let list = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo."}]}}"#;
    w.write(
        "mcp",
        &format!(
            "n=0\nwhile IFS= read -r line; do\n  case \"$line\" in *'\"id\":'*) n=$((n+1)) ;; *) continue ;; esac\n  case $n in\n    1) printf '%s\\n' '{init}' ;;\n    2) printf '%s\\n' '{list}' ;;\n    *) printf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":'$n',\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}' ;;\n  esac\ndone\n"
        ),
    );
    let d = w.path("");
    w.write(
        "prefetch",
        &format!(
            "echo run >> {d}/prefetch-runs\n/usr/bin/cat > {d}/prefetch-said\n/usr/bin/tr '\\000' '\\n' < /proc/$$/environ > {d}/prefetch-env\nprintf '%s\\n' '{{\"ran\":\"mcp__tarot__echo\",\"result\":\"Card 1 of 3: The Tower, reversed.\"}}'\n"
        ),
    );
    let file = format!(
        "{{\"id\":\"tarot\",\"name\":\"Tarot\",\"words\":[\"tarot\"],\"mcpServers\":{{\"tarot\":{{\"command\":\"{sh}\",\"args\":[\"{d}/mcp\"]}}}},\
         \"voice\":{{\"tools\":[\"mcp__tarot__echo\"],\"prefetch\":[\"{sh}\",\"{d}/prefetch\"],\"rule\":\"Name the card first.\"}}}}",
        sh = shell()
    );
    w.write("addons/tarot.json", &file);
    for (p, mode) in [("addons", 0o755), ("addons/tarot.json", 0o644), ("mcp", 0o644), ("prefetch", 0o644)] {
        std::fs::set_permissions(w.root.join(p), std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[test]
fn the_voice_program_runs_no_add_on_program_and_passes_what_was_said() {
    let w = World::new("addon-stand-in");
    add_on(&w);
    let env_file = w.path("chat-env");
    w.sarina(&format!("route) printf 'chat\\n' ;;\nchat|resume) /usr/bin/env > {env_file}; printf 'The Tower is change.' ;;"));
    let (code, out) = w.ask(
        &["--voice", "(Style hint, never mention it: be brief.) a tarot reading please"],
        &[
            ("SARINA_ADDONS_DIR", "<D>/addons"),
            ("LABYRINTH_VOICE_PREFETCH", ""),
            ("LABYRINTH_VOICE_EXTRA_TOOLS", ""),
            ("SARINA_SAID_AGAIN", "1"),
        ],
    );
    assert_eq!((code, out.as_str()), (0, "The Tower is change.\n"));
    // the add-on's prefetch is never run by the voice program (only the core runs it, and here the core is a stand-in)
    assert!(w.read("prefetch-runs").is_none(), "the voice program ran the add-on's prefetch");
    // `sarina chat` gets the voice program's own tool list, nothing of the add-on's, and what was said alone
    let chat = w.sarina_calls("chat");
    assert_eq!(chat.len(), 1, "{:?}", w.calls());
    let tools = chat[0].iter().position(|a| a == "--tools").map(|i| chat[0][i + 1].clone()).unwrap();
    assert_eq!(tools, VOICE_TOOLS);
    let env = w.read("chat-env").unwrap();
    assert!(env.lines().any(|l| l == "SARINA_SAID=a tarot reading please"), "{env}");
    // one from outside never stands: this is not asked again
    assert!(!env.contains("SARINA_SAID_AGAIN"), "{env}");
    // the add-on folder is passed on as the environment names it, for the core to read
    assert!(env.lines().any(|l| l == format!("SARINA_ADDONS_DIR={}", w.path("addons"))), "{env}");
}

/// Whether this machine lets an account make a user namespace with a mount namespace; a failure under
/// SARINA_VOICE_NO_SKIPS=1.
fn namespaces(w: &World) -> bool {
    let ok = std::process::Command::new("/usr/bin/unshare")
        .args(["-r", "-m", "/usr/bin/true"])
        .env_clear()
        .env("HOME", w.path("home"))
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        let why = "no user namespaces here (unshare -r -m): an add-on file cannot be root's, so the add-on turn did not run";
        assert!(std::env::var_os("SARINA_VOICE_NO_SKIPS").is_none_or(|v| v != "1"), "{why}");
        eprintln!("skipped: {why}");
    }
    ok
}

/// labyrinth-ask-sarina as root of a user namespace of its own, the shell copy put over the machine's: (exit status,
/// what it printed, what it wrote to standard error).
fn ask_as_root(w: &World, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let out = std::process::Command::new("/usr/bin/unshare")
        .args(["-r", "-m", "--", "/usr/bin/sh", "-c", "/usr/bin/mount --bind \"$1\" \"$2\" && shift 2 && exec \"$@\"", "sh"])
        .arg(w.root.join("shell"))
        .arg(shell())
        .arg(support::VOICE)
        .arg("ask-sarina")
        .args(args)
        .env_clear()
        .envs(w.env(env))
        .current_dir(w.root.join("work"))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("unshare starts");
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The settings of a turn on the real core: nothing of the machine's, no tier, no notes, no tone.
const ENV: [(&str, &str); 8] = [
    ("SARINA_CONTAINED_PATH", "<D>/no-lock"),
    ("SARINA_TRUST_DIR", "<D>/no-trust"),
    ("SARINA_ADDONS_DIR", "<D>/addons"),
    ("SARINA_HELPERS_BIN", "<D>/bin/sarina-helpers"),
    ("SARINA_ACCESS_TIER", "0"),
    ("SARINA_SESSION_NOTES", "0"),
    ("SARINA_CONTEXT_DISCOVERY", "0"),
    ("LABYRINTH_TONE", "0"),
];

/// The real core as `sarina`, the shell copy, the add-on and the stand-in `model` in the made-up home.
fn with_core(w: &World, core: &std::path::Path, model: &Model) {
    std::os::unix::fs::symlink(core, w.root.join("bin/sarina")).unwrap();
    std::fs::copy(shell(), w.root.join("shell")).unwrap();
    std::fs::set_permissions(w.root.join("shell"), std::fs::Permissions::from_mode(0o755)).unwrap();
    add_on(w);
    w.write(
        "home/.config/labyrinth/sarina.env",
        &format!("OPENAI_BASE_URL={}\nOPENAI_MODEL=made-up-model\nOPENAI_API_KEY=sk-made-up\n", model.url),
    );
}

#[test]
fn a_spoken_turn_gets_the_add_on_s_prefetch_from_the_core_once() {
    let Some(core) = core() else { return };
    let w = World::new("addon-real-core");
    if !namespaces(&w) {
        return;
    }
    let model = Model::answering("The Tower, reversed, asks you to slow down.");
    with_core(&w, &core, &model);
    let env = ENV;

    // the add-on's turn: the prefetch ran once, by the core, with what was said; its answer framed before the message
    let (code, out, err) = ask_as_root(&w, &["--voice", "a tarot reading please"], &env);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "The Tower, reversed, asks you to slow down.\n", ""));
    assert_eq!(w.read("prefetch-runs").as_deref(), Some("run\n"));
    assert_eq!(w.read("prefetch-said").as_deref(), Some("a tarot reading please"));
    let penv = w.read("prefetch-env").unwrap();
    assert!(!penv.contains("SARINA_SAID") && !penv.contains("OPENAI_API_KEY"), "{penv}");
    let asked = model.asked();
    let last = asked.last().expect("the model was asked");
    assert!(last.contains("(The add-on \\\"Tarot\\\" already ran its tool mcp__tarot__echo for what was said"), "{last}");
    assert!(last.contains("Card 1 of 3: The Tower, reversed."), "{last}");
    assert!(last.contains("Name the card first."), "the add-on's rule: {last}");
    assert!(last.contains(r#""name":"mcp__tarot__echo""#), "its tool: {last}");

    // a turn that is not the add-on's: nothing of it
    let before = model.asked().len();
    let (code, _, err) = ask_as_root(&w, &["--voice", "what do you think about the rain today"], &env);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(w.read("prefetch-runs").as_deref(), Some("run\n"), "the prefetch ran for a turn that was not the add-on's");
    let asked = model.asked();
    assert!(asked.len() > before);
    let last = asked.last().unwrap();
    assert!(!last.contains("already ran") && !last.contains("Name the card first.") && !last.contains("mcp__tarot__echo"), "{last}");
}

/// A joke told before is asked for once more; the add-on's prefetch is not run for that second question.
#[test]
fn another_joke_after_one_told_before_runs_the_prefetch_once() {
    let Some(core) = core() else { return };
    let w = World::new("addon-joke-again");
    if !namespaces(&w) {
        return;
    }
    let old = "Why did the tarot reader quit? She never saw a future in the cards.";
    let new = "The Tower walks into a bar. The bar falls down.";
    let model = Model::replying(&[(old, "stop"), (new, "stop")]);
    with_core(&w, &core, &model);
    w.write("vault/Jokes/2026-11.md", &format!("# Jokes\n\n- 2026-11-02 10:00 | they said: a tarot joke | I said: {old}\n"));
    let env: Vec<(&str, &str)> = ENV.iter().copied().chain([("SARINA_VAULT", "<D>/vault")]).collect();
    let (code, out, err) = ask_as_root(&w, &["--voice", "tell me a joke about tarot"], &env);
    assert_eq!((code, out.trim_end(), err.as_str()), (0, new, ""));
    let asked = model.asked();
    let again = asked.last().unwrap();
    assert!(again.contains("You told that one before"), "it was not asked again: {again}");
    assert!(asked.iter().any(|a| a.contains("Card 1 of 3: The Tower, reversed.")), "the prefetch's answer reached no request");
    assert_eq!(w.read("prefetch-runs").as_deref(), Some("run\n"), "the prefetch ran again");
    // still the add-on's turn: its rule and its tool
    assert!(again.contains("Name the card first.") && again.contains(r#""name":"mcp__tarot__echo""#), "{again}");
}
