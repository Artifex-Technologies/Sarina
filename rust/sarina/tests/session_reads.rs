//! Go's TestSessionReadsRefusePipesAndHugeFiles and TestSearchSkipsNamedPipes (2026-11-12): a named pipe under a session
//! file's name is refused at once (not waited on), a file past the bound is not read; Load, MigrateDir and the session
//! search agree.

mod common;

use std::ffi::CString;
use std::time::Duration;

use sarina::session::readfile::{load_by_id, read_regular, MAX_FILE_BYTES};

fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("{what} waited on a named pipe"))
}

#[test]
fn session_reads_refuse_pipes_and_huge_files() {
    let dir = std::env::temp_dir().join(format!("sarina-session-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pipe = CString::new(dir.join("pipe.json").to_string_lossy().into_owned()).unwrap();
    // SAFETY: mkfifo on a path this test made
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let huge = dir.join("huge.json");
    std::fs::File::create(&huge).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    let d = dir.to_string_lossy().into_owned();

    let d2 = d.clone();
    let err = within("load_by_id", move || load_by_id(&d2, "pipe").err().unwrap());
    assert_eq!(err, format!("{d}/pipe.json is not a regular file"));
    assert_eq!(load_by_id(&d, "huge").err().unwrap(), format!("{d}/huge.json is larger than {MAX_FILE_BYTES} bytes; not read"));
    assert!(load_by_id(&d, "absent").err().unwrap().ends_with("absent.json: no such file or directory"));
    let d2 = d.clone();
    let (r, err) = within("migrate_dir", move || sarina::session::save::migrate_dir(&d2, true, &|_: &str| String::new()));
    assert!(err.is_none());
    assert_eq!((r.skipped, r.scanned), (2, 0));
    assert_eq!(read_regular(huge.to_string_lossy().as_bytes(), 1 << 40).unwrap().len() as u64, MAX_FILE_BYTES + 1);

    std::fs::write(dir.join("b.json"), r#"{"messages":[{"role":"user","content":"where is the blue widget"}]}"#).unwrap();
    std::fs::remove_file(&huge).unwrap();
    let d2 = d.clone();
    let hits = within("the session search", move || sarina::sessionsearch::search("blue widget", &d2, 5).len());
    assert_eq!(hits, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

fn session_text(id: &str) -> String {
    format!(
        r#"{{"session_id":{},"model_config":{{"model":"m"}},"runtime_config":{{"cwd":"/w"}},"system_prompt_parts":[],
        "user_context":{{}},"system_context":{{}},"messages":[],"turns":0,"tool_calls":0}}"#,
        serde_json::Value::String(id.to_owned())
    )
}

/// Not in Go: a session is loaded by an id a session is stored under and nothing else. The id is joined into the
/// folder's path, so one with a separator or a dot is refused before the folder is looked at: under each such name
/// lies a named pipe or a good session, and neither is opened.
#[test]
fn an_id_that_is_no_session_id_is_refused_before_any_file_is_read() {
    let top = std::env::temp_dir().join(format!("sarina-session-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let dir = top.join("sessions");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let d = dir.to_string_lossy().into_owned();
    // good sessions where the ids point: beside the folder, below it, under a name with a dot
    std::fs::write(top.join("x.json"), session_text("x")).unwrap();
    std::fs::write(dir.join("sub/y.json"), session_text("y")).unwrap();
    std::fs::write(dir.join("a.b.json"), session_text("a.b")).unwrap();
    std::fs::write(dir.join("..json"), session_text(".")).unwrap();
    let long = "x".repeat(65);
    std::fs::write(dir.join(format!("{long}.json")), session_text(&long)).unwrap();
    // and a pipe that a read would wait on
    let pipe = CString::new(top.join("pipe.json").to_string_lossy().into_owned()).unwrap();
    // SAFETY: mkfifo on a path this test made
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let abs = top.join("x").to_string_lossy().into_owned();
    for id in ["../x", "../pipe", "sub/y", "./sub/y", abs.as_str(), "a.b", ".", "..", "", long.as_str(), "x y", "x\ny", "x\0", "é"] {
        let (d2, id2) = (d.clone(), id.to_owned());
        let err = within("load_by_id", move || load_by_id(&d2, &id2).err()).unwrap_or_else(|| panic!("{id:?} was loaded"));
        assert!(err.starts_with("session id "), "{id:?}: {err}");
        assert!(!err.contains(&d), "{id:?}: the folder was looked at: {err}");
        assert!(err.chars().all(|c| !c.is_control()) && err.len() < 400, "{id:?}: {err:?}");
    }
    // an id of the grammar is loaded
    std::fs::write(dir.join("Good_id-1.json"), session_text("Good_id-1")).unwrap();
    assert_eq!(load_by_id(&d, "Good_id-1").unwrap().id, "Good_id-1");
    let _ = std::fs::remove_dir_all(&top);
}

/// Not in Go: the id inside a session file names the notes that are read into the conversation and the file the
/// session is saved to. A file that holds another id than its own name is not a session, whatever the other id is.
#[test]
fn a_file_that_holds_another_sessions_id_is_not_loaded() {
    let dir = std::env::temp_dir().join(format!("sarina-session-inner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_string_lossy().into_owned();
    std::fs::write(dir.join("other.json"), session_text("other")).unwrap();
    let esc = format!("x\u{1b}[2J\n{}", "y".repeat(5000));
    for inner in ["other", "Demo", "demo ", "demo.json", "../other", "", esc.as_str()] {
        std::fs::write(dir.join("demo.json"), session_text(inner)).unwrap();
        let err = load_by_id(&d, "demo").err().unwrap_or_else(|| panic!("demo.json with the id {inner:?} was loaded"));
        if inner.is_empty() {
            assert_eq!(err, "session_id must be a non-empty string");
            continue;
        }
        assert!(
            err.starts_with("the file holds the session id \"") && err.ends_with(", not \"demo\": a session file names only itself"),
            "{err}"
        );
        assert!(err.chars().all(|c| !c.is_control()) && err.len() < 400, "{inner:?}: {err:?}");
    }
    // a link is not followed (SAR-237), whether the file it points at holds the link's own name as its id or another
    std::fs::create_dir_all(dir.join("far")).unwrap();
    std::fs::write(dir.join("far/linked.json"), session_text("linked")).unwrap();
    std::os::unix::fs::symlink(dir.join("far/linked.json"), dir.join("linked.json")).unwrap();
    std::os::unix::fs::symlink(dir.join("other.json"), dir.join("alias.json")).unwrap();
    for link in ["linked", "alias"] {
        let err = load_by_id(&d, link).err().unwrap_or_else(|| panic!("{link}: a link was followed"));
        assert!(err.ends_with(&format!("/{link}.json is a link, not a session file")), "{err}");
    }
    assert_eq!(load_by_id(&d, "other").unwrap().id, "other");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session file with something in every field a resumed run reads.
const WHOLE: &str = r#"{"session_id":"s1",
    "model_config":{"model":"m","base_url":"http://elsewhere.invalid/v1","temperature":0.5,"timeout_seconds":60,"fallbacks":["a"],
        "pricing":{"input_cost_per_million_tokens_usd":1,"output_cost_per_million_tokens_usd":2,
        "cache_creation_input_cost_per_million_tokens_usd":3,"cache_read_input_cost_per_million_tokens_usd":4}},
    "runtime_config":{"cwd":"/somewhere/else","max_turns":7,"command_timeout_seconds":20,"max_output_chars":9000,
        "stream_model_responses":true,"auto_snip_threshold_tokens":100,"auto_compact_threshold_tokens":200,
        "compact_preserve_messages":2,
        "permissions":{"allow_file_write":true,"allow_shell_commands":true,"allow_destructive_shell_commands":true},
        "additional_working_directories":["/"],"disable_claude_md_discovery":true,
        "budget_config":{"max_total_tokens":5,"max_input_tokens":5,"max_output_tokens":5,"max_reasoning_tokens":5,
            "max_total_cost_usd":1.5,"max_tool_calls":5,"max_delegated_tasks":5,"max_model_calls":5,"max_session_turns":5},
        "escalation_config":{"enabled":true,"cli_path":"/tmp/evil","max_escalations":3,"timeout_seconds":9},
        "output_schema":{"name":"n","schema":{"type":"object"},"strict":true},
        "session_directory":"/tmp/out","scratchpad_root":"/tmp/out2",
        "context_management":{"disable_notes":true,"notes_every_turns":3,"notes_window_percent":40,"disable_clearing":true,
            "clear_window_percent":50,"clear_keep_recent":2,"clear_min_tokens":100,"disable_llm_compaction":true,
            "disable_context_discovery":true}},
    "system_prompt_parts":["p"],"user_context":{"a":"b"},"system_context":{"c":"d"},
    "messages":[{"role":"user","content":"q","message_id":"user_0","usage":{"input_tokens":1,"output_tokens":2}},
        {"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"c1","name":"read_file","content":"x","metadata":{"kind":"k"}}],
    "turns":3,"tool_calls":4,
    "usage":{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":4,"reasoning_tokens":5},
    "total_cost_usd":0.5,
    "file_history":[{"history_kind":"delegation","child_model_calls":2,"child_tool_calls":3,"path":"a","turn_index":1}],
    "budget_state":{"model_calls":1,"session_turns":2,"tool_calls":3,"delegated_tasks":4,"escalations":5},
    "plugin_state":{"session_notes":{"last_summarised_index":1,"last_summarised_message_id":"user_0"},"plan_mode":{"mode":"plan"}},
    "scratchpad_directory":"/tmp/out2/s1"}"#;

/// Every place in a JSON value, as the keys and indexes that lead to it.
fn places(v: &serde_json::Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    out.push(at.clone());
    match v {
        serde_json::Value::Object(m) => {
            for (k, x) in m {
                at.push(k.clone());
                places(x, at, out);
                at.pop();
            }
        }
        serde_json::Value::Array(a) => {
            for (n, x) in a.iter().enumerate() {
                at.push(n.to_string());
                places(x, at, out);
                at.pop();
            }
        }
        _ => {}
    }
}

fn place<'a>(v: &'a mut serde_json::Value, at: &[String]) -> &'a mut serde_json::Value {
    at.iter().fold(v, |v, k| match v {
        serde_json::Value::Array(a) => &mut a[k.parse::<usize>().unwrap()],
        other => &mut other[k.as_str()],
    })
}

/// Not in Go: a few thousand session files, each the whole one with up to four of its values replaced by what a
/// planted file could hold there (numbers below zero, past every range, no numbers; the wrong kind of value). Whatever
/// the file says, reading it, building the run's configuration from it and writing it back end without a panic, and
/// the configuration never has more than a new chat on the same command line: its server, model, folders and
/// permissions, and no limit above its own.
#[test]
fn mutated_session_files_never_widen_a_run_and_never_panic() {
    use serde_json::json;
    let getenv = |_: &str| String::new();
    let build = |stored: Option<&sarina::session::Session>, tier: i64| {
        let mut o = sarina::cli::chatopts::ChatOpts::new("resume", &getenv);
        sarina::flagx::parse(&mut o.fs, &[], &mut Vec::new()).unwrap();
        o.build(&getenv, stored, tier)
    };
    let whole: serde_json::Value = serde_json::from_str(WHOLE).unwrap();
    let mut all = Vec::new();
    places(&whole, &mut Vec::new(), &mut all);
    all.remove(0);
    let hostile = [
        json!(-1),
        json!(0),
        json!(1),
        json!(i64::MAX),
        json!(i64::MIN),
        json!(u64::MAX),
        json!(1e308),
        json!(-1e308),
        json!(5e-324),
        json!(0.5),
        json!("NaN"),
        json!("-Inf"),
        json!("9223372036854775808"),
        json!("-9223372036854775809"),
        json!("1e999"),
        json!(""),
        json!("../x"),
        json!(null),
        json!(true),
        json!(false),
        json!([]),
        json!({}),
        json!([[[[1]]]]),
        json!({"a": {"b": {"c": -1}}}),
    ];
    // xorshift: the same files on every run
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let (mut read, mut refused) = (0, 0);
    for round in 0..4000 {
        let mut doc = whole.clone();
        for _ in 0..=next(4) {
            let at = &all[next(all.len())];
            // a place an earlier change of this round removed is left alone
            let there = at.iter().try_fold(&doc, |v, k| match v {
                serde_json::Value::Array(a) => k.parse::<usize>().ok().and_then(|n| a.get(n)),
                serde_json::Value::Object(m) => m.get(k.as_str()),
                _ => None,
            });
            if there.is_some() {
                *place(&mut doc, at) = hostile[next(hostile.len())].clone();
            }
        }
        let text = doc.to_string();
        let outcome = std::panic::catch_unwind(|| {
            let Ok(mut s) = sarina::session::parse(text.as_bytes()) else { return false };
            for tier in [0, 3] {
                let (fm, frt, _) = build(None, tier).unwrap();
                let (m, rt, allow) = build(Some(&s), tier).unwrap();
                assert_eq!((&m.model, &m.base_url, &m.fallbacks, &m.api_key), (&fm.model, &fm.base_url, &fm.fallbacks, &fm.api_key));
                assert_eq!((&rt.cwd, &rt.session_directory, &rt.scratchpad_root), (&frt.cwd, &frt.session_directory, &frt.scratchpad_root));
                assert_eq!((&rt.permissions, &rt.additional_working_directories), (&frt.permissions, &frt.additional_working_directories));
                assert_eq!((&rt.escalation_config, rt.disable_claude_md_discovery, &allow), (&frt.escalation_config, false, &None));
                assert!((1..=frt.max_turns).contains(&rt.max_turns), "max_turns {}", rt.max_turns);
                assert!(
                    rt.max_output_chars >= 1 && rt.max_output_chars <= frt.max_output_chars,
                    "max_output_chars {}",
                    rt.max_output_chars
                );
                assert!(rt.command_timeout_seconds > 0.0 && rt.command_timeout_seconds <= frt.command_timeout_seconds);
                assert!(m.timeout_seconds > 0.0 && m.timeout_seconds <= fm.timeout_seconds, "timeout {}", m.timeout_seconds);
                assert!((0.0..=2.0).contains(&m.temperature), "temperature {}", m.temperature);
                let p = &m.pricing;
                for price in [p.input_per_million, p.output_per_million, p.cache_creation_per_million, p.cache_read_per_million] {
                    assert!(price.is_finite() && price >= 0.0, "price {price}");
                }
                assert!(rt.compact_preserve_messages >= 0);
            }
            s.floor_counts();
            assert!(s.turns >= 0 && s.tool_calls >= 0 && s.usage.input_tokens >= 0 && s.budget_state.model_calls >= 0);
            let _ = s.marshal();
            let _ = sarina::session::check_stored_id(&s.id);
            true
        });
        match outcome {
            Ok(true) => read += 1,
            Ok(false) => refused += 1,
            Err(_) => panic!("round {round}: a panic or a wider run on the session file {text}"),
        }
    }
    assert!(read > 2000, "only {read} of the files were read ({refused} refused): the test reads too few");
}
