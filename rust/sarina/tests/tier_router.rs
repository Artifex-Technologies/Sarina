//! The tier router against stand-ins: what the claude CLI is run with, a hand-off that never started, the health check of
//! the CLI, the fallback models of the first tier only, and Heimdall's grants checked against the turn's session. The
//! servers are scripted stand-ins on loopback ports the kernel picks, `claude` is a shell script in a made-up folder, and
//! the grants file is a made-up file of the test's own: nothing here reads /etc/heimdall or reaches a real Heimdall.

mod common;

use common::Step;
use sarina::config::ModelConfig;
use sarina::goany::Any;
use sarina::goctx::Ctx;
use sarina::gotime::Time;
use sarina::heimdall::{load_grants_at, Grants};
use sarina::llm::client::Error;
use sarina::llm::openai::Request;
use sarina::llm::types::Message;
use sarina::tiers::config::{parse, parse_allow, AllowData, Tier, CLASS_NO_CAPTURES, CLASS_NO_SECRETS};
use sarina::tiers::router::{Options, Router};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A folder of the test's own under the build's temporary folder, emptied first.
fn scratch(name: &str) -> String {
    let dir = format!("{}/tier-router-{name}-{}", env!("CARGO_TARGET_TMPDIR"), std::process::id());
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A loopback address nothing listens on (held for the whole run: `common::dead_address`).
fn dead() -> String {
    common::dead_address()
}

/// The dead address stays dead: a connection to it is refused, and its port cannot be bound by anything else.
#[test]
fn the_dead_address_is_refused_and_held() {
    let a = dead();
    assert_eq!(dead(), a, "one address for the whole run");
    let e = std::net::TcpStream::connect(&a).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused, "{e}");
    let e = std::net::TcpListener::bind(&a).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse, "{e}");
}

fn answer(status: &str, body: &str) -> Vec<Step> {
    vec![Step::Send(
        format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes(),
    )]
}

fn said(text: &str) -> Vec<Step> {
    answer("200 OK", &format!(r#"{{"choices":[{{"message":{{"content":"{text}"}},"finish_reason":"stop"}}]}}"#))
}

fn ask(text: &str) -> Request {
    Request { messages: vec![Message { role: "user".into(), content: text.into(), ..Message::default() }], ..Request::default() }
}

/// The requests a stand-in got that carried a conversation, each as its model's name.
fn models_asked(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    common::settle(seen)
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| {
            let body: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
            body["model"].as_str().unwrap().to_string()
        })
        .collect()
}

fn failure(r: Result<sarina::llm::types::Turn, Error>) -> String {
    r.expect_err("a failure").text().to_string()
}

/// A router over `doc` with the gate off (no test here may read the machine's grants file) and a clock of the test's.
fn router(doc: &str, base: ModelConfig, clock: &Rc<Cell<i64>>, more: impl FnOnce(&mut Options)) -> Router {
    let clock = clock.clone();
    let mut opt = Options {
        config: parse(doc.as_bytes()).unwrap(),
        base,
        grants: Some(Box::new(Grants::default)),
        now: Some(Box::new(move || Time::from_unix(clock.get(), 0))),
        health_timeout: Duration::from_secs(2),
        ..Options::default()
    };
    more(&mut opt);
    Router::new(opt).unwrap()
}

fn base(base_url: &str) -> ModelConfig {
    ModelConfig {
        model: "local-model".into(),
        base_url: base_url.into(),
        api_key: "made-up-local-key".into(),
        timeout_seconds: 5.0,
        ..ModelConfig::default()
    }
}

fn clock() -> Rc<Cell<i64>> {
    Rc::new(Cell::new(1_800_000_000))
}

// ---- the claude CLI ---------------------------------------------------------------------------------------------------

/// A stand-in `claude`: `--version` answers like the CLI (and is counted); a hand-off records its arguments, the NAMES of
/// its environment and its folder, then does what the file `mode` beside it says.
const CLAUDE_STAND_IN: &str = r#"#!/bin/sh
here=${0%/*}
mode=$(cat "$here/mode" 2>/dev/null)
if [ "$1" = "--version" ]; then
  echo x >> "$here/version-calls"
  if [ "$mode" = "broken" ]; then echo "claude: cannot execute: required file not found" >&2; exit 126; fi
  echo "9.9.9 (stand-in)"; exit 0
fi
cat > "$here/task"
n=$(cat "$here/runs" 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > "$here/runs"
printf '%s\n' "$@" > "$here/args"
env | sed 's/=.*//' | sort > "$here/env-names"
pwd > "$here/cwd"
case "$mode" in
  badflag) echo "error: unknown option '--safe-mode'" >&2; exit 1;;
  nologin) printf '{"type":"result","subtype":"success","is_error":true,"num_turns":0,"result":"Not logged in \302\267 Please run /login","session_id":"s0","total_cost_usd":0}'; exit 1;;
  failed) printf '{"type":"result","is_error":true,"num_turns":3,"result":"I could not finish","session_id":"s1","total_cost_usd":0.5}';;
  *) printf '{"type":"result","is_error":false,"num_turns":2,"result":"done by the stand-in","session_id":"s2","total_cost_usd":0.25}';;
esac
"#;

struct StandIn {
    dir: String,
    path: String,
}

impl StandIn {
    fn new(name: &str) -> StandIn {
        let dir = scratch(name);
        let path = format!("{dir}/claude");
        std::fs::write(&path, CLAUDE_STAND_IN).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        StandIn { dir, path }
    }

    fn mode(&self, m: &str) {
        std::fs::write(format!("{}/mode", self.dir), m).unwrap();
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(format!("{}/{file}", self.dir)).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn runs(&self) -> usize {
        self.lines("runs").first().and_then(|n| n.parse().ok()).unwrap_or(0)
    }

    /// The environment a hand-off is filtered from: a login's folders, and credentials of every kind.
    fn environ(&self) -> Vec<String> {
        [
            "HOME=/made-up/home",
            "CLAUDE_CONFIG_DIR=/made-up/home/.claude",
            "PATH=/usr/bin:/bin",
            "LANG=C",
            "ANTHROPIC_API_KEY=sk-ant-made-up-0123456789",
            "ANTHROPIC_AUTH_TOKEN=made-up-token-0123456789",
            "CLAUDE_CODE_OAUTH_TOKEN=made-up-oauth-0123456789",
            "OPENAI_API_KEY=made-up-openai-0123456789",
            "MY_TIER_KEY=made-up-tier-key-0123456789",
            "HOLDS_THE_LOCAL_KEY=made-up-local-key",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    fn doc(&self, more: &str) -> String {
        format!(
            r#"{{"tiers":[{{"name":"local","base_url":"http://{}/v1"}},{{"name":"cli","kind":"claude_cli","cli_path":"{}"{more}}}]}}"#,
            dead(),
            self.path
        )
    }
}

#[test]
fn the_claude_cli_gets_arguments_it_lists_and_its_own_login() {
    let cli = StandIn::new("args");
    let work = scratch("args-work");
    let doc =
        cli.doc(r#","add_dirs":["/made-up/extra"],"accept_edits":true,"extra_cli_args":["--model","made-up"],"api_key_env":"MY_TIER_KEY""#);
    let clock = clock();
    let r = router(&doc, base(""), &clock, |o| {
        o.workdir.clone_from(&work);
        o.environ = Some(cli.environ());
    });
    r.begin_turn("s", None);
    let t = r.complete(&Ctx::background(), &ask("refactor the parser"), None).expect("the hand-off");
    assert_eq!(t.content, "done by the stand-in");

    let args = cli.lines("args");
    assert_eq!(args[0], "-p");
    assert!(cli.lines("task")[0].starts_with("A local coding agent was working on the task below"), "{:?}", cli.lines("task"));
    let flags: Vec<&str> = args.iter().skip_while(|a| *a != "--output-format").map(String::as_str).collect();
    assert_eq!(
        flags,
        ["--output-format", "json", "--safe-mode", "--add-dir", "/made-up/extra", "--permission-mode", "acceptEdits", "--model", "made-up"]
    );
    // neither the flag the CLI does not have nor the mode that reads no login
    assert!(!args.iter().any(|a| a == "--cwd" || a == "--bare"), "{args:?}");
    // the folder is the child's own, not an argument
    assert_eq!(cli.lines("cwd"), [std::fs::canonicalize(&work).unwrap().to_string_lossy().into_owned()]);
    // the login's folders pass; no credential of any kind does, nor a variable that holds one
    let names = cli.lines("env-names");
    for keep in ["HOME", "CLAUDE_CONFIG_DIR", "PATH", "LANG"] {
        assert!(names.iter().any(|n| n == keep), "{keep} is missing from {names:?}");
    }
    for secret in
        ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY", "MY_TIER_KEY", "HOLDS_THE_LOCAL_KEY"]
    {
        assert!(!names.iter().any(|n| n == secret), "{secret} reached the CLI: {names:?}");
    }
}

#[test]
fn the_built_arguments_are_pinned() {
    let t = Tier::default();
    assert_eq!(t.command(), ["-p", "--output-format", "json", "--safe-mode"]);
    let t = Tier {
        extra_dirs: Some(vec!["/a".into(), "b c".into()]),
        accept_edits: true,
        extra_args: Some(vec!["--model".into(), "x".into()]),
        ..Tier::default()
    };
    assert_eq!(
        t.command(),
        [
            "-p",
            "--output-format",
            "json",
            "--safe-mode",
            "--add-dir",
            "/a",
            "--add-dir",
            "b c",
            "--permission-mode",
            "acceptEdits",
            "--model",
            "x"
        ]
    );
}

/// Reads the installed CLI's own help (nothing else: no session, no prompt) and checks that it lists every flag a
/// hand-off is built with. Runs only when asked for (`SARINA_CLAUDE_HELP=1`) and when `claude` is installed, with a home
/// and a settings folder of the test's own.
#[test]
fn the_installed_cli_lists_every_flag_of_a_hand_off() {
    if std::env::var("SARINA_CLAUDE_HELP").as_deref() != Ok("1") {
        return;
    }
    let home = scratch("help-home");
    let out = std::process::Command::new("claude")
        .arg("--help")
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", format!("{home}/.claude"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
        .output();
    let Ok(out) = out else { return };
    let help = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success() && help.contains("Usage: claude"), "claude --help did not print its help");
    // a flag is listed at the start of a line, alone or after its short form, followed by a space or a comma
    let listed = |flag: &str| help.lines().any(|l| l.trim_start().split([' ', ',']).filter(|w| !w.is_empty()).take(2).any(|w| w == flag));
    let t = Tier { extra_dirs: Some(vec!["/a".into()]), accept_edits: true, ..Tier::default() };
    for flag in t.command().iter().filter(|a| a.starts_with('-')) {
        assert!(listed(flag), "claude --help does not list {flag}");
    }
    assert!(!listed("--no-such-flag-of-sarina"), "the check finds flags the help does not list");
    assert!(help.contains("acceptEdits"), "claude --help does not list the acceptEdits permission mode");
}

#[test]
fn a_hand_off_that_never_started_is_not_counted_and_says_why() {
    let cli = StandIn::new("unstarted");
    let clock = clock();
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let r = router(&cli.doc(""), base(""), &clock, |o| o.environ = Some(cli.environ()));
    let begin = |r: &Router| {
        let ev = events.clone();
        r.begin_turn(
            "s",
            Some(Box::new(move |e| {
                if let Some(Any::String(l)) = e.get("line") {
                    ev.borrow_mut().push(l.clone());
                }
            })),
        );
    };

    // the CLI refuses an argument: the failure carries its words
    cli.mode("badflag");
    begin(&r);
    let e = failure(r.complete(&Ctx::background(), &ask("one"), None));
    assert_eq!(e, "claude CLI exited 1 or returned no parseable JSON output: error: unknown option '--safe-mode'");
    assert_eq!(cli.runs(), 1);
    // until the next health check the tier is down for that reason, and the CLI is not run again
    begin(&r);
    let e = failure(r.complete(&Ctx::background(), &ask("two"), None));
    assert!(e.contains("cli: claude CLI exited 1 or returned no parseable JSON output: error: unknown option '--safe-mode'"), "{e}");
    assert!(e.ends_with("Nothing was sent to any tier."), "{e}");
    assert_eq!(cli.runs(), 1);

    // not signed in: the same, with the CLI's own answer
    clock.set(clock.get() + 60);
    cli.mode("nologin");
    begin(&r);
    let e = failure(r.complete(&Ctx::background(), &ask("three"), None));
    assert_eq!(e, "claude CLI reported is_error=true: Not logged in \u{b7} Please run /login");
    assert_eq!(cli.runs(), 2);

    // neither spent the one hand-off this session has: once the CLI works, it takes the task
    clock.set(clock.get() + 60);
    cli.mode("ok");
    begin(&r);
    let t = r.complete(&Ctx::background(), &ask("four"), None).expect("the first hand-off that started");
    assert_eq!(t.content, "done by the stand-in");
    assert_eq!(cli.runs(), 3);
    // and that one counts: a second hand-off is refused
    begin(&r);
    let e = failure(r.complete(&Ctx::background(), &ask("five"), None));
    assert!(e.contains("cli: escalation cap reached (1 hand-off(s) this session)"), "{e}");
    assert_eq!(cli.runs(), 3);
    let shown = events.borrow().join("\n");
    assert!(
        shown.contains("the claude CLI hand-off failed: claude CLI exited 1 or returned no parseable JSON output: error: unknown option"),
        "{shown}"
    );
}

/// One argument of a program holds at most 128 KiB, and the process list shows it: the task goes in on standard input.
#[test]
fn a_long_task_reaches_the_cli_whole_and_not_as_an_argument() {
    let cli = StandIn::new("long");
    let r = router(&cli.doc(""), base(""), &clock(), |o| o.environ = Some(cli.environ()));
    r.begin_turn("s", None);
    let task = "refactor the parser, all of it. ".repeat(10_000);
    let t = r.complete(&Ctx::background(), &ask(&task), None).expect("the hand-off");
    assert_eq!(t.content, "done by the stand-in");
    assert_eq!(cli.lines("args"), ["-p", "--output-format", "json", "--safe-mode"]);
    let got = std::fs::read_to_string(format!("{}/task", cli.dir)).unwrap();
    assert!(got.contains(task.trim_end()), "{} bytes arrived", got.len());
}

#[test]
fn a_hand_off_that_would_not_be_made_runs_no_health_check() {
    let clock = clock();
    // its triggers do not hold the one there is
    let cli = StandIn::new("no-trigger");
    let r = router(&cli.doc(r#","trigger_stop_reasons":["resource_exhausted"]"#), base(""), &clock, |o| o.environ = Some(cli.environ()));
    r.begin_turn("s", None);
    let e = failure(r.complete(&Ctx::background(), &ask("one"), None));
    assert!(e.contains("cli: backend_error is not one of its escalation triggers"), "{e}");
    assert_eq!(cli.lines("version-calls").len(), 0, "the CLI was run");
    // its hand-offs are used up; a new conversation is no way round that
    let cli = StandIn::new("capped");
    let r = router(&cli.doc(r#","max_escalations":1"#), base(""), &clock, |o| o.environ = Some(cli.environ()));
    r.begin_turn("s", None);
    r.complete(&Ctx::background(), &ask("one"), None).expect("the hand-off");
    assert_eq!(cli.lines("version-calls").len(), 1);
    clock.set(clock.get() + 60);
    for session in ["s", "another"] {
        r.begin_turn(session, None);
        let e = failure(r.complete(&Ctx::background(), &ask("two"), None));
        assert!(e.contains("cli: escalation cap reached"), "{e}");
    }
    assert_eq!((cli.lines("version-calls").len(), cli.runs()), (1, 1));
}

#[test]
fn what_the_operator_allowed_counts_in_that_conversation_only() {
    let cli = StandIn::new("allowed");
    let clock = clock();
    let asked: Rc<Cell<usize>> = Rc::default();
    let say: Rc<Cell<bool>> = Rc::new(Cell::new(true));
    let r = router(&cli.doc(r#","auto":false,"max_escalations":9"#), base(""), &clock, |o| {
        o.environ = Some(cli.environ());
        let (asked, say) = (asked.clone(), say.clone());
        o.confirm = Some(Box::new(move |_: &str| {
            asked.set(asked.get() + 1);
            say.get()
        }));
    });
    let turn = |session: &str| {
        r.begin_turn(session, None);
        r.complete(&Ctx::background(), &ask("go on"), None).is_ok()
    };
    // yes, once for the conversation
    assert!(turn("one") && turn("one"));
    assert_eq!(asked.get(), 1);
    // another conversation is asked about anew, and a no is about that one only
    say.set(false);
    assert!(!turn("two") && !turn("two"));
    assert_eq!(asked.get(), 2);
    say.set(true);
    assert!(turn("three"));
    assert_eq!(asked.get(), 3);
    // /tier up before a conversation's first turn is the consent for it
    say.set(false);
    r.request_down();
    r.request_up().unwrap();
    assert!(turn("four"));
    assert_eq!(asked.get(), 3);
}

#[test]
fn a_hand_off_that_ran_and_failed_is_counted() {
    let cli = StandIn::new("failed");
    let clock = clock();
    let r = router(&cli.doc(""), base(""), &clock, |o| o.environ = Some(cli.environ()));
    cli.mode("failed");
    r.begin_turn("s", None);
    assert_eq!(failure(r.complete(&Ctx::background(), &ask("one"), None)), "claude CLI reported is_error=true");
    r.begin_turn("s", None);
    let e = failure(r.complete(&Ctx::background(), &ask("two"), None));
    assert!(e.contains("cli: escalation cap reached (1 hand-off(s) this session)"), "{e}");
    assert_eq!(cli.runs(), 1);
}

#[test]
fn a_cli_that_does_not_run_is_not_healthy() {
    let cli = StandIn::new("broken");
    let clock = clock();
    let r = router(&cli.doc(""), base(""), &clock, |o| o.environ = Some(cli.environ()));
    cli.mode("broken");
    let why = format!("claude CLI \"{}\" does not run: claude: cannot execute: required file not found", cli.path);
    let st = r.status(&Ctx::background());
    assert_eq!((st[1].cli_found, st[1].healthy, st[1].why.as_str()), (true, false, why.as_str()));
    r.begin_turn("s", None);
    let e = failure(r.complete(&Ctx::background(), &ask("one"), None));
    assert!(e.contains(&format!("cli: {why}")) && e.ends_with("Nothing was sent to any tier."), "{e}");
    // the health check ran it; no hand-off did
    assert!(!cli.lines("version-calls").is_empty());
    assert_eq!(cli.runs(), 0);
    // one that runs is healthy
    cli.mode("ok");
    let st = r.status(&Ctx::background());
    assert_eq!((st[1].healthy, st[1].why.as_str()), (true, ""));
}

// ---- data classes -----------------------------------------------------------------------------------------------------

#[test]
fn an_unknown_data_class_refuses_the_configuration() {
    let doc = |allow: &str, kind: &str| {
        format!(r#"{{"tiers":[{{"name":"local"}},{{"name":"up","base_url":"http://x/v1"{kind},"allow_data":{allow}}}]}}"#)
    };
    let claude = r#","kind":"claude","model":"m","api_key_env":"K""#;
    // hyphens for underscores: before, both restrictions were dropped and the tier read "(nothing restricted)"
    for kind in ["", claude] {
        assert_eq!(
            parse(doc(r#"["no-secrets","no-captures"]"#, kind).as_bytes()),
            Err(r#"tier "up": unknown allow_data class "no-secrets""#.into())
        );
        assert_eq!(
            parse(doc(r#"["no_secrets","no-captures"]"#, kind).as_bytes()),
            Err(r#"tier "up": unknown allow_data class "no-captures""#.into())
        );
        // "all" beside a word that is no class does not make the tier unrestricted, wherever it stands
        assert_eq!(parse(doc(r#"["all","bogus"]"#, kind).as_bytes()), Err(r#"tier "up": unknown allow_data class "bogus""#.into()));
        assert_eq!(parse(doc(r#"["bogus","all"]"#, kind).as_bytes()), Err(r#"tier "up": unknown allow_data class "bogus""#.into()));
        assert_eq!(parse(doc(r#"[null]"#, kind).as_bytes()), Err(r#"tier "up": unknown allow_data class """#.into()));
        assert_eq!(parse(doc(r#"[" "]"#, kind).as_bytes()), Err(r#"tier "up": unknown allow_data class """#.into()));
    }
    // what stays: the classes in any case, the explicit empty list, "all", and the default for null or no key
    let allow = |allow: &str, kind: &str| parse(doc(allow, kind).as_bytes()).unwrap().tiers[1].allow_data.clone();
    assert_eq!(allow(r#"[" No_Captures","no_secrets"]"#, ""), AllowData::of(&[CLASS_NO_CAPTURES, CLASS_NO_SECRETS]));
    assert_eq!(allow("[]", claude).string(), "(nothing restricted)");
    assert_eq!(allow(r#"["all"]"#, claude), AllowData::all());
    assert_eq!(allow(r#""all""#, claude), AllowData::all());
    assert_eq!(allow("null", ""), AllowData::of(&[CLASS_NO_SECRETS]));
    assert_eq!(allow("null", claude), AllowData::of(&[CLASS_NO_SECRETS, CLASS_NO_CAPTURES]));
    let none = r#"{"tiers":[{"name":"local"},{"name":"up","kind":"claude","model":"m","api_key_env":"K"}]}"#;
    assert_eq!(parse(none.as_bytes()).unwrap().tiers[1].allow_data, AllowData::of(&[CLASS_NO_SECRETS, CLASS_NO_CAPTURES]));
    let def = AllowData::of(&[CLASS_NO_SECRETS]);
    assert_eq!(parse_allow(&Any::Null, &def), Ok(def.clone()));

    // a file with such a word is not used at all: the one local tier, and the error names the word
    let home = scratch("allow-home");
    std::fs::create_dir_all(format!("{home}/.sarina")).unwrap();
    std::fs::write(format!("{home}/.sarina/tiers.json"), doc(r#"["no-secrets"]"#, claude)).unwrap();
    let (cfg, err) = sarina::tiers::config::load(&home, None);
    assert_eq!(cfg, sarina::tiers::config::default());
    assert!(err.unwrap().ends_with(r#"tiers.json: tier "up": unknown allow_data class "no-secrets""#));

    // the council reads its members' allow_data the same way
    let council = |allow: &str| {
        format!(r#"{{"members":[{{"name":"far","base_url":"https://made-up.example/v1","model":"m","allow_data":{allow}}}]}}"#)
    };
    assert_eq!(
        sarina::council::parse(council(r#"["no-secrets"]"#).as_bytes()).map(|_| ()),
        Err(r#"member "far": unknown allow_data class "no-secrets""#.into())
    );
    let ok = sarina::council::parse(council(r#"["no_secrets"]"#).as_bytes()).unwrap();
    assert!(ok.members[0].allow_data.has(CLASS_NO_SECRETS));
}

// ---- fallback models --------------------------------------------------------------------------------------------------

fn with_fallbacks(base_url: &str, timeout: f64) -> ModelConfig {
    ModelConfig { fallbacks: vec!["a".into(), "b".into()], timeout_seconds: timeout, ..base(base_url) }
}

#[test]
fn a_higher_tier_does_not_try_the_first_tiers_fallback_models() {
    // the health check, then one conversation request answered 404; whatever came after would be answered too
    let big = common::raw_seq(vec![answer("200 OK", "{}"), answer("404 Not Found", "no such model"), said("from a"), said("from b")], None);
    let doc = format!(r#"{{"tiers":[{{"name":"local"}},{{"name":"big","base_url":"http://{}/v1","model":"big-model"}}]}}"#, big.addr);
    let clock = clock();
    let r = router(&doc, with_fallbacks(&format!("http://{}/v1", dead()), 5.0), &clock, |_| {});
    r.begin_turn("s", None);
    let e = failure(r.complete(&Ctx::background(), &ask("hi"), None));
    assert_eq!(e, "backend returned HTTP 404: no such model");
    assert_eq!(models_asked(&big.seen), ["big-model"]);
}

#[test]
fn a_higher_tier_that_hangs_is_asked_twice_not_six_times() {
    let hold = || vec![Step::Hold];
    let big = common::raw_seq(vec![answer("200 OK", "{}"), hold(), hold(), hold(), hold(), hold(), hold()], None);
    let doc = format!(r#"{{"tiers":[{{"name":"local"}},{{"name":"big","base_url":"http://{}/v1","model":"big-model"}}]}}"#, big.addr);
    let clock = clock();
    let r = router(&doc, with_fallbacks(&format!("http://{}/v1", dead()), 0.3), &clock, |_| {});
    r.begin_turn("s", None);
    let start = Instant::now();
    let e = failure(r.complete(&Ctx::background(), &ask("hi"), None));
    assert!(e.contains("big: repeated timeouts"), "{e}");
    // the router's one repeat of the tier's own model; before, each of the two tries also walked "a" and "b"
    assert_eq!(models_asked(&big.seen), ["big-model", "big-model"]);
    assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
}

#[test]
fn the_first_tier_on_the_base_server_still_walks_the_fallback_models() {
    // no injected transport: the first tier's client is built from the base settings
    let srv =
        common::raw_seq(vec![answer("200 OK", "{}"), answer("404 Not Found", "no"), answer("404 Not Found", "no"), said("from b")], None);
    let url = format!("http://{}/v1", srv.addr);
    let doc = format!(r#"{{"tiers":[{{"name":"local"}},{{"name":"up","base_url":"http://{}/v1"}}]}}"#, dead());
    let clock = clock();
    let r = router(&doc, with_fallbacks(&url, 5.0), &clock, |_| {});
    r.begin_turn("s", None);
    let t = r.complete(&Ctx::background(), &ask("hi"), None).expect("the second fallback model");
    assert_eq!((t.content.as_str(), t.model.as_str()), ("from b", "b"));
    assert_eq!(models_asked(&srv.seen), ["local-model", "a", "b"]);

    // a first tier that names one of them as its own model does not ask it twice
    let srv = common::raw_seq(vec![answer("200 OK", "{}"), answer("404 Not Found", "no"), said("from b")], None);
    let url = format!("http://{}/v1", srv.addr);
    let doc =
        format!(r#"{{"tiers":[{{"name":"local","model":"a","base_url":"{url}"}},{{"name":"up","base_url":"http://{}/v1"}}]}}"#, dead());
    let r = router(&doc, with_fallbacks(&url, 5.0), &clock, |_| {});
    r.begin_turn("s", None);
    let t = r.complete(&Ctx::background(), &ask("hi"), None).expect("the fallback model");
    assert_eq!(t.model, "b");
    assert_eq!(models_asked(&srv.seen), ["a", "b"]);

    // a first tier on another server than the base's has no fallback models
    let srv = common::raw_seq(vec![answer("200 OK", "{}"), answer("404 Not Found", "no"), said("from a")], None);
    let doc = format!(
        r#"{{"tiers":[{{"name":"local","base_url":"http://{}/v1"}},{{"name":"up","base_url":"http://{}/v1"}}]}}"#,
        srv.addr,
        dead()
    );
    let r = router(&doc, with_fallbacks(&format!("http://{}/v1", dead()), 5.0), &clock, |_| {});
    r.begin_turn("s", None);
    assert_eq!(failure(r.complete(&Ctx::background(), &ask("hi"), None)), "backend returned HTTP 404: no");
    assert_eq!(models_asked(&srv.seen), ["local-model"]);
}

// ---- Heimdall's grants ------------------------------------------------------------------------------------------------

/// The gate's answer from a made-up grants file of the test's own (this account's, as the real one is root's).
fn grants(dir: &str, escalations: &str) -> Grants {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = format!("{dir}/grants.json");
    std::fs::write(&p, format!(r#"{{"access_tier":0,"escalations":[{escalations}]}}"#)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    // SAFETY: getuid(2) has no preconditions.
    let uid = unsafe { libc::getuid() };
    let g = load_grants_at(p.as_bytes(), uid);
    assert!(g.on && g.problem.is_empty(), "{}", g.problem);
    g
}

#[test]
fn a_session_id_matches_an_approval_whole_or_not_at_all() {
    let dir = scratch("grants-words");
    let now = Time::from_unix(1_800_000_000, 0);
    let approval = |n: usize, session: &str| {
        let session = serde_json::to_string(session).unwrap();
        grants(&format!("{dir}/{n}"), &format!(r#"{{"tier":"far","session_id":{session},"until":"2033-01-01T00:00:00Z"}}"#))
    };
    let g = approval(0, "session-a");
    assert!(g.escalation_allowed("far", "session-a", &now));
    // no session, a pattern, another case, a longer or shorter word, blanks, a path, a look-alike: none is that session
    for other in [
        "",
        "*",
        "?",
        "session-*",
        "session-a*",
        ".*",
        "%",
        "session-",
        "session",
        "session-aa",
        "session-a2",
        "xsession-a",
        "SESSION-A",
        "Session-a",
        " session-a",
        "session-a ",
        "session-a\n",
        "session-a\0",
        "session-a\0x",
        "./session-a",
        "x/../session-a",
        "session\u{2010}a",
        "\u{feff}session-a",
        "session-b",
    ] {
        assert!(!g.escalation_allowed("far", other, &now), "{other:?} was taken for session-a");
        assert!(!g.escalation_allowed("fa", "session-a", &now) && !g.escalation_allowed("far ", "session-a", &now));
    }
    // an approval whose session is itself an odd word is good for that word only, never as a pattern
    for (n, odd) in ["*", "session-*", ".*", " ", "%"].into_iter().enumerate() {
        let g = approval(n + 1, odd);
        assert!(g.escalation_allowed("far", odd, &now), "{odd:?}");
        for other in ["", "session-a", "session-b", "x", "**", "a"] {
            assert!(!g.escalation_allowed("far", other, &now), "the approval for {odd:?} was good for {other:?}");
        }
    }
}

const CLAUDE_OK: &str = r#"{"type":"message","content":[{"type":"text","text":"from the far tier"}],"stop_reason":"end_turn"}"#;

#[test]
fn an_approval_for_one_session_counts_in_that_session_only() {
    common::alone::alone!();
    // the one test here that lets a grant request be filed: with a stand-in Heimdall, never the real one
    let approve = || answer("200 OK", r#"{"id":"cd34","approve":"sudo heimdalld grant approve cd34"}"#);
    let heimdall = common::raw_seq((0..8).map(|_| approve()).collect(), None);
    std::env::set_var("HEIMDALL_REVIEW_URL", format!("http://{}/v1/review", heimdall.addr));
    let dir = scratch("grants");
    let clock = clock();
    let far_doc = |addr: &str| {
        format!(
            r#"{{"tiers":[{{"name":"local","base_url":"http://{}/v1"}},{{"name":"far","kind":"claude","base_url":"http://{addr}","model":"made-up-claude","api_key_env":"FAR_KEY"}}]}}"#,
            dead()
        )
    };
    // a far tier that answers its health check and then every conversation it is sent
    let far = || common::raw_seq((0..6).map(|n| if n == 0 { answer("200 OK", "{}") } else { answer("200 OK", CLAUDE_OK) }).collect(), None);
    let build = |addr: &str, g: &Grants| {
        let g = g.clone();
        router(&far_doc(addr), base(""), &clock, |o| {
            o.grants = Some(Box::new(move || g.clone()));
            o.getenv = Box::new(|k| if k == "FAR_KEY" { "sk-ant-made-up-far-key-0123456789".into() } else { String::new() });
        })
    };
    // only what this test is about is counted: another test's request may reach a stand-in's port (SAR-177)
    let to = |r: &Value, method: &str, uri: &str| r["method"] == method && r["uri"] == uri;
    let sent = |srv: &common::SeqServer| common::settle(&srv.seen).iter().filter(|r| to(r, "POST", "/v1/messages")).count();
    let requests = || -> Vec<Value> {
        common::settle(&heimdall.seen)
            .iter()
            .filter(|r| to(r, "POST", "/v1/requests"))
            .map(|r| serde_json::from_str(r["body"].as_str().unwrap()).unwrap())
            .collect()
    };
    let later = "2033-01-01T00:00:00Z";
    let for_a = grants(&format!("{dir}/a"), &format!(r#"{{"tier":"far","session_id":"session-a","until":"{later}"}}"#));
    // a stray connection, as another test's request to an address its port had before (SAR-177): not a grant request
    {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(&heimdall.addr).unwrap();
        c.write_all(b"GET /v1/models HTTP/1.1\r\nHost: stray\r\n\r\n").unwrap();
        let _ = c.read_to_end(&mut Vec::new());
    }

    // the session the owner approved: the far tier is used (before, an approval that named a session matched none)
    let srv = far();
    let r = build(&srv.addr, &for_a);
    r.begin_turn("session-a", None);
    let t = r.complete(&Ctx::background(), &ask("hi"), None).expect("the approved session");
    assert_eq!(t.content, "from the far tier");
    assert_eq!(sent(&srv), 1);
    assert!(requests().is_empty(), "an approved hand-off filed a request");

    // another session, on the same router: refused, nothing sent, and the request names that session
    r.begin_turn("session-b", None);
    let e = failure(r.complete(&Ctx::background(), &ask("hi"), None));
    assert!(e.contains("far: needs the owner's approval in Heimdall: sudo heimdalld grant approve cd34"), "{e}");
    assert_eq!(sent(&srv), 1);
    let filed = requests();
    assert_eq!(filed.len(), 1);
    assert_eq!(
        (filed[0]["kind"].as_str(), filed[0]["detail"].as_str(), filed[0]["session_id"].as_str()),
        (Some("escalation"), Some("far"), Some("session-b"))
    );
    // asked once a session, and back in the approved session the tier is used again
    r.begin_turn("session-b", None);
    let e = failure(r.complete(&Ctx::background(), &ask("hi"), None));
    assert!(e.contains("far: needs the owner's approval in Heimdall (requested)"), "{e}");
    assert_eq!(requests().len(), 1);
    r.begin_turn("session-a", None);
    assert!(r.complete(&Ctx::background(), &ask("hi"), None).is_ok());
    assert_eq!(sent(&srv), 2);

    // no session known, a session whose name only starts the same, an approval that has run out, one for another tier:
    // none of them opens the tier
    let refused = |g: &Grants, session: &str| {
        let srv = far();
        let r = build(&srv.addr, g);
        r.begin_turn(session, None);
        let e = failure(r.complete(&Ctx::background(), &ask("hi"), None));
        assert!(
            e.contains("far: needs the owner's approval in Heimdall") && e.ends_with("Nothing was sent to any tier."),
            "{session:?}: {e}"
        );
        assert_eq!(sent(&srv), 0, "{session:?}");
    };
    refused(&for_a, "");
    refused(&for_a, "session-a2");
    refused(&for_a, "session-");
    refused(&grants(&format!("{dir}/old"), r#"{"tier":"far","session_id":"session-a","until":"2020-01-01T00:00:00Z"}"#), "session-a");
    refused(&grants(&format!("{dir}/other"), &format!(r#"{{"tier":"near","session_id":"session-a","until":"{later}"}}"#)), "session-a");
    refused(&grants(&format!("{dir}/none"), ""), "session-a");

    // an approval that names no session counts in any, as before
    let any = grants(&format!("{dir}/any"), &format!(r#"{{"tier":"far","until":"{later}"}}"#));
    for session in ["session-a", "session-b", ""] {
        let srv = far();
        let r = build(&srv.addr, &any);
        r.begin_turn(session, None);
        assert!(r.complete(&Ctx::background(), &ask("hi"), None).is_ok(), "{session:?}");
        assert_eq!(sent(&srv), 1);
    }
}
