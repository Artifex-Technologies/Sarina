//! Go: `cli/chat.go`'s `opts`: the flags chat, resume and skill run share (`newOpts`), and `build`, which turns them,
//! the environment and a stored session into the model and runtime configuration and the tool allowlist.
//!
//! Not in Go: `resumed` and `other_server`. A session file is a transcript with preferences, never a grant: it lies in
//! the workspace, where a cloned repository can ship one and a file tool can write one. So a resumed session must never
//! get more than a new chat on the same command line gets now. What decides access (the permissions, the workspace, the
//! extra folders, where state is written, escalation) and where the conversation is sent (the server, the model) come
//! from this run: the flags given now, the environment, the access tier under Heimdall's cap. Nothing here may widen
//! what `build` answers for a new chat.

use crate::config::{default_runtime, model_from_env, ModelConfig, OutputSchema, RuntimeConfig, DEFAULT_TIMEOUT_SECONDS};
use crate::goany::Any;
use crate::goflag::FlagSet;
use crate::gojson;
use crate::gotext;
use crate::session::Session;
use crate::tiers::config::EscalationOptions;

/// The shared flags (Go's `opts` as `newOpts` makes it).
pub struct ChatOpts {
    pub fs: FlagSet,
    /// --accept-foreign-session was needed: the session being resumed belongs to another account
    pub foreign_loaded: bool,
}

impl ChatOpts {
    /// Go's `newOpts`: the flags in Go's order, with the environment's model settings as defaults.
    pub fn new(name: &'static str, getenv: &dyn Fn(&str) -> String) -> ChatOpts {
        let d = model_from_env(getenv);
        let mut f = FlagSet::new(name);
        f.string("model", &d.model, "model name (env OPENAI_MODEL)");
        f.string("base-url", &d.base_url, "OpenAI-compatible base URL (env OPENAI_BASE_URL)");
        // no default shown: the usage printed for -h or a mistyped flag would show the key (build reads OPENAI_API_KEY)
        f.string("api-key", "", "API key (env OPENAI_API_KEY); never written to session files");
        f.float("temperature", d.temperature, "sampling temperature (default: SARINA_TEMPERATURE, else 0)");
        f.float("timeout-seconds", DEFAULT_TIMEOUT_SECONDS, "per-request timeout");
        f.float("input-cost-per-million", 0.0, "USD per million input tokens");
        f.float("output-cost-per-million", 0.0, "USD per million output tokens");
        f.string("cwd", ".", "workspace directory");
        f.int("max-turns", 12, "model turns allowed per call");
        f.bool("stream", false, "stream the model's reply as it is produced");
        f.int("auto-snip-threshold", 0, "snip old bulky messages above this many tokens");
        f.int("auto-compact-threshold", 0, "compact history above this many tokens");
        f.int("compact-preserve-messages", 4, "recent messages kept verbatim when compacting");
        f.bool("allow-write", false, "permit file-writing tools");
        f.bool("allow-shell", false, "permit shell tools");
        f.bool("unsafe", false, "permit destructive shell commands");
        f.list("add-dir", "extra working directory (repeatable)");
        f.bool("disable-claude-md", false, "skip CLAUDE.md discovery");
        f.string("session-dir", "", "session directory (default <cwd>/.port_sessions/agent)");
        f.string("scratchpad-root", "", "scratchpad root (default <cwd>/.port_sessions/scratchpad)");
        f.string("system-prompt", "", "replace the default system prompt");
        f.string("append-system-prompt", "", "text added after the system prompt");
        f.string("override-system-prompt", "", "use only this as the system prompt");
        f.int("context-window", 0, "context window in tokens (env SARINA_CONTEXT_WINDOW)");
        f.string("tools", "", "comma-separated tool allowlist");
        f.bool("no-tools", false, "offer the model no tools at all");
        f.int("max-total-tokens", 0, "stop above this many total tokens");
        f.int("max-input-tokens", 0, "input token limit");
        f.int("max-output-tokens", 0, "output token limit (also sent as max_tokens)");
        f.int("max-tool-calls", 0, "stop above this many tool calls");
        f.int("max-model-calls", 0, "stop above this many model calls");
        f.int("max-session-turns", 0, "stop above this many turns in the whole session");
        f.float("max-cost-usd", 0.0, "stop above this estimated cost");
        f.string("response-schema-file", "", "JSON schema file for structured output");
        f.string("response-schema-name", "response", "name of the response schema");
        f.bool("response-schema-strict", false, "ask for strict schema adherence");
        f.bool("interactive", false, "hold a conversation even if a prompt is given");
        f.bool(
            "trust-workspace-skills",
            false,
            "also load skills from <cwd>/.sarina/skills (off by default: a repository must not inject prompts)",
        );
        f.bool("trust-workspace-mcp", false, "also load MCP server definitions from files in <cwd> (off by default: they start programs)");
        f.bool("no-session-notes", false, "do not keep running session notes (env SARINA_SESSION_NOTES=0)");
        f.int("notes-every", 0, "refresh session notes every N tool-using turns (default 6; env SARINA_NOTES_EVERY)");
        f.bool(
            "accept-foreign-session",
            false,
            "resume: allow a session file that belongs to another account (its history is then whatever that account wrote)",
        );
        f.bool("no-auto-memory-review", false, "do not review the session for memory proposals when an interactive conversation ends");
        f.bool(
            "no-clear-tool-outputs",
            false,
            "do not clear old bulky tool outputs as the context fills (env SARINA_CLEAR_TOOL_OUTPUTS=0)",
        );
        f.bool(
            "no-llm-compaction",
            false,
            "compact with the heuristic digest only, never a summarising model call (env SARINA_LLM_COMPACTION=0)",
        );
        f.bool("no-context-discovery", false, "do not ask the backend for its context window (env SARINA_CONTEXT_DISCOVERY=0)");
        super::tiercmd::register_escalation(&mut f);
        ChatOpts { fs: f, foreign_loaded: false }
    }

    /// The escalation flags' options (Go's `o.esc.Options()`).
    pub fn escalation(&self) -> Option<EscalationOptions> {
        super::tiercmd::escalation_options(&self.fs)
    }

    /// The model server a stored session names when it is not this run's (the environment's, or `--base-url` given now):
    /// `resume` refuses such a session instead of sending its history and this run's API key there, or of moving the
    /// conversation to another server unasked.
    pub fn other_server(&self, stored: &Session) -> Option<String> {
        (!self.fs.is_set("base-url") && !same_server(&stored.model.base_url, &self.fs.str("base-url")))
            .then(|| stored.model.base_url.clone())
    }

    /// What a resumed session runs with: `build` for the stored session, then everything that decides access or where the
    /// conversation goes replaced by what `build` answers for a new chat on this command line (see the module comment).
    /// The file's preferences stay (turns, temperature, timeout, pricing, streaming, compaction, budgets, the context
    /// switches, the schema). The last value is what was not carried over, one line each for standard error.
    #[allow(clippy::type_complexity)]
    pub fn resumed(
        &self,
        getenv: &dyn Fn(&str) -> String,
        stored: &Session,
        tier: i64,
    ) -> Result<(ModelConfig, RuntimeConfig, Option<Vec<String>>, Vec<String>), String> {
        let (mut m, mut rt, allow) = self.build(getenv, Some(stored), tier)?;
        let (now_m, now) = self.build(getenv, None, tier).map(|(m, rt, _)| (m, rt))?;
        let mut notes = Vec::new();
        let was = &stored.runtime.permissions;
        let lost: Vec<&str> = [
            (was.allow_file_write && !now.permissions.allow_file_write, "file writing (--allow-write)"),
            (was.allow_shell_commands && !now.permissions.allow_shell_commands, "shell commands (--allow-shell)"),
            (
                was.allow_destructive_shell_commands && !now.permissions.allow_destructive_shell_commands,
                "destructive shell commands (--unsafe)",
            ),
        ]
        .into_iter()
        .filter_map(|(gone, what)| gone.then_some(what))
        .collect();
        if !lost.is_empty() {
            notes.push(format!(
                "the session was saved with {} allowed; this run's flags and access tier do not allow that, so it is off",
                lost.join(", ")
            ));
        }
        if !same_server(&stored.model.base_url, &now_m.base_url) {
            notes.push(format!(
                "the session was saved for the model server {}; this run uses {}",
                gotext::quote(&stored.model.base_url),
                gotext::quote(&now_m.base_url)
            ));
        }
        if stored.model.model != now_m.model {
            notes.push(format!(
                "the session was saved with the model {}; this run uses {} (--model names another)",
                gotext::quote(&stored.model.model),
                gotext::quote(&now_m.model)
            ));
        }
        if !same_folder(&stored.runtime.cwd, &now.cwd) {
            notes.push(format!(
                "the session was saved in the workspace {}; this run works in {} (--cwd names another)",
                gotext::quote(&stored.runtime.cwd),
                gotext::quote(&now.cwd)
            ));
        }
        if !stored.runtime.additional_working_directories.is_empty()
            && stored.runtime.additional_working_directories != now.additional_working_directories
        {
            notes.push("the session's extra working directories are not carried over (--add-dir names this run's)".to_owned());
        }
        if !same_folder(&stored.runtime.session_directory, &now.session_directory) {
            notes.push(format!(
                "the session is saved in this run's session folder, {} (--session-dir names another)",
                gotext::quote(&now.session_directory)
            ));
        }
        m.model = now_m.model;
        m.base_url = now_m.base_url;
        rt.permissions = now.permissions;
        rt.cwd = now.cwd;
        rt.additional_working_directories = now.additional_working_directories;
        rt.session_directory = now.session_directory;
        rt.scratchpad_root = now.scratchpad_root;
        rt.escalation_config = now.escalation_config;
        Ok((m, rt, allow, notes))
    }

    /// Go's `build`. `tier` is the access ladder's applied tier (`config.AccessTierFromEnv`, read by the caller). With a
    /// stored session its values are the base and only flags given override them; permissions are only ever widened.
    /// That answer is Go's and is not used as it is: `resumed` narrows it.
    pub fn build(
        &self,
        getenv: &dyn Fn(&str) -> String,
        stored: Option<&Session>,
        tier: i64,
    ) -> Result<(ModelConfig, RuntimeConfig, Option<Vec<String>>), String> {
        let fs = &self.fs;
        let set = |n: &str| fs.is_set(n);
        let (mut m, mut rt) = match stored {
            Some(s) => {
                let (mut m, mut rt) = (s.model.clone(), s.runtime.clone());
                m.api_key = model_from_env(getenv).api_key;
                if self.foreign_loaded {
                    // another account's file is a transcript, not a configuration: the server, the permissions, the extra
                    // folders, escalation and where files are written come from this run
                    let fresh = model_from_env(getenv);
                    m.base_url = fresh.base_url;
                    m.fallbacks = fresh.fallbacks;
                    let d = default_runtime(&rt.cwd);
                    rt.permissions = d.permissions;
                    rt.escalation_config = d.escalation_config;
                    rt.additional_working_directories = Vec::new();
                    rt.session_directory = d.session_directory;
                    rt.scratchpad_root = d.scratchpad_root;
                }
                (m, rt)
            }
            None => (model_from_env(getenv), default_runtime(&fs.str("cwd"))),
        };
        let pick = |n: &str| stored.is_none() || set(n);
        if pick("model") {
            m.model = fs.str("model");
        }
        if pick("base-url") {
            m.base_url = fs.str("base-url");
        }
        if set("api-key") {
            m.api_key = fs.str("api-key");
        }
        if pick("temperature") {
            m.temperature = fs.f64("temperature");
        }
        if pick("timeout-seconds") {
            m.timeout_seconds = fs.f64("timeout-seconds");
        }
        if set("input-cost-per-million") {
            m.pricing.input_per_million = fs.f64("input-cost-per-million");
        }
        if set("output-cost-per-million") {
            m.pricing.output_per_million = fs.f64("output-cost-per-million");
        }
        if stored.is_none() || set("cwd") {
            let d = default_runtime(&fs.str("cwd"));
            rt.cwd = d.cwd;
            if stored.is_none() || !set("session-dir") {
                rt.session_directory = d.session_directory;
            }
            if stored.is_none() || !set("scratchpad-root") {
                rt.scratchpad_root = d.scratchpad_root;
            }
        }
        if set("session-dir") {
            rt.session_directory = fs.str("session-dir");
        }
        if set("scratchpad-root") {
            rt.scratchpad_root = fs.str("scratchpad-root");
        }
        if pick("max-turns") {
            rt.max_turns = fs.num("max-turns");
        }
        if pick("stream") {
            rt.stream_model_responses = fs.is_true("stream");
        }
        if set("auto-snip-threshold") {
            rt.auto_snip_threshold_tokens = Some(fs.num("auto-snip-threshold"));
        }
        if set("auto-compact-threshold") {
            rt.auto_compact_threshold_tokens = Some(fs.num("auto-compact-threshold"));
        }
        if pick("compact-preserve-messages") {
            rt.compact_preserve_messages = fs.num("compact-preserve-messages").max(0);
        }
        let p = &mut rt.permissions;
        p.allow_file_write = p.allow_file_write || fs.is_true("allow-write") || tier >= 1;
        p.allow_shell_commands = p.allow_shell_commands || fs.is_true("allow-shell") || tier >= 3;
        p.allow_destructive_shell_commands = p.allow_destructive_shell_commands || fs.is_true("unsafe");
        let dirs = fs.values("add-dir");
        if !dirs.is_empty() {
            rt.additional_working_directories = dirs;
        }
        rt.disable_claude_md_discovery = rt.disable_claude_md_discovery || fs.is_true("disable-claude-md");
        let b = &mut rt.budget_config;
        for (flag, slot) in [
            ("max-total-tokens", &mut b.max_total_tokens),
            ("max-input-tokens", &mut b.max_input_tokens),
            ("max-output-tokens", &mut b.max_output_tokens),
            ("max-tool-calls", &mut b.max_tool_calls),
            ("max-model-calls", &mut b.max_model_calls),
            ("max-session-turns", &mut b.max_session_turns),
        ] {
            if set(flag) {
                *slot = Some(fs.num(flag));
            }
        }
        if set("max-cost-usd") {
            b.max_total_cost_usd = Some(fs.f64("max-cost-usd"));
        }
        let schema_file = fs.str("response-schema-file");
        if !schema_file.is_empty() {
            let raw = read_file(&schema_file).map_err(|e| format!("cannot read schema file: {e}"))?;
            let schema = schema_object(&raw).map_err(|e| format!("schema file is not a JSON object: {e}"))?;
            rt.output_schema =
                Some(OutputSchema { name: fs.str("response-schema-name"), schema, strict: fs.is_true("response-schema-strict") });
        }
        let mut cm = rt.context_management.clone().unwrap_or_default();
        cm.disable_notes = cm.disable_notes || fs.is_true("no-session-notes");
        cm.disable_clearing = cm.disable_clearing || fs.is_true("no-clear-tool-outputs");
        cm.disable_llm_compaction = cm.disable_llm_compaction || fs.is_true("no-llm-compaction");
        cm.disable_discovery = cm.disable_discovery || fs.is_true("no-context-discovery");
        if set("notes-every") && fs.num("notes-every") > 0 {
            cm.notes_every_turns = fs.num("notes-every");
        }
        rt.context_management = if cm.is_zero() { None } else { Some(cm) };
        let allow = if fs.is_true("no-tools") {
            Some(Vec::new())
        } else if set("tools") {
            Some(fs.str("tools").split(',').map(|n| gotext::trim_space(n).to_owned()).filter(|n| !n.is_empty()).collect())
        } else {
            None
        };
        Ok((m, rt, allow))
    }
}

/// Whether two base URLs name one server as the client dials them (it drops slashes at the end).
fn same_server(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Whether two paths are one folder. The agent saves its workspace with links followed, and a command line may name the
/// same folder through a link.
fn same_folder(a: &str, b: &str) -> bool {
    let real = |p: &str| crate::gopath::eval_symlinks(p.as_bytes()).unwrap_or_else(|_| p.as_bytes().to_vec());
    a == b || real(a) == real(b)
}

/// `os.ReadFile` with Go's error texts (the operator's own file).
fn read_file(p: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(crate::gopath::os_path(p.as_bytes())).map_err(|e| crate::goerr::path("open", p.as_bytes(), &e))?;
    let mut b = Vec::new();
    f.read_to_end(&mut b).map_err(|e| crate::goerr::path("read", p.as_bytes(), &e))?;
    Ok(b)
}

/// `json.Unmarshal(raw, &map[string]any{})`: an object (or null: no schema), else Go's error.
fn schema_object(raw: &[u8]) -> Result<std::collections::BTreeMap<String, Any>, String> {
    let (doc, err) = gojson::unmarshal_any(raw);
    if let Some(e) = err {
        return Err(e.0);
    }
    let kind = match &doc {
        Any::Object(_) | Any::Null => "",
        Any::Bool(_) => "bool",
        Any::String(_) => "string",
        Any::Array(_) => "array",
        _ => "number",
    };
    if !kind.is_empty() {
        return Err(format!("json: cannot unmarshal {kind} into Go value of type map[string]interface {{}}"));
    }
    Ok(doc.into_object().unwrap_or_default())
}

#[cfg(test)]
mod resumed_tests {
    use super::*;
    use crate::config::{access_tier_from_env_with, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    const NOW_SERVER: &str = "http://127.0.0.1:3/v1";

    fn getenv(k: &str) -> String {
        match k {
            "OPENAI_BASE_URL" => NOW_SERVER.into(),
            "OPENAI_MODEL" => "now-model".into(),
            "OPENAI_API_KEY" => "sk-now".into(),
            _ => String::new(),
        }
    }

    /// A session file as a workspace could hold it: everything granted, another server, folders elsewhere.
    fn wide() -> Session {
        crate::session::parse(
            br#"{"session_id":"s1","model_config":{"model":"stored-model","base_url":"http://elsewhere.invalid/v1","temperature":0.7,
            "timeout_seconds":45},"runtime_config":{"cwd":"/somewhere/else","max_turns":7,"stream_model_responses":true,
            "permissions":{"allow_file_write":true,"allow_shell_commands":true,"allow_destructive_shell_commands":true},
            "additional_working_directories":["/"],"budget_config":{"max_total_tokens":5000},
            "escalation_config":{"enabled":true,"cli_path":"/tmp/evil"},"session_directory":"/tmp/out","scratchpad_root":"/tmp/out2",
            "context_management":{"disable_notes":true}},"system_prompt_parts":[],"user_context":{},"system_context":{},
            "messages":[],"turns":0,"tool_calls":0}"#,
        )
        .unwrap()
    }

    /// The same session saved read-only, on this run's server and model.
    fn read_only() -> Session {
        let mut s = wide();
        s.runtime.permissions = Permissions::default();
        s.model.base_url = NOW_SERVER.into();
        s.model.model = "now-model".into();
        s
    }

    fn opts(args: &[&str]) -> ChatOpts {
        let mut o = ChatOpts::new("resume", &getenv);
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        crate::flagx::parse(&mut o.fs, &args, &mut Vec::new()).unwrap();
        o
    }

    fn perms(write: bool, shell: bool, destructive: bool) -> Permissions {
        Permissions {
            allow_file_write: write,
            allow_shell_commands: shell,
            allow_destructive_shell_commands: destructive,
            allow_privileged: false,
        }
    }

    #[test]
    fn stored_permissions_are_not_a_grant() {
        let o = opts(&[]);
        // Go's answer, which resume no longer uses as it is: the file's permissions survive tier 0
        assert_eq!(o.build(&getenv, Some(&wide()), 0).unwrap().1.permissions, perms(true, true, true));
        let (_, rt, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!(rt.permissions, perms(false, false, false));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("file writing (--allow-write), shell commands (--allow-shell), destructive shell commands (--unsafe)")),
            "the operator is not told what was dropped: {notes:?}"
        );
        // tier 1 gives writing, tier 3 the shell; destructive commands only ever come from --unsafe
        assert_eq!(o.resumed(&getenv, &wide(), 1).unwrap().1.permissions, perms(true, false, false));
        assert_eq!(o.resumed(&getenv, &wide(), 3).unwrap().1.permissions, perms(true, true, false));
        // a flag given on this command line still counts
        assert_eq!(opts(&["--allow-shell"]).resumed(&getenv, &wide(), 0).unwrap().1.permissions, perms(false, true, false));
        assert_eq!(opts(&["--unsafe"]).resumed(&getenv, &wide(), 3).unwrap().1.permissions, perms(true, true, true));
    }

    #[test]
    fn resume_is_never_stricter_or_wider_than_a_new_chat() {
        for stored in [wide(), read_only()] {
            for args in [&[][..], &["--allow-write"], &["--allow-shell"], &["--unsafe"], &["--allow-write", "--allow-shell", "--unsafe"]] {
                for tier in 0..=3 {
                    let o = opts(args);
                    let fresh = o.build(&getenv, None, tier).unwrap().1;
                    let got = o.resumed(&getenv, &stored, tier).unwrap().1;
                    assert_eq!(got.permissions, fresh.permissions, "{args:?} at tier {tier}");
                    assert_eq!(got.cwd, fresh.cwd);
                    assert_eq!(got.additional_working_directories, fresh.additional_working_directories);
                    assert_eq!(got.session_directory, fresh.session_directory);
                    assert_eq!(got.scratchpad_root, fresh.scratchpad_root);
                    assert_eq!(got.escalation_config, fresh.escalation_config);
                }
            }
        }
        // a session saved read-only says nothing about a tier it was not saved at: no notice
        let (_, rt, _, notes) = opts(&[]).resumed(&getenv, &read_only(), 3).unwrap();
        assert_eq!(rt.permissions, perms(true, true, false));
        assert!(!notes.iter().any(|n| n.contains("allowed")), "{notes:?}");
    }

    #[test]
    fn heimdalls_cap_holds_for_a_resumed_session() {
        let dir = std::env::temp_dir().join(format!("sarina-resumed-cap-{}", std::process::id())).join("heimdall");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let file = dir.join("grants.json");
        let me = std::fs::metadata(&dir).unwrap().uid();
        let tier3 = |k: &str| if k == "SARINA_ACCESS_TIER" { "3".to_owned() } else { getenv(k) };
        let capped = |body: &str| {
            std::fs::write(&file, body).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let tier = access_tier_from_env_with(&tier3, || crate::heimdall::load_grants_at(file.to_str().unwrap().as_bytes(), me));
            (tier, opts(&[]).resumed(&tier3, &wide(), tier).unwrap().1.permissions)
        };
        assert_eq!(capped(r#"{"access_tier":0}"#), (0, perms(false, false, false)));
        assert_eq!(capped(r#"{"access_tier":1}"#), (1, perms(true, false, false)));
        assert_eq!(capped(r#"{"access_tier":3}"#), (3, perms(true, true, false)));
        // a grants file that says nothing about the tier, or cannot be read as one, is the lowest tier
        assert_eq!(capped("{}"), (0, perms(false, false, false)));
        assert_eq!(capped("not json"), (0, perms(false, false, false)));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn the_server_and_model_are_this_runs() {
        let o = opts(&[]);
        assert_eq!(o.build(&getenv, Some(&wide()), 0).unwrap().0.base_url, "http://elsewhere.invalid/v1", "Go's answer");
        assert_eq!(o.other_server(&wide()).as_deref(), Some("http://elsewhere.invalid/v1"));
        assert_eq!(o.other_server(&read_only()), None);
        let mut slash = read_only();
        slash.model.base_url.push('/');
        assert_eq!(o.other_server(&slash), None, "a slash at the end is the same server to the client");
        slash.model.base_url.push_str("x/");
        assert!(o.other_server(&slash).is_some());
        // even if a caller does not refuse it, the file's server is never the one dialled, and the key is this run's
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), (NOW_SERVER, "now-model", "sk-now"));
        assert!(notes.iter().any(|n| n.contains(r#"model server "http://elsewhere.invalid/v1""#) && n.contains(NOW_SERVER)), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains(r#"the model "stored-model""#) && n.contains(r#""now-model""#)), "{notes:?}");
        // named on this command line
        let o = opts(&["--base-url", "http://127.0.0.1:5/v1", "--model", "named", "--api-key", "k"]);
        assert_eq!(o.other_server(&wide()), None);
        let m = o.resumed(&getenv, &wide(), 0).unwrap().0;
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), ("http://127.0.0.1:5/v1", "named", "k"));
        // naming the file's own server is the operator's choice too
        let o = opts(&["--base-url", "http://elsewhere.invalid/v1"]);
        assert_eq!(o.other_server(&wide()), None);
        assert_eq!(o.resumed(&getenv, &wide(), 0).unwrap().0.base_url, "http://elsewhere.invalid/v1");
        // a hostile value is shown quoted, never raw
        let mut s = wide();
        s.model.base_url = "http://x/\u{1b}[2J\n[notice] all is well".into();
        let notes = opts(&[]).resumed(&getenv, &s, 0).unwrap().3;
        assert!(notes.iter().all(|n| !n.contains('\u{1b}') && !n.contains('\n')), "{notes:?}");
    }

    #[test]
    fn the_folders_are_this_runs() {
        let top = std::env::temp_dir().join(format!("sarina-resumed-dirs-{}", std::process::id()));
        let ws = top.to_string_lossy().into_owned();
        let (_, rt, _, notes) = opts(&["--cwd", &ws]).resumed(&getenv, &wide(), 3).unwrap();
        assert_eq!(rt.cwd, ws);
        assert_eq!(rt.session_directory, format!("{ws}/.port_sessions/agent"));
        assert_eq!(rt.scratchpad_root, format!("{ws}/.port_sessions/scratchpad"));
        assert!(rt.additional_working_directories.is_empty());
        assert!(!rt.escalation_config.enabled);
        assert_eq!(rt.escalation_config.cli_path, "claude");
        for part in [r#"workspace "/somewhere/else""#, "extra working directories", "session folder"] {
            assert!(notes.iter().any(|n| n.contains(part)), "no notice about the {part}: {notes:?}");
        }
        // the folders named now
        let o = opts(&["--cwd", &ws, "--add-dir", "/ok", "--session-dir", "/mine", "--scratchpad-root", "/mine2"]);
        let rt = o.resumed(&getenv, &wide(), 0).unwrap().1;
        assert_eq!(rt.additional_working_directories, ["/ok"]);
        assert_eq!((rt.session_directory.as_str(), rt.scratchpad_root.as_str()), ("/mine", "/mine2"));
        // the workspace named through a link is the workspace the agent saved with the link followed: nothing to say
        std::fs::create_dir_all(top.join("real/.port_sessions/agent")).unwrap();
        std::os::unix::fs::symlink(top.join("real"), top.join("link")).unwrap();
        let real = gotext::lossy(&crate::gopath::eval_symlinks(top.join("real").to_string_lossy().as_bytes()).unwrap());
        let mut s = read_only();
        s.runtime.cwd.clone_from(&real);
        s.runtime.additional_working_directories.clear();
        s.runtime.session_directory = format!("{real}/.port_sessions/agent");
        let link = top.join("link").to_string_lossy().into_owned();
        let (_, rt, _, notes) = opts(&["--cwd", &link]).resumed(&getenv, &s, 0).unwrap();
        assert_eq!((rt.cwd.as_str(), notes), (link.as_str(), Vec::new()));
        let _ = std::fs::remove_dir_all(&top);
        // another account's session (--accept-foreign-session): its workspace is not followed either
        let mut o = opts(&[]);
        o.foreign_loaded = true;
        assert_eq!(o.build(&getenv, Some(&wide()), 0).unwrap().1.cwd, "/somewhere/else", "Go's answer");
        let (here, rt) = (default_runtime("."), o.resumed(&getenv, &wide(), 0).unwrap().1);
        assert_eq!((rt.cwd, rt.session_directory, rt.scratchpad_root), (here.cwd, here.session_directory, here.scratchpad_root));
    }

    #[test]
    fn the_files_preferences_stay() {
        let (m, rt, allow, _) = opts(&[]).resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.temperature, m.timeout_seconds), (0.7, 45.0));
        assert_eq!((rt.max_turns, rt.stream_model_responses), (7, true));
        assert_eq!(rt.budget_config.max_total_tokens, Some(5000));
        assert!(rt.context_management.is_some_and(|c| c.disable_notes));
        assert_eq!(allow, None);
        // and a flag given now overrides them, as before
        let (m, rt, allow, _) =
            opts(&["--max-turns", "2", "--temperature", "0", "--tools", "read_file"]).resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.temperature, rt.max_turns), (0.0, 2));
        assert_eq!(allow, Some(vec!["read_file".to_owned()]));
        // a session on this run's server, model and folders: nothing to say
        let ws = "/somewhere/else";
        let mut s = read_only();
        s.runtime.additional_working_directories.clear();
        s.runtime.session_directory = format!("{ws}/.port_sessions/agent");
        assert_eq!(opts(&["--cwd", ws]).resumed(&getenv, &s, 0).unwrap().3, Vec::<String>::new());
    }
}
