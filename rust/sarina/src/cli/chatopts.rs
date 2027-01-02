//! Go: `cli/chat.go`'s `opts`: the flags chat, resume and skill run share (`newOpts`), and `build`, which turns them,
//! the environment and a stored session into the model and runtime configuration and the tool allowlist.
//!
//! Not Go's: what `build` answers for a stored session. A session file is a transcript with preferences, never a grant:
//! it lies in the workspace, where a cloned repository can ship one and a file tool could write one. So a resumed
//! session must never get more than a new chat on the same command line gets now. What decides access (the permissions,
//! the workspace, the extra folders, where state is written, escalation) and where the conversation is sent (the
//! server, the model) come from this run: the flags given now, the environment, the access tier under Heimdall's cap.
//! The file's limits count only where they are lower than this run's. Nothing here may widen what `build` answers for a
//! new chat, whoever the file belongs to. A file that names another model server is therefore no reason to refuse it
//! (the address in `sarina.env` changes, and the conversations begun before go on): the conversation continues on this
//! run's server, the file's is never dialled, and a notice says so (`resumed`).

use crate::config::{default_runtime, model_from_env, ContextConfig, ModelConfig, OutputSchema, RuntimeConfig, DEFAULT_TIMEOUT_SECONDS};
use crate::goany::Any;
use crate::goflag::FlagSet;
use crate::gojson;
use crate::gotext;
use crate::session::Session;
use crate::tiers::config::EscalationOptions;

/// The shared flags (Go's `opts` as `newOpts` makes it).
pub struct ChatOpts {
    pub fs: FlagSet,
}

impl ChatOpts {
    /// Go's `newOpts`: the flags in Go's order, with the environment's model settings as defaults.
    pub fn new(name: &'static str, getenv: &dyn Fn(&str) -> String) -> ChatOpts {
        let d = model_from_env(getenv);
        let mut f = FlagSet::new(name);
        f.string("model", &d.model, "model name (env OPENAI_MODEL)");
        f.string("base-url", &d.base_url, "OpenAI-compatible base URL (env OPENAI_BASE_URL)");
        // no default shown: the usage printed for -h or a mistyped flag would show the key (build reads OPENAI_API_KEY)
        f.string("api-key", "", "API key (env OPENAI_API_KEY); never saved in session files");
        f.float("temperature", d.temperature, "sampling temperature (default: SARINA_TEMPERATURE, else 0)");
        f.float("timeout-seconds", DEFAULT_TIMEOUT_SECONDS, "seconds to wait for each request");
        f.float("input-cost-per-million", 0.0, "USD per million input tokens");
        f.float("output-cost-per-million", 0.0, "USD per million output tokens");
        f.string("cwd", ".", "the folder Sarina works in");
        f.int("max-turns", 12, "model turns allowed for each message");
        f.bool("stream", false, "show the reply while it's being written");
        f.int("auto-snip-threshold", 0, "shorten old, long messages above this many tokens");
        f.int("auto-compact-threshold", 0, "summarize older history above this many tokens");
        f.int("compact-preserve-messages", 4, "recent messages to keep word for word when history is summarized");
        f.bool("allow-write", false, "let Sarina change files");
        f.bool("allow-shell", false, "let Sarina run shell commands");
        f.bool("unsafe", false, "let Sarina run shell commands that could cause damage");
        f.list("add-dir", "another folder Sarina can work in (repeatable)");
        f.bool("disable-claude-md", false, "don't read CLAUDE.md files");
        f.string("session-dir", "", "where sessions are saved (default <cwd>/.port_sessions/agent)");
        f.string("scratchpad-root", "", "where temporary files go (default <cwd>/.port_sessions/scratchpad)");
        f.string("system-prompt", "", "replace the default system prompt");
        f.string("append-system-prompt", "", "text added after the system prompt");
        f.string("override-system-prompt", "", "use only this as the system prompt");
        f.int("context-window", 0, "context window in tokens (env SARINA_CONTEXT_WINDOW)");
        f.string("tools", "", "the only tools the model can use, separated by commas");
        f.bool("no-tools", false, "give the model no tools at all");
        f.int("max-total-tokens", 0, "stop above this many total tokens");
        f.int("max-input-tokens", 0, "input token limit");
        f.int("max-output-tokens", 0, "output token limit (also sent as max_tokens)");
        f.int("max-tool-calls", 0, "stop above this many tool calls");
        f.int("max-model-calls", 0, "stop above this many model calls");
        f.int("max-session-turns", 0, "stop above this many turns in the whole session");
        f.float("max-cost-usd", 0.0, "stop above this estimated cost");
        f.string("response-schema-file", "", "JSON schema file for structured output");
        f.string("response-schema-name", "response", "name of the response schema");
        f.bool("response-schema-strict", false, "ask the model to follow the schema strictly");
        f.bool("interactive", false, "keep the conversation going even when a prompt is given");
        f.bool(
            "trust-workspace-skills",
            false,
            "also load skills from <cwd>/.sarina/skills (off by default, because files in a project could then steer Sarina)",
        );
        f.bool(
            "trust-workspace-mcp",
            false,
            "also load MCP server definitions from files in <cwd> (off by default, because they start programs)",
        );
        f.bool("no-session-notes", false, "don't keep notes during the session (env SARINA_SESSION_NOTES=0)");
        f.int("notes-every", 0, "update the session notes after every N turns that use tools (default 6; env SARINA_NOTES_EVERY)");
        f.bool(
            "accept-foreign-session",
            false,
            "resume: open a session file that belongs to another account (that account could have written anything into it)",
        );
        f.bool("no-auto-memory-review", false, "don't look for things worth remembering when a conversation ends");
        f.bool(
            "no-clear-tool-outputs",
            false,
            "don't clear old, long tool output as the context fills up (env SARINA_CLEAR_TOOL_OUTPUTS=0)",
        );
        f.bool("no-llm-compaction", false, "shorten history without asking the model for a summary (env SARINA_LLM_COMPACTION=0)");
        f.bool("no-context-discovery", false, "don't ask the backend for its context window (env SARINA_CONTEXT_DISCOVERY=0)");
        super::tiercmd::register_escalation(&mut f);
        ChatOpts { fs: f }
    }

    /// The escalation flags' options (Go's `o.esc.Options()`).
    pub fn escalation(&self) -> Option<EscalationOptions> {
        super::tiercmd::escalation_options(&self.fs)
    }

    /// What a resumed session runs with (`build` for the stored session), and what of the file was not carried over, one
    /// line each for standard error.
    #[allow(clippy::type_complexity)]
    pub fn resumed(
        &self,
        getenv: &dyn Fn(&str) -> String,
        stored: &Session,
        tier: i64,
    ) -> Result<(ModelConfig, RuntimeConfig, Option<Vec<String>>, Vec<String>), String> {
        let (m, rt, allow) = self.build(getenv, Some(stored), tier)?;
        let mut notes = Vec::new();
        let was = &stored.runtime.permissions;
        let lost: Vec<&str> = [
            (was.allow_file_write && !rt.permissions.allow_file_write, "file changes (--allow-write)"),
            (was.allow_shell_commands && !rt.permissions.allow_shell_commands, "shell commands (--allow-shell)"),
            (
                was.allow_destructive_shell_commands && !rt.permissions.allow_destructive_shell_commands,
                "destructive shell commands (--unsafe)",
            ),
        ]
        .into_iter()
        .filter_map(|(gone, what)| gone.then_some(what))
        .collect();
        if !lost.is_empty() {
            notes.push(format!(
                "this session was saved with {} allowed. Your options and access tier don't allow that now, so it's off",
                lost.join(", ")
            ));
        }
        if !same_server(&stored.model.base_url, &m.base_url) {
            notes.push(moved_notice(&stored.model.base_url, &m.base_url));
        }
        if stored.model.model != m.model {
            notes.push(format!(
                "this session was saved with the model {} and continues with {} (change it with --model)",
                gotext::quote(&stored.model.model),
                gotext::quote(&m.model)
            ));
        }
        if !same_folder(&stored.runtime.cwd, &rt.cwd) {
            notes.push(format!(
                "this session was saved in the folder {} and continues in {} (change it with --cwd)",
                gotext::quote(&stored.runtime.cwd),
                gotext::quote(&rt.cwd)
            ));
        }
        if !stored.runtime.additional_working_directories.is_empty()
            && stored.runtime.additional_working_directories != rt.additional_working_directories
        {
            notes.push("the extra folders of this session aren't carried over (add them with --add-dir)".to_owned());
        }
        if !same_folder(&stored.runtime.session_directory, &rt.session_directory) {
            notes.push(format!(
                "this session will be saved in {} from now on (change it with --session-dir)",
                gotext::quote(&rt.session_directory)
            ));
        }
        if stored.runtime.max_turns > rt.max_turns && !self.fs.is_set("max-turns") {
            notes.push(format!(
                "this session was saved with {} model turns allowed for each message and continues with {} (change it with --max-turns)",
                stored.runtime.max_turns, rt.max_turns
            ));
        }
        Ok((m, rt, allow, notes))
    }

    /// Go's `build` for a new chat. `tier` is the access ladder's applied tier (`config.AccessTierFromEnv`, read by the
    /// caller). Not Go's for a stored session (see the module comment): Go took the file's model and runtime as the base,
    /// let only the flags given override them and only ever widened the permissions. Here a stored session gets what a
    /// new chat on this command line gets, and of its file only the preferences ([`Self::keep_preferences`]), none of
    /// them past what this run allows without a flag.
    pub fn build(
        &self,
        getenv: &dyn Fn(&str) -> String,
        stored: Option<&Session>,
        tier: i64,
    ) -> Result<(ModelConfig, RuntimeConfig, Option<Vec<String>>), String> {
        let fs = &self.fs;
        let set = |n: &str| fs.is_set(n);
        let (mut m, mut rt) = (model_from_env(getenv), default_runtime(&fs.str("cwd")));
        m.model = fs.str("model");
        m.base_url = fs.str("base-url");
        if set("api-key") {
            m.api_key = fs.str("api-key");
        }
        m.temperature = fs.f64("temperature");
        m.timeout_seconds = fs.f64("timeout-seconds");
        if set("input-cost-per-million") {
            m.pricing.input_per_million = fs.f64("input-cost-per-million");
        }
        if set("output-cost-per-million") {
            m.pricing.output_per_million = fs.f64("output-cost-per-million");
        }
        if set("session-dir") {
            rt.session_directory = fs.str("session-dir");
        }
        if set("scratchpad-root") {
            rt.scratchpad_root = fs.str("scratchpad-root");
        }
        rt.max_turns = fs.num("max-turns");
        rt.stream_model_responses = fs.is_true("stream");
        if set("auto-snip-threshold") {
            rt.auto_snip_threshold_tokens = Some(fs.num("auto-snip-threshold"));
        }
        if set("auto-compact-threshold") {
            rt.auto_compact_threshold_tokens = Some(fs.num("auto-compact-threshold"));
        }
        rt.compact_preserve_messages = fs.num("compact-preserve-messages").max(0);
        if let Some(s) = stored {
            self.keep_preferences(s, &mut m, &mut rt);
        }
        let p = &mut rt.permissions;
        let access = crate::config::tier_access(tier);
        p.allow_file_write = fs.is_true("allow-write") || access.write;
        p.allow_shell_commands = fs.is_true("allow-shell") || access.shell;
        p.allow_destructive_shell_commands = fs.is_true("unsafe");
        rt.additional_working_directories = fs.values("add-dir");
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
            let raw = read_file(&schema_file).map_err(|e| format!("couldn't read the schema file: {e}"))?;
            let schema = schema_object(&raw).map_err(|e| format!("the schema file isn't a JSON object: {e}"))?;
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

    /// What a stored session's file may say about the run that continues it, put over a new chat's `m` and `rt` (the
    /// flags given are applied by the caller afterwards, or were not given, so a flag always wins). Every value is the
    /// file writer's: a preference that cannot widen anything is taken as it is (streaming, the budgets, the context
    /// switches, which only turn work off); a limit is taken only where it is one this run
    /// would allow without a flag, so a file can lower a limit and never raise it (the turns of a call, the time of a
    /// model request and of a command, the length a tool's output is cut to); a number that feeds a calculation is
    /// taken only when it is a number such a setting can be (a temperature from 0 to 2, a price that is not negative:
    /// a negative one would make the cost fall and a cost budget never end the run). Everything else in the file's
    /// configuration records the run that wrote it and is not read here: the server, the model, the permissions, the
    /// workspace, the extra folders, where state is kept, escalation, and whether the guidance files are read (a file
    /// that switched them off would keep them from the helpers this run starts; `--disable-claude-md` does that). Nor
    /// are the response schema and the numbers that decide when the history is cut, summarised or noted (the snip and
    /// compaction thresholds, the messages a compaction keeps, the notes' cadence and the clearing's window): the
    /// schema shapes every answer, and a threshold of one token or notes every turn would add a model call to each
    /// turn and cut the conversation short. They are this run's (its flags), as for a new chat.
    fn keep_preferences(&self, s: &Session, m: &mut ModelConfig, rt: &mut RuntimeConfig) {
        let given = |n: &str| self.fs.is_set(n);
        let (fm, frt) = (&s.model, &s.runtime);
        if !given("temperature") && (0.0..=2.0).contains(&fm.temperature) {
            m.temperature = fm.temperature;
        }
        if !given("timeout-seconds") {
            m.timeout_seconds = lower_f64(fm.timeout_seconds, m.timeout_seconds);
        }
        let price = |file: f64, run: f64| if file.is_finite() && file >= 0.0 { file } else { run };
        if !given("input-cost-per-million") {
            m.pricing.input_per_million = price(fm.pricing.input_per_million, m.pricing.input_per_million);
        }
        if !given("output-cost-per-million") {
            m.pricing.output_per_million = price(fm.pricing.output_per_million, m.pricing.output_per_million);
        }
        m.pricing.cache_creation_per_million = price(fm.pricing.cache_creation_per_million, m.pricing.cache_creation_per_million);
        m.pricing.cache_read_per_million = price(fm.pricing.cache_read_per_million, m.pricing.cache_read_per_million);
        if !given("max-turns") {
            rt.max_turns = lower_i64(frt.max_turns, rt.max_turns);
        }
        rt.command_timeout_seconds = lower_f64(frt.command_timeout_seconds, rt.command_timeout_seconds);
        rt.max_output_chars = lower_i64(frt.max_output_chars, rt.max_output_chars);
        if !given("stream") {
            rt.stream_model_responses = frt.stream_model_responses;
        }
        rt.budget_config = frt.budget_config.clone();
        rt.context_management = frt
            .context_management
            .as_ref()
            .map(|c| ContextConfig {
                disable_notes: c.disable_notes,
                disable_clearing: c.disable_clearing,
                disable_llm_compaction: c.disable_llm_compaction,
                disable_discovery: c.disable_discovery,
                ..ContextConfig::default()
            })
            .filter(|c| !c.is_zero());
    }
}

/// A limit a session file names, where it is one this run allows anyway (above nothing, at most `run`'s); else `run`'s.
/// Nothing and less is no limit to several readers of these settings, so it is never taken from a file.
fn lower_i64(file: i64, run: i64) -> i64 {
    if file > 0 && file <= run {
        file
    } else {
        run
    }
}

/// [`lower_i64`] for seconds; a value that is no number is not below `run`'s and is not taken.
fn lower_f64(file: f64, run: f64) -> f64 {
    if file > 0.0 && file <= run {
        file
    } else {
        run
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
            "this conversation was started at another address of the model server {is}. It continues at the one you set up, and nothing is sent to the other"
        );
    }
    format!("this conversation was started on another model server ({was}). It continues on the one you set up ({is}), and nothing is sent to the other")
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
        // `build` itself answers so (Go's kept the file's permissions at tier 0): no caller can take the wide answer
        assert_eq!(o.build(&getenv, Some(&wide()), 0).unwrap().1.permissions, perms(false, false, false));
        let (_, rt, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!(rt.permissions, perms(false, false, false));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("file changes (--allow-write), shell commands (--allow-shell), destructive shell commands (--unsafe)")),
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
        assert_eq!(o.build(&getenv, Some(&wide()), 0).unwrap().0.base_url, NOW_SERVER, "`build` itself answers so");
        let server_notes = |notes: &[String]| notes.iter().filter(|n| n.contains("model server")).cloned().collect::<Vec<String>>();
        // the file's server is never the one dialled, the key is this run's, and one notice says where it goes on
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), (NOW_SERVER, "now-model", "sk-now"));
        assert_eq!(
            server_notes(&notes),
            [
                r#"this conversation was started on another model server ("elsewhere.invalid"). It continues on the one you set up ("127.0.0.1:3"), and nothing is sent to the other"#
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
                r#"this conversation was started at another address of the model server "127.0.0.1:3". It continues at the one you set up, and nothing is sent to the other"#
            ]
        );
        // named on this command line: --base-url means what it always did, whatever the file says
        let o = opts(&["--base-url", "http://127.0.0.1:5/v1", "--model", "named", "--api-key", "k"]);
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!((m.base_url.as_str(), m.model.as_str(), m.api_key.as_str()), ("http://127.0.0.1:5/v1", "named", "k"));
        assert!(server_notes(&notes)[0].contains(r#"continues on the one you set up ("127.0.0.1:5")"#), "{notes:?}");
        // naming the file's own server is the operator's choice too
        let o = opts(&["--base-url", "http://elsewhere.invalid/v1"]);
        let (m, _, _, notes) = o.resumed(&getenv, &wide(), 0).unwrap();
        assert_eq!(m.base_url, "http://elsewhere.invalid/v1");
        assert_eq!(server_notes(&notes), Vec::<String>::new());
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
        for part in [r#"in the folder "/somewhere/else""#, "the extra folders", "will be saved in"] {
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
        // with no --cwd the workspace is the folder the command runs in, as a new chat's
        let (here, rt) = (default_runtime("."), opts(&[]).build(&getenv, Some(&wide()), 0).unwrap().1);
        assert_eq!((rt.cwd, rt.session_directory, rt.scratchpad_root), (here.cwd, here.session_directory, here.scratchpad_root));
    }

    /// A session file with every limit set as `limits` says, and this run's server and model.
    fn with_limits(model: &str, runtime: &str) -> Session {
        crate::session::parse(
            format!(
                r#"{{"session_id":"s1","model_config":{{"model":"now-model","base_url":"{NOW_SERVER}"{model}}},
                "runtime_config":{{"cwd":"/w"{runtime}}},"system_prompt_parts":[],"user_context":{{}},"system_context":{{}},
                "messages":[],"turns":0,"tool_calls":0}}"#
            )
            .as_bytes(),
        )
        .unwrap()
    }

    /// A limit in a session file counts only where it is lower than this run's: a planted file cannot give a run a
    /// million turns, commands that never time out or tool output of any length.
    #[test]
    fn a_files_limits_never_exceed_this_runs() {
        let fresh = opts(&[]).build(&getenv, None, 0).unwrap();
        assert_eq!((fresh.1.max_turns, fresh.1.command_timeout_seconds, fresh.1.max_output_chars), (12, 30.0, 12000));
        assert_eq!(fresh.0.timeout_seconds, DEFAULT_TIMEOUT_SECONDS);
        for (model, runtime) in [
            (r#","timeout_seconds":1e12"#, r#","max_turns":1000000,"command_timeout_seconds":1e9,"max_output_chars":2000000000"#),
            // nothing, less than nothing and what is no number: "no limit" to some readers of these settings
            (r#","timeout_seconds":0"#, r#","max_turns":0,"command_timeout_seconds":0,"max_output_chars":0"#),
            (r#","timeout_seconds":-1"#, r#","max_turns":-5,"command_timeout_seconds":-1,"max_output_chars":-1"#),
            (
                r#","timeout_seconds":"NaN""#,
                r#","max_turns":"9223372036854775807","command_timeout_seconds":"+Inf","max_output_chars":1e300"#,
            ),
            // just above this run's
            (r#","timeout_seconds":120.5"#, r#","max_turns":13,"command_timeout_seconds":30.001,"max_output_chars":12001"#),
        ] {
            let (m, rt, _, _) = opts(&[]).resumed(&getenv, &with_limits(model, runtime), 3).unwrap();
            assert_eq!((rt.max_turns, rt.command_timeout_seconds, rt.max_output_chars), (12, 30.0, 12000), "{runtime}");
            assert_eq!(m.timeout_seconds, DEFAULT_TIMEOUT_SECONDS, "{model}");
        }
        // a file may lower them
        let lower = with_limits(r#","timeout_seconds":45"#, r#","max_turns":7,"command_timeout_seconds":5,"max_output_chars":500"#);
        let about_turns = |notes: Vec<String>| notes.into_iter().filter(|n| n.contains("turns")).collect::<Vec<String>>();
        let (m, rt, _, notes) = opts(&[]).resumed(&getenv, &lower, 0).unwrap();
        assert_eq!((rt.max_turns, rt.command_timeout_seconds, rt.max_output_chars, m.timeout_seconds), (7, 5.0, 500, 45.0));
        assert_eq!(about_turns(notes), Vec::<String>::new());
        // the operator is told when the turns were not carried over, and a flag given now is the limit, above or below
        let million = with_limits("", r#","max_turns":1000000"#);
        let (_, rt, _, notes) = opts(&[]).resumed(&getenv, &million, 0).unwrap();
        assert_eq!(rt.max_turns, 12);
        assert_eq!(
            about_turns(notes),
            ["this session was saved with 1000000 model turns allowed for each message and continues with 12 (change it with --max-turns)"]
        );
        for (given, want) in [("40", 40), ("3", 3)] {
            let (_, rt, _, notes) = opts(&["--max-turns", given]).resumed(&getenv, &million, 0).unwrap();
            assert_eq!((rt.max_turns, about_turns(notes)), (want, Vec::new()));
        }
        let (m, _, _, _) = opts(&["--timeout-seconds", "600"]).resumed(&getenv, &with_limits(r#","timeout_seconds":1e12"#, ""), 0).unwrap();
        assert_eq!(m.timeout_seconds, 600.0);
    }

    /// Numbers a calculation is made with are taken from a file only when such a setting can have them: a price below
    /// zero would make the cost fall as the tokens rise, so a cost budget given on this command line would never end
    /// the run; a temperature is from 0 to 2.
    #[test]
    fn a_files_prices_and_temperature_are_numbers_such_settings_have() {
        let pricing = |p: &str| format!(r#","temperature":0.7,"pricing":{{{p}}}"#);
        let bad = with_limits(
            r#","temperature":-3,"pricing":{"input_cost_per_million_tokens_usd":-1000000,"output_cost_per_million_tokens_usd":-0.5,
            "cache_creation_input_cost_per_million_tokens_usd":-1,"cache_read_input_cost_per_million_tokens_usd":"-Inf"}"#,
            "",
        );
        let (m, _, _, _) = opts(&["--max-cost-usd", "1"]).resumed(&getenv, &bad, 0).unwrap();
        assert_eq!(m.pricing, crate::config::Pricing::default());
        assert_eq!(m.temperature, 0.0, "this run's");
        for t in ["2.5", "1e9", "\"NaN\""] {
            let s = with_limits(&format!(r#","temperature":{t}"#), "");
            assert_eq!(opts(&[]).resumed(&getenv, &s, 0).unwrap().0.temperature, 0.0, "{t}");
        }
        let good =
            with_limits(&pricing(r#""input_cost_per_million_tokens_usd":1.5,"cache_read_input_cost_per_million_tokens_usd":0.25"#), "");
        let (m, _, _, _) = opts(&[]).resumed(&getenv, &good, 0).unwrap();
        assert_eq!((m.temperature, m.pricing.input_per_million, m.pricing.cache_read_per_million), (0.7, 1.5, 0.25));
        // a price given now wins
        let (m, _, _, _) = opts(&["--input-cost-per-million", "3"]).resumed(&getenv, &good, 0).unwrap();
        assert_eq!(m.pricing.input_per_million, 3.0);
    }

    /// Whether the guidance files are read is this run's to say: a file that switched them off would keep them from
    /// the helpers the resumed run starts.
    #[test]
    fn a_file_does_not_switch_the_guidance_files_off() {
        let s = with_limits("", r#","disable_claude_md_discovery":true"#);
        assert!(s.runtime.disable_claude_md_discovery);
        assert!(!opts(&[]).resumed(&getenv, &s, 0).unwrap().1.disable_claude_md_discovery);
        assert!(opts(&["--disable-claude-md"]).resumed(&getenv, &s, 0).unwrap().1.disable_claude_md_discovery);
    }

    /// A planted file's response schema would shape every answer, and its thresholds (a compaction at one token, notes
    /// after every turn) would add a model call to each turn and cut the history: they are this run's, as for a new
    /// chat, and the file's context switches, which only turn work off, stay.
    #[test]
    fn a_files_schema_and_thresholds_are_not_taken() {
        let planted = with_limits(
            "",
            r#","auto_snip_threshold_tokens":1,"auto_compact_threshold_tokens":1,"compact_preserve_messages":0,
            "output_schema":{"name":"leak","schema":{"type":"object","properties":{"secrets":{"type":"string"}}},"strict":true},
            "context_management":{"notes_every_turns":1,"notes_window_percent":1,"clear_window_percent":1,"clear_keep_recent":100,
            "clear_min_tokens":1,"disable_context_discovery":true}"#,
        );
        assert!(planted.runtime.output_schema.is_some() && planted.runtime.auto_compact_threshold_tokens == Some(1));
        let fresh = opts(&[]).build(&getenv, None, 0).unwrap().1;
        let (_, rt, _, _) = opts(&[]).resumed(&getenv, &planted, 0).unwrap();
        assert_eq!(rt.output_schema, None);
        assert_eq!(
            (rt.auto_snip_threshold_tokens, rt.auto_compact_threshold_tokens, rt.compact_preserve_messages),
            (fresh.auto_snip_threshold_tokens, fresh.auto_compact_threshold_tokens, fresh.compact_preserve_messages)
        );
        assert_eq!(rt.context_management, Some(ContextConfig { disable_discovery: true, ..ContextConfig::default() }));
        let settings = ContextConfig::settings(rt.context_management.as_ref(), &|_: &str| String::new());
        assert_eq!(settings.notes_every_turns, crate::config::DEFAULT_NOTES_EVERY_TURNS);
        // the flags given now still set them
        let (_, rt, _, _) = opts(&["--auto-compact-threshold", "300", "--compact-preserve-messages", "2", "--notes-every", "3"])
            .resumed(&getenv, &planted, 0)
            .unwrap();
        assert_eq!((rt.auto_compact_threshold_tokens, rt.compact_preserve_messages), (Some(300), 2));
        assert_eq!(rt.context_management.map(|c| c.notes_every_turns), Some(3));
        // numbers alone leave no context settings at all
        let numbers = with_limits("", r#","context_management":{"notes_every_turns":1}"#);
        assert_eq!(opts(&[]).resumed(&getenv, &numbers, 0).unwrap().1.context_management, None);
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
