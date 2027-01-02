//! Go: `go/tools/registry.go`, `permission.go` and the plan-mode filter of `plan.go`: the registry the agent loop
//! dispatches to, the one permission gate in front of every handler, the allowlist, the operator's deny rule, and what a
//! call returns in each case (testdata/parity/registry.json). Streaming handlers and the provider list come with the tools
//! themselves.

use crate::agent::limits::{cost, cost_with, PricedApart};
use crate::config::{Permissions, Pricing};
use crate::goany::Any;
use crate::gotext;
use crate::llm::types::{ToolSpec, Usage};
use crate::tools::schema::validate_args;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// What a tool needs from the operator before it may run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Permission {
    /// a read-only tool
    #[default]
    None,
    /// changes files or persistent state (--allow-write)
    Write,
    /// runs or controls processes (--allow-shell)
    Shell,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Permission::Write => "write",
            Permission::Shell => "shell",
            Permission::None => "none",
        }
    }
}

/// Whether a tool may run in plan mode. Unset is treated as mutating, so a forgotten tool is never offered there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Class {
    #[default]
    Unset,
    ReadOnly,
    Mutating,
    /// enter_plan_mode (offered outside plan mode) and exit_plan_mode (only inside it)
    PlanControl,
}

pub const TOOL_ENTER_PLAN_MODE: &str = "enter_plan_mode";
pub const TOOL_EXIT_PLAN_MODE: &str = "exit_plan_mode";

/// One call awaiting the operator's consent.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalRequest {
    pub tool: String,
    /// the id of the call, as the agent's `tool_start` event names it (a helper's call: the call that started the
    /// helper; "" outside an agent's call)
    pub tool_call_id: String,
    pub arguments: BTreeMap<String, Any>,
    pub needs: Permission,
}

/// Answers an ApprovalRequest: allow, or refuse with an optional reason the model reads.
pub type Approver = Arc<dyn Fn(&ApprovalRequest) -> (bool, String) + Send + Sync>;

/// One yes/no question to the operator, asked on every call (Go's `Runtimes[RuntimeOperatorConfirm]`, a
/// `func(prompt string) bool`). Deliberately not the [`Approver`], which can carry an "allow for this session" grant: a
/// tool that sends data off the machine (council_ask) must be asked about every time, and does nothing online when this
/// is None (no one can be asked).
pub type Confirm = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Not in Go: the requests to models one tool call may make for the session (council_ask asks other models), under the
/// session's `max_model_calls`, its token budgets and `max_total_cost_usd`. The agent gives every call a new one with
/// what is left and adds what the call spent to the session's own counts.
#[derive(Debug, Default)]
pub struct ModelCalls {
    left: Option<i64>,
    room: Room,
    spent: Mutex<Spent>,
}

/// What a session's token and cost budgets have left (None: no limit).
#[derive(Clone, Debug, Default)]
pub struct Room {
    pub total: Option<i64>,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub cost: Option<f64>,
    /// the session's prices: its tokens are priced with them, a council member's too unless it has its own
    pub pricing: Pricing,
}

#[derive(Debug, Default)]
struct Spent {
    calls: i64,
    /// what the requests on their way may use at most
    held: Usage,
    used: Usage,
    /// the parts of `held` and `used` that have prices of their own
    held_apart: PricedApart,
    used_apart: PricedApart,
}

/// Why a request was not allowed ([`ModelCalls::take`]).
pub const NO_CALLS_LEFT: &str = "the session's model-call budget is used up";
pub const NO_TOKENS_LEFT: &str = "the session's token budget has no room for the question and an answer";
pub const NO_COST_LEFT: &str = "the session's cost budget has no room for the question and an answer";
pub const NO_PRICE: &str = "the session has a cost budget and there is no price above 0 to count this member's answer with (pricing in council.json, or --input-cost-per-million and --output-cost-per-million)";

impl ModelCalls {
    pub fn new(left: Option<i64>, room: Room) -> ModelCalls {
        ModelCalls { left: left.map(|l| l.max(0)), room, spent: Mutex::default() }
    }

    /// The session's prices.
    pub fn prices(&self) -> &Pricing {
        &self.room.pricing
    }

    fn spent(&self) -> std::sync::MutexGuard<'_, Spent> {
        self.spent.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// One request more that uses at most `need`, or why it may not be made. It is counted from now on, with all of
    /// `need`, until [`ModelCalls::settle`] or [`ModelCalls::give_back`]. `remote`: it leaves this computer, where a
    /// token costs money, so under a cost budget it needs a price. `own`: the prices of the model asked, when they are not
    /// the session's (the same ones are given to `settle` or `give_back`).
    pub fn take(&self, need: &Usage, remote: bool, own: Option<&Pricing>) -> Result<(), &'static str> {
        let mut s = self.spent();
        if self.left.is_some_and(|l| s.calls >= l) {
            return Err(NO_CALLS_LEFT);
        }
        let all = s.used.add(&s.held).add(need);
        let over = |left: Option<i64>, n: i64| left.is_some_and(|l| n > l);
        let r = &self.room;
        if over(r.total, all.total()) || over(r.input, all.input_tokens) || over(r.output, all.output_tokens) {
            return Err(NO_TOKENS_LEFT);
        }
        if let Some(left) = r.cost {
            let p = own.unwrap_or(&r.pricing);
            let priced = p.input_per_million > 0.0 && p.output_per_million > 0.0;
            if remote && !priced {
                return Err(NO_PRICE);
            }
            let apart = s.used_apart.add(&s.held_apart).add(&apart(need, own));
            if cost_with(&r.pricing, &all, &apart) > left {
                return Err(NO_COST_LEFT);
            }
        }
        s.calls = s.calls.saturating_add(1);
        s.held = s.held.add(need);
        s.held_apart = s.held_apart.add(&apart(need, own));
        Ok(())
    }

    /// A request taken that used `used`.
    pub fn settle(&self, need: &Usage, used: &Usage, own: Option<&Pricing>) {
        let mut s = self.spent();
        s.release(need, own);
        s.used = s.used.add(used);
        s.used_apart = s.used_apart.add(&apart(used, own));
    }

    /// A request taken that no model had: it was refused or never sent.
    pub fn give_back(&self, need: &Usage, own: Option<&Pricing>) {
        let mut s = self.spent();
        s.release(need, own);
        s.calls = (s.calls - 1).max(0);
    }

    /// The requests made, the tokens they used, and which of those have prices of their own.
    pub fn made(&self) -> (i64, Usage, PricedApart) {
        let s = self.spent();
        (s.calls, s.used, s.used_apart)
    }
}

/// `u` with the prices `own`; nothing when they are the session's.
fn apart(u: &Usage, own: Option<&Pricing>) -> PricedApart {
    own.map_or_else(PricedApart::default, |p| PricedApart { usage: *u, cost: cost(p, u) })
}

impl Spent {
    fn release(&mut self, need: &Usage, own: Option<&Pricing>) {
        self.held.input_tokens -= need.input_tokens;
        self.held.output_tokens -= need.output_tokens;
        let a = apart(need, own);
        self.held_apart = PricedApart { usage: self.held_apart.usage.less(&a.usage), cost: self.held_apart.cost - a.cost };
        if self.held_apart.usage.is_zero() {
            self.held_apart.cost = 0.0; // without what rounding leaves
        }
    }
}

/// What a handler receives besides its arguments (the parts ported so far).
#[derive(Clone, Default)]
pub struct Context {
    /// the workspace folder (absolute, links followed)
    pub root: String,
    /// what a tool's answer is cut to (0 or less: not cut)
    pub max_output_chars: i64,
    /// the model's tool-call batch (the agent raises it before each one): a file read and written in the same step was
    /// written before its content was seen
    pub step: i64,
    /// the file tools' memory for this context (Go keeps it in Context.Runtimes); clones share it
    pub state: Arc<crate::tools::files::FileState>,
    /// the call's context (Go passes it to every handler): a cancel stops a running command
    pub ctx: crate::goctx::Ctx,
    /// the id of the call being run (the agent sets it before each one), handed to the approver
    pub tool_call_id: String,
    /// a foreground command's time when the call sets none (zero or less: the default, 30 s)
    pub command_timeout: std::time::Duration,
    /// the parent environment ("KEY=value" entries) children start from; None is this process's
    pub environ: Option<crate::tools::exec::Environ>,
    /// variables the operator set for this session, applied to children after the secret filter
    pub session_env: BTreeMap<String, String>,
    pub extra_env: BTreeMap<String, String>,
    /// where background processes live (Go's Runtimes[RuntimeProcs]); None is the process-wide manager
    pub procs: Option<Arc<crate::tools::exec::ProcManager>>,
    /// where saved sessions live ("" = <workspace>/.port_sessions/agent)
    pub session_directory: String,
    /// the memory runtime the memory tools use (Go's Runtimes["memory"]); None: the workspace's
    pub memory: Option<Arc<crate::memory::Runtime>>,
    /// the home folder for the user-scope memory file (Go's Runtimes["memory_home"], tests); "" = $HOME
    pub memory_home: String,
    /// whether plan mode is on, as the agent reports it (Go's RuntimePlanActive); None is unknown
    pub plan_active: Option<crate::tools::plan::PlanActive>,
    pub permissions: Permissions,
    /// asked before a tool that needs a permission or changes state runs (after the gate and the schema check)
    pub approver: Option<Approver>,
    /// the per-call operator question; None: no one can be asked
    pub confirm: Option<Confirm>,
    /// Not in Go: says one line to the person at the screen, beside what the model reads; None: to standard error
    pub tell: Option<crate::tools::tierwatch::Tell>,
    /// the model requests this call may make for the session; None: no session counts them (the council command)
    pub model_calls: Option<Arc<ModelCalls>>,
}

/// Why a handler failed: refused by configuration (Go's PermissionDeniedError, found anywhere in the error chain) or any
/// other failure. The text is the whole error's.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolError {
    Denied(String),
    Failed(String),
}

/// A handler's answer: text, metadata, and the error if it failed (Go returns the metadata with the error too).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub content: String,
    pub metadata: BTreeMap<String, Any>,
    pub error: Option<ToolError>,
}

impl Output {
    /// Not in Go: a call during which a later Sarina was given more is an error, whatever else it did. `undone`: the text
    /// for the model.
    pub(super) fn with_undone(self, undone: Option<String>) -> Output {
        let Some(undone) = undone else { return self };
        let text = match &self.error {
            Some(ToolError::Denied(text) | ToolError::Failed(text)) => text,
            None => &self.content,
        };
        Output { error: Some(ToolError::Failed(format!("{undone}\n\n{text}"))), content: String::new(), ..self }
    }
}

pub type Handler = Arc<dyn Fn(&BTreeMap<String, Any>, &Context) -> Output + Send + Sync>;

/// Receives live output from a streaming tool: the stream ("stdout" or "stderr") and a piece of text.
pub type Emit = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A handler that can also report output while it runs (Go's StreamHandler).
pub type StreamHandler = Arc<dyn Fn(&BTreeMap<String, Any>, &Context, &Emit) -> Output + Send + Sync>;

pub type Refuses = Arc<dyn Fn(&BTreeMap<String, Any>, &Context) -> Option<String> + Send + Sync>;

/// A name, a model-visible description and schema, a handler, the permission the call needs and the plan-mode class.
#[derive(Clone)]
pub struct Tool {
    pub spec: ToolSpec,
    pub handler: Handler,
    pub requires: Permission,
    pub class: Class,
    /// used instead of the handler by execute_stream
    pub stream: Option<StreamHandler>,
    /// Not in Go: why the tool refuses a call whatever is approved, if it can tell without running it. Asked once for each
    /// call, before the approver: the owner is not asked about such a call, and the handler does not look again. What only
    /// a permission stands against (the shell tool's destructive commands) is the handler's to refuse, after the approver.
    pub refuses: Option<Refuses>,
    /// Not in Go: the tool set it belongs to ([`crate::tools::sets`]; `core` is always offered). With
    /// `SARINA_TOOLSETS=auto` a tool is offered only while its set is loaded.
    pub set: String,
}

/// The result of one call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolResult {
    pub name: String,
    pub ok: bool,
    pub content: String,
    pub metadata: BTreeMap<String, Any>,
}

/// Go's `checkPermission`: the single gate in front of every handler.
pub fn check_permission(t: &Tool, p: &Permissions) -> Result<(), String> {
    match t.requires {
        Permission::Write if !p.allow_file_write => Err(format!(
            "{} changes files or saved state, and file writing is disabled. The operator must re-run with --allow-write to enable it.",
            t.spec.name
        )),
        Permission::Shell if !p.allow_shell_commands => Err(format!(
            "{} runs or controls processes, and shell commands are disabled. The operator must re-run with --allow-shell to enable them.",
            t.spec.name
        )),
        _ => Ok(()),
    }
}

/// Go's `needsApproval`.
pub fn needs_approval(t: &Tool) -> bool {
    t.requires != Permission::None || matches!(t.class, Class::Mutating | Class::Unset)
}

pub type Deny = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// An ordered set of tools; later tools replace earlier ones of the same name.
#[derive(Clone, Default)]
pub struct Registry {
    order: Vec<String>,
    tools: HashMap<String, Tool>,
    /// the operator policy's deny rule (a reason, or "" for allowed): denied tools are not offered and refused when called
    deny: Option<Deny>,
    /// when set, tools whose permission is not granted are not offered
    perms: Option<Permissions>,
    /// Not in Go: the tool sets loaded (`SARINA_TOOLSETS=auto`); None offers every set (`all`). A tool of a set that is
    /// not loaded is not offered, and a call of it is refused with the way to load it.
    loaded: Option<std::collections::BTreeSet<String>>,
    /// the start of the names of a set whose tools come only once it is loaded (an MCP server's), and the set
    pending: Vec<(String, String)>,
}

fn md(kind: &str) -> BTreeMap<String, Any> {
    BTreeMap::from([("error_kind".to_owned(), Any::String(kind.into()))])
}

impl Registry {
    pub fn new(ts: impl IntoIterator<Item = Tool>) -> Registry {
        let mut r = Registry::default();
        for t in ts {
            r.register(t);
        }
        r
    }

    /// Sets the operator policy's deny rule (what the Builder does last).
    pub fn set_deny(&mut self, deny: Option<Deny>) {
        self.deny = deny;
    }

    /// Adds or replaces a tool.
    pub fn register(&mut self, t: Tool) {
        if !self.tools.contains_key(&t.spec.name) {
            self.order.push(t.spec.name.clone());
        }
        self.tools.insert(t.spec.name.clone(), t);
    }

    fn hidden(&self, name: &str) -> bool {
        self.withheld(name) || self.unloaded(name).is_some()
    }

    /// Not offered whatever sets are loaded: denied by the policy, or its permission not granted.
    fn withheld(&self, name: &str) -> bool {
        if self.deny.as_ref().is_some_and(|d| !d(name).is_empty()) {
            return true;
        }
        match (&self.perms, self.tools.get(name).map(|t| t.requires)) {
            (Some(p), Some(Permission::Write)) => !p.allow_file_write,
            (Some(p), Some(Permission::Shell)) => !p.allow_shell_commands,
            _ => false,
        }
    }

    /// The set of the tool named when that set is not loaded.
    fn unloaded(&self, name: &str) -> Option<&str> {
        let loaded = self.loaded.as_ref()?;
        let set = &self.tools.get(name)?.set;
        (!crate::tools::sets::is_loaded(loaded, set)).then_some(set.as_str())
    }

    /// Not in Go: sets this registry would offer tools of, whatever is loaded (`core` and the resource tools' left out),
    /// each with its tools' names in registration order.
    pub fn sets_offered(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for n in self.order.iter().filter(|n| !self.withheld(n)) {
            let set = &self.tools[n].set;
            if crate::tools::sets::listed(set) {
                out.entry(set.clone()).or_default().push(n.clone());
            }
        }
        out
    }

    /// Not in Go: only the tools of these sets (and `core`) are offered from now on; `pending` names the sets whose tools
    /// are not here yet by the start of their names.
    pub fn set_loaded(&mut self, loaded: std::collections::BTreeSet<String>, pending: Vec<(String, String)>) {
        self.loaded = Some(loaded);
        self.pending = pending;
    }

    /// Whether a call of this name would reach an offered tool.
    pub fn offers(&self, name: &str) -> bool {
        self.tools.contains_key(name) && !self.hidden(name)
    }

    /// The offered tool names in registration order.
    /// Every tool held (hidden ones too) and what it needs: what Go's `Get(name).Requires` would answer.
    pub fn requirements(&self) -> std::collections::BTreeMap<String, Permission> {
        self.tools.iter().map(|(n, t)| (n.clone(), t.requires)).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.order.iter().filter(|n| !self.hidden(n)).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.names().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    /// The model-visible definitions in registration order.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.order.iter().filter(|n| !self.hidden(n)).map(|n| self.tools[n].spec.clone()).collect()
    }

    fn list(&self) -> Vec<Tool> {
        self.order.iter().map(|n| self.tools[n].clone()).collect()
    }

    /// Go's `Filter`: None is no restriction; a list (even empty) keeps only the names in it. Unknown names grant nothing.
    pub fn filter(&self, allow: Option<&[String]>) -> Registry {
        match allow {
            None => Registry::new(self.list()),
            Some(allow) => Registry::new(self.order.iter().filter(|n| allow.contains(n)).map(|n| self.tools[n].clone())),
        }
    }

    /// Go's `ForMode`: in plan mode only the read-only tools and exit_plan_mode; outside it everything but exit_plan_mode.
    pub fn for_mode(&self, plan: bool) -> Registry {
        Registry::new(
            self.order
                .iter()
                .filter(|n| {
                    let t = &self.tools[n.as_str()];
                    if n.as_str() == TOOL_EXIT_PLAN_MODE {
                        plan
                    } else if plan {
                        t.class == Class::ReadOnly
                    } else {
                        true
                    }
                })
                .map(|n| self.tools[n].clone()),
        )
    }

    /// Go's `Execute`: never fails; failures are results the model reads. Order: unknown tool, the operator's policy, the
    /// permission gate, the schema, what the tool never does, the approver, the handler (a panic is a result too). Not in
    /// Go: around the handler of every tool stands the watch over what a later Sarina may do, for a tool that only reads
    /// may start a program too.
    pub fn execute(&self, name: &str, args: Option<BTreeMap<String, Any>>, tc: &Context) -> ToolResult {
        self.run(name, args, tc, None)
    }

    /// Go's `ExecuteStream`: Execute for a caller that wants live output; a tool with a stream handler reports through
    /// emit, and its result says `streamed`.
    pub fn execute_stream(&self, name: &str, args: Option<BTreeMap<String, Any>>, tc: &Context, emit: &Emit) -> ToolResult {
        self.run(name, args, tc, Some(emit))
    }

    fn run(&self, name: &str, args: Option<BTreeMap<String, Any>>, tc: &Context, emit: Option<&Emit>) -> ToolResult {
        let Some(t) = self.get(name) else {
            if let Some((_, set)) = self.pending.iter().find(|(start, _)| name.starts_with(start.as_str())) {
                return not_loaded(name, set);
            }
            return ToolResult { name: name.into(), content: format!("unknown tool {}", gotext::quote(name)), ..ToolResult::default() };
        };
        if let Some(deny) = &self.deny {
            let why = deny(name);
            if !why.is_empty() {
                return ToolResult { name: name.into(), content: why, metadata: md("permission_denied"), ..ToolResult::default() };
            }
        }
        if let Err(why) = check_permission(t, &tc.permissions) {
            return ToolResult { name: name.into(), content: why, metadata: md("permission_denied"), ..ToolResult::default() };
        }
        if let Some(set) = self.unloaded(name) {
            return not_loaded(name, set);
        }
        let args = match validate_args(t.spec.parameters.as_ref(), args.unwrap_or_default()) {
            Ok(a) => a,
            Err(e) => {
                return ToolResult {
                    name: name.into(),
                    content: format!("invalid arguments for {name}: {e}"),
                    metadata: md("tool_execution_error"),
                    ..ToolResult::default()
                }
            }
        };
        let streamed = emit.is_some() && t.stream.is_some();
        let internal = |p: Box<dyn std::any::Any + Send>| {
            let what = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            format!("tool {name} failed internally: {what}")
        };
        let refuses = || t.refuses.as_ref().and_then(|refuses| refuses(&args, tc));
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(refuses)) {
            Ok(None) => {}
            Ok(Some(why)) => {
                let mut metadata = md("permission_denied");
                if streamed {
                    metadata.insert("streamed".into(), Any::Bool(true));
                }
                return ToolResult { name: name.into(), content: why, metadata, ..ToolResult::default() };
            }
            // a call that could not be checked does not run
            Err(p) => {
                return ToolResult {
                    name: name.into(),
                    content: internal(p),
                    metadata: md("tool_execution_error"),
                    ..ToolResult::default()
                }
            }
        }
        if let Some(why) = super::marks::refusal(t, &args, tc) {
            return ToolResult { name: name.into(), content: why, metadata: md("tool_execution_error"), ..ToolResult::default() };
        }
        if let (Some(approver), true) = (&tc.approver, needs_approval(t)) {
            let (allow, mut why) = approver(&ApprovalRequest {
                tool: name.into(),
                tool_call_id: tc.tool_call_id.clone(),
                arguments: args.clone(),
                needs: t.requires,
            });
            if !allow {
                if why.is_empty() {
                    why = "the operator did not approve this call".into();
                }
                return ToolResult {
                    name: name.into(),
                    content: format!("denied by the operator: {why}"),
                    metadata: md("permission_denied"),
                    ..ToolResult::default()
                };
            }
        }
        let handler = t.handler.clone();
        let call = || match (emit, &t.stream) {
            (Some(e), Some(st)) => st(&args, tc, e),
            _ => handler(&args, tc),
        };
        let watch = crate::tools::exec::tier_watch(format!("a call of {name}"), tc);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call));
        let streamed = streamed && out.is_ok();
        let out = out.unwrap_or_else(|p| crate::tools::files::fail(internal(p))).with_undone(watch.end());
        let mut metadata = out.metadata;
        if streamed {
            metadata.insert("streamed".into(), Any::Bool(true));
        }
        match out.error {
            Some(e) => {
                let (kind, text) = match e {
                    ToolError::Denied(t) => ("permission_denied", t),
                    ToolError::Failed(t) => ("tool_execution_error", t),
                };
                metadata.insert("error_kind".into(), Any::String(kind.into()));
                ToolResult { name: name.into(), ok: false, content: text, metadata }
            }
            None => ToolResult { name: name.into(), ok: true, content: out.content, metadata },
        }
    }
}

/// Not in Go: the answer to a call of a tool whose set is not loaded (`SARINA_TOOLSETS=auto`): it was not run, and how to
/// load it.
fn not_loaded(name: &str, set: &str) -> ToolResult {
    ToolResult {
        name: name.into(),
        content: format!(
            "{name} was not run: it belongs to the tool set {}, which is not loaded. Call {} with set {} first, then call {name} again.",
            gotext::quote(set),
            crate::tools::sets::LOAD_TOOLS,
            gotext::quote(set)
        ),
        metadata: md(crate::tools::sets::NOT_LOADED),
        ..ToolResult::default()
    }
}

/// Assembles a registry and applies the allowlist on every build, so a rebuild cannot undo it (Go's `Builder`).
#[derive(Clone, Default)]
pub struct Builder {
    /// None = all tools; Some (even empty) = exactly those names
    pub allowlist: Option<Vec<String>>,
    /// the built-in tools and every provider's (Go's stableBuiltins), before `extra`
    pub builtins: Vec<Tool>,
    pub extra: Vec<Tool>,
    /// the per-question tools, after everything else (the cached prompt prefix ends at the first difference)
    pub per_prompt: Vec<Tool>,
    /// keeps only these names (empty = none); can only remove what the allowlist left
    pub narrow: Option<Vec<String>>,
    /// read-only tools plus exit_plan_mode
    pub plan_mode: bool,
    pub deny: Option<Deny>,
    /// tools whose permission is not granted are not offered (a call that arrives anyway is still refused by the gate)
    pub perms: Option<Permissions>,
    /// Not in Go: the session's tool sets with `SARINA_TOOLSETS=auto` ([`crate::tools::sets::Choice`]); None offers
    /// every set, as Go did
    pub sets: Option<Arc<crate::tools::sets::Choice>>,
}

impl Builder {
    pub fn build(&self) -> Registry {
        let started = self.sets.as_ref().map(|c| c.started_tools()).unwrap_or_default();
        let mut reg = Registry::new(self.builtins.iter().chain(&self.extra).chain(&started).chain(&self.per_prompt).cloned());
        reg = reg.filter(self.allowlist.as_deref());
        if let Some(n) = &self.narrow {
            reg = reg.filter(Some(n));
        }
        reg = reg.for_mode(self.plan_mode);
        reg.perms = self.perms.clone();
        reg.deny = self.deny.clone();
        if let Some(c) = &self.sets {
            c.apply(&mut reg);
        }
        reg
    }
}
