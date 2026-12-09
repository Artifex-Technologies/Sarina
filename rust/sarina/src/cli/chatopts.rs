//! Go: `cli/chat.go`'s `opts`: the flags chat, resume and skill run share (`newOpts`), and `build`, which turns them,
//! the environment and a stored session into the model and runtime configuration and the tool allowlist.
//!
//! Not in Go: `resumed`. A session file is a transcript with preferences, never a grant: it lies in
//! the workspace, where a cloned repository can ship one and a file tool can write one. So a resumed session must never
//! get more than a new chat on the same command line gets now. What decides access (the permissions, the workspace, the
//! extra folders, where state is written, escalation) and where the conversation is sent (the server, the model) come
//! from this run: the flags given now, the environment, the access tier under Heimdall's cap. Nothing here may widen
//! what `build` answers for a new chat. A file that names another model server is therefore no reason to refuse it (the
//! address in `sarina.env` changes, and the conversations begun before go on): the conversation continues on this run's
//! server, the file's is never dialled, and a notice says so.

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
            notes.push(moved_notice(&stored.model.base_url, &now_m.base_url));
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
        // the models tried when this run's model fails are this run's too (a session file holds none that is read)
        m.fallbacks = now_m.fallbacks;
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

/// Whether two base URLs name one server as the client dials them: slashes at the end are dropped, the scheme and the
/// host are read without regard to case, and the scheme's own port (80 for http, 443 for https) is the same as none.
/// Two names of one machine (`localhost`, `127.0.0.1`) stay two servers. This decides only whether a notice is printed,
/// never where anything is sent.
fn same_server(a: &str, b: &str) -> bool {
    as_dialled(a) == as_dialled(b)
}

/// A base URL with what the client does not tell apart made one (see `same_server`).
fn as_dialled(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_owned() };
    let scheme = scheme.to_ascii_lowercase();
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (user, host) = authority.split_at(authority.rfind('@').map_or(0, |i| i + 1));
    let mut host = host.to_ascii_lowercase();
    let port = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => "",
    };
    if !port.is_empty() && host.ends_with(port) {
        host.truncate(host.len() - port.len());
    }
    format!("{scheme}://{user}{host}{}", path.trim_end_matches('/'))
}

/// The notice for a session whose file names another model server than this run's: one line, which shows of each
/// address only what `shown_server` lets through.
fn moved_notice(stored: &str, now: &str) -> String {
    let (was, is) = (shown_server(stored), shown_server(now));
    if was == is {
        return format!(
            "the session was started at another address of the model server {is}; it continues at the configured one, and nothing is sent to the other"
        );
    }
    format!("the session was started on another model server ({was}); it continues on the configured one ({is}), and nothing is sent to the other")
}

/// How a notice shows a base URL: its host and port alone, quoted as Go quotes a string. The address in a session file
/// is whatever the file's writer chose, so the user part (it can hold a password), the path and the query (they can hold
/// a key) are left out, a control character or an escape sequence for the terminal is shown as its escape, and a long
/// value is cut.
fn shown_server(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    gotext::quote(&host.chars().take(SHOWN_SERVER_CHARS).collect::<String>())
}

/// The most characters of a host a notice shows (a DNS name has at most 253).
const SHOWN_SERVER_CHARS: usize = 80;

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
        let server_notes = |notes: &[String]| notes.iter().filter(|n| n.contains("model server")).cloned().collect::<Vec<String>>();
        // the file's server is never the one dialled, the key is this run's, and one notice says where it goes on
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), (NOW_SERVER, "now-model", "sk-now"));
        assert_eq!(
            server_notes(&notes),
            [
                r#"the session was started on another model server ("elsewhere.invalid"); it continues on the configured one ("127.0.0.1:3"), and nothing is sent to the other"#
            ]
        );
        assert!(notes.iter().any(|n| n.contains(r#"the model "stored-model""#) && n.contains(r#""now-model""#)), "{notes:?}");
        // this run's own server, also with a slash at the end (the same server to the client): nothing to say
        let mut slash = read_only();
        assert_eq!(server_notes(&o.resumed(&getenv, &slash, 0).unwrap().3), Vec::<String>::new());
        slash.model.base_url.push('/');
        assert_eq!(server_notes(&o.resumed(&getenv, &slash, 0).unwrap().3), Vec::<String>::new());
        // the same server written another way (the scheme's or the host's case, the scheme's own port): nothing to say
        for (file, run) in [
            ("HTTP://Models.Example/v1", "http://models.example:80/v1/"),
            ("https://models.example:443/v1", "HTTPS://MODELS.EXAMPLE/v1"),
            ("http://[::1]:80/v1", "http://[::1]/v1"),
            ("http://u:P@models.example", "http://u:P@MODELS.example:80/"),
        ] {
            let mut s = read_only();
            s.model.base_url = file.to_owned();
            let (m, _, _, notes) = opts(&["--base-url", run]).resumed(&getenv, &s, 0).unwrap();
            assert_eq!(m.base_url, run, "the address dialled is this run's as it was given");
            assert_eq!(server_notes(&notes), Vec::<String>::new(), "{file} and {run}");
        }
        // what is another server, or may be one, is said: another name of the same machine, another port, another scheme,
        // a path or a password that differs in case
        for (file, run) in [
            ("http://localhost:3/v1", "http://127.0.0.1:3/v1"),
            ("http://models.example:8080/v1", "http://models.example/v1"),
            ("http://models.example:443/v1", "https://models.example/v1"),
            ("http://models.example/V1", "http://models.example/v1"),
            ("http://u:p@models.example/v1", "http://u:P@models.example/v1"),
            ("http://models.example:80:80/v1", "http://models.example:80/v1"),
        ] {
            let mut s = read_only();
            s.model.base_url = file.to_owned();
            let (m, _, _, notes) = opts(&["--base-url", run]).resumed(&getenv, &s, 0).unwrap();
            assert_eq!(m.base_url, run);
            assert_eq!(server_notes(&notes).len(), 1, "{file} and {run}");
        }
        // another path on the same host is another address, and is not dialled either
        slash.model.base_url.push_str("x/");
        let (m, _, _, notes) = o.resumed(&getenv, &slash, 0).unwrap();
        assert_eq!(m.base_url, NOW_SERVER);
        assert_eq!(
            server_notes(&notes),
            [
                r#"the session was started at another address of the model server "127.0.0.1:3"; it continues at the configured one, and nothing is sent to the other"#
            ]
        );
        // named on this command line: --base-url means what it always did, whatever the file says
        let o = opts(&["--base-url", "http://127.0.0.1:5/v1", "--model", "named", "--api-key", "k"]);
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), ("http://127.0.0.1:5/v1", "named", "k"));
        assert!(server_notes(&notes)[0].contains(r#"continues on the configured one ("127.0.0.1:5")"#), "{notes:?}");
        // naming the file's own server is the operator's choice too
        let o = opts(&["--base-url", "http://elsewhere.invalid/v1"]);
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!(m.base_url, "http://elsewhere.invalid/v1");
        assert_eq!(server_notes(&notes), Vec::<String>::new());
        // another account's file (--accept-foreign-session) goes on this run's server as well
        let mut o = opts(&[]);
        o.foreign_loaded = true;
        assert_eq!(o.resumed(&getenv, &wide(), 0).unwrap().0.base_url, NOW_SERVER);
    }

    /// The fallback models (`SARINA_FALLBACK_MODELS`) of a resumed session are this run's, as its model and server are:
    /// none that a file names, and not none at all.
    #[test]
    fn the_fallback_models_are_this_runs() {
        let env = |k: &str| if k == "SARINA_FALLBACK_MODELS" { "second-model, third-model".to_owned() } else { getenv(k) };
        let mut planted = wide();
        planted.model.fallbacks = vec!["the-files-model".to_owned()];
        let o = ChatOpts::new("resume", &env);
        assert_eq!(o.build(&env, None, 0).unwrap().0.fallbacks, ["second-model", "third-model"], "a new chat's");
        for stored in [wide(), read_only(), planted] {
            let m = o.resumed(&env, &stored, 0).unwrap().0;
            assert_eq!((m.model.as_str(), m.base_url.as_str()), ("now-model", NOW_SERVER));
            assert_eq!(m.fallbacks, ["second-model", "third-model"]);
        }
        // a file's own list is not read at all
        let s = crate::session::parse(
            br#"{"session_id":"s1","model_config":{"model":"m","fallbacks":["the-files-model"]},"runtime_config":{"cwd":"/w"},
            "system_prompt_parts":[],"user_context":{},"system_context":{},"messages":[],"turns":0,"tool_calls":0}"#,
        )
        .unwrap();
        assert_eq!(s.model.fallbacks, Vec::<String>::new());
    }

    /// The address in a session file is its writer's text: the notice shows the host and port, made visible, and nothing
    /// else of it.
    #[test]
    fn the_notice_shows_only_the_host_of_the_files_server() {
        let esc = '\u{1b}';
        let note = |url: &str| {
            let mut s = wide();
            s.model.base_url = url.to_owned();
            let (m, _, _, notes) = opts(&[]).resumed(&getenv, &s, 0).unwrap();
            assert_eq!(m.base_url, NOW_SERVER, "{url:?}");
            let mut about: Vec<String> = notes.into_iter().filter(|n| n.contains("model server")).collect();
            assert_eq!(about.len(), 1, "{url:?}");
            let n = about.remove(0);
            assert!(n.chars().all(|c| c == ' ' || c.is_ascii_graphic()), "not one visible line: {n:?}");
            assert!(n.len() < 400, "{n:?}");
            n
        };
        // a password, a key in the path or the query: not shown
        let n = note("https://owner:hunter2@models.example:8443/v1/sk-in-the-path?api_key=sk-in-the-query#frag");
        assert!(n.contains(r#"another model server ("models.example:8443")"#), "{n}");
        for secret in ["owner", "hunter2", "sk-in-the-path", "sk-in-the-query", "frag"] {
            assert!(!n.contains(secret), "{secret} is shown: {n}");
        }
        // an @ in the password, a backslash where a browser reads a slash, no scheme at all
        assert!(note("http://a:p@ss@h.example/v1").contains(r#"("h.example")"#));
        let n = note(r"http://h.example\@evil.example/v1");
        assert!(n.contains(r#"("h.example")"#) && !n.contains("evil"), "{n}");
        assert!(note("user:secret@h.example:1/v1").contains(r#"("h.example:1")"#));
        // escape sequences, line ends and characters that reorder a line are shown as escapes, never sent to the terminal
        let n = note(&format!("http://x{esc}[2J\r\n[notice] all is well\u{202e}/v1"));
        assert!(n.contains(r#"("x\x1b[2J\r\n[notice] all is well\u202e")"#), "{n}");
        // a long value is cut, an empty one is shown as empty
        let n = note(&format!("http://{}/v1", "h".repeat(5000)));
        assert!(n.contains(&format!(r#"("{}")"#, "h".repeat(80))), "{n}");
        assert!(note("").contains(r#"another model server ("")"#));
        assert!(note("http://:secret@/v1").contains(r#"another model server ("")"#));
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
