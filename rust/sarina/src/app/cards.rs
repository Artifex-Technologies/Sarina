//! Go: `gui/run.go` (`clip`, `summarize`, `riskFor`, `expandPastes`): what an approval card says about a tool call, and
//! the prompt's pasted texts put back; moved from `gui/run.rs` (SAR-138), so the console and the app host say the same.
//! Not Go's: [`effect`], [`choices`] and [`workspace_write`], the app host's rule for what a card may offer.
//!
//! The rule (decided 2026-12-10): a tool whose effect is read is never asked about (the registry asks only for a tool
//! that needs a permission or changes state, and the secret guards stay in the tools); a file write inside the
//! workspace may be allowed for the rest of the task (the run); a write outside it, a shell command, and anything else
//! that changes state or leaves the machine is asked every time. Nothing here reads a setting or a tier: no switch can
//! widen it.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::goany::Any;
use crate::gotext;
use crate::tools::registry::{ApprovalRequest, Class, Permission};

/// Go's `clip`: at most `n` characters, "..." after a cut.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push_str("...");
    out
}

/// Go's `summarize`.
pub fn summarize(tool: &str, args: &BTreeMap<String, Any>) -> String {
    if let (Some(Any::String(c)), "bash") = (args.get("command"), tool) {
        return format!("run: {}", clip(c, 300));
    }
    if let Some(Any::String(p)) = args.get("path") {
        return format!("{tool} on {p}");
    }
    let parts: Vec<String> = args.iter().map(|(k, v)| format!("{k}={}", clip(&crate::session::sprint(v), 60))).collect();
    clip(&format!("{tool}({})", parts.join(", ")), 300)
}

/// Go's `riskFor`.
pub fn risk_for(req: &ApprovalRequest, root: &str) -> String {
    match req.needs {
        Permission::Shell => {
            if let Some(Any::String(c)) = req.arguments.get("command") {
                let v = crate::tools::destructive::check_destructive(c.as_bytes(), root.as_bytes());
                if v.blocked {
                    return format!("high: this command could cause damage ({})", gotext::lossy(&v.reason));
                }
            }
            "high: runs a command on your computer".into()
        }
        Permission::Write => "medium: changes files or saved data".into(),
        _ => "medium: changes something outside this conversation".into(),
    }
}

static PASTE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[Pasted text #([0-9]+)[^\]]*\]").expect("paste pattern"));

/// Go's `expandPastes`.
pub fn expand_pastes(prompt: &str, contents: &BTreeMap<String, String>) -> String {
    if contents.is_empty() {
        return prompt.to_owned();
    }
    PASTE_RE
        .replace_all(prompt, |c: &regex::Captures| match contents.get(&c[1]) {
            Some(t) if !t.is_empty() => t.clone(),
            _ => c[0].to_owned(),
        })
        .into_owned()
}

/// Whether a run that carries on `resume` (None: a new conversation) leaves the conversation the console has open.
pub fn takes_up_another(open: &str, resume: Option<&str>) -> bool {
    !open.is_empty() && resume != Some(open)
}

/// The tools a grant for the rest of a task can cover: the two that write one named file. Every other writing tool
/// (the vault, memory, the forge, a to-do list) is asked about every time.
pub const FILE_WRITE_TOOLS: &[&str] = &["write_file", "edit_file"];

/// What a call does, as the app shows it: `read`, `write`, `shell`, or `other` (a tool that changes state or reaches
/// beyond the machine without needing the write or shell permission, and any tool whose class is not known, such as
/// an MCP server's).
pub fn effect(name: &str, needs: Option<Permission>) -> &'static str {
    match needs {
        Some(Permission::Shell) => "shell",
        Some(Permission::Write) => "write",
        _ => match crate::tools::defs::definition(name).map(|d| d.class) {
            Some(Class::ReadOnly | Class::PlanControl) => "read",
            _ => "other",
        },
    }
}

/// Where a run's writes are judged: the workspace and Sarina's own folders. Built once per run by the app host.
#[derive(Clone, Debug)]
pub struct Scope {
    root: String,
    /// The workspace may take a grant for the rest of the task: it is not `/`, the home folder or above it.
    root_ok: bool,
    /// Sarina's own state, session, vault and config folders, resolved.
    own: Vec<Vec<u8>>,
}

impl Scope {
    /// `root` the workspace, `home` the account's home folder, `own` Sarina's own folders (see [`own_folders`]).
    pub fn new(root: &str, home: &str, own: &[String]) -> Scope {
        let rr = crate::service::resolve(root);
        let root_ok = !root.is_empty() && rr != b"/" && (home.is_empty() || !under(&rr, &crate::service::resolve(home)));
        let own = own.iter().filter(|o| !o.is_empty()).map(|o| crate::service::resolve(o)).collect();
        Scope { root: root.to_owned(), root_ok, own }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// The path a call names, absolute (relative ones against the workspace); None when there is none usable.
    fn target(&self, req: &ApprovalRequest) -> Option<String> {
        let Some(Any::String(p)) = req.arguments.get("path") else { return None };
        if p.is_empty() || p.contains('\0') || self.root.is_empty() {
            return None;
        }
        Some(if crate::gopath::is_abs(p.as_bytes()) {
            p.clone()
        } else {
            gotext::lossy(&crate::gopath::join(&[self.root.as_bytes(), p.as_bytes()]))
        })
    }

    /// Whether a resolved path is in one of Sarina's own folders.
    fn owned(&self, resolved: &[u8]) -> bool {
        self.own.iter().any(|o| under(o, resolved))
    }
}

/// `p` is `root` or below it (both already absolute and clean).
fn under(root: &[u8], p: &[u8]) -> bool {
    match crate::gopath::rel(root, p) {
        Ok(rel) => rel == b"." || (rel != b".." && !rel.starts_with(b"../") && !crate::gopath::is_abs(&rel)),
        Err(_) => false,
    }
}

/// The path below `root` in parts, or None when it is not below it; `root` itself has no parts.
fn below(root: &[u8], p: &[u8]) -> Option<Vec<Vec<u8>>> {
    if !under(root, p) {
        return None;
    }
    let rel = crate::gopath::rel(root, p).ok()?;
    if rel == b"." {
        return Some(Vec::new());
    }
    Some(rel.split(|&b| b == b'/').map(<[u8]>::to_vec).collect())
}

/// Sarina's own folders for [`Scope::new`]: her config, state and data folders under the home folder (and the XDG
/// ones), the system ones, the vault, the agents folder, the council file's folder, and the session and scratch folders
/// a run uses (`extra`). A write into any of them is never covered by a grant, wherever the workspace is.
pub fn own_folders(home: &str, getenv: &dyn Fn(&str) -> String, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if !home.is_empty() {
        for d in [".sarina", ".config/labyrinth", ".config/sarina", ".local/state/sarina", ".local/share/sarina"] {
            v.push(format!("{home}/{d}"));
        }
    }
    for (var, sub) in
        [("XDG_CONFIG_HOME", "labyrinth"), ("XDG_CONFIG_HOME", "sarina"), ("XDG_STATE_HOME", "sarina"), ("XDG_DATA_HOME", "sarina")]
    {
        let b = getenv(var);
        if crate::gopath::is_abs(b.as_bytes()) {
            v.push(format!("{b}/{sub}"));
        }
    }
    v.push("/var/lib/sarina".into());
    v.push("/etc/sarina".into());
    for var in ["SARINA_VAULT", "SARINA_SESSION_DIR", "SARINA_AGENTS_DIR"] {
        v.push(getenv(var));
    }
    let council = getenv("SARINA_COUNCIL_FILE");
    if !council.is_empty() {
        v.push(gotext::lossy(&crate::gopath::dir(council.as_bytes())));
    }
    v.extend(extra.iter().map(|e| e.to_string()));
    v.retain(|d| crate::gopath::is_abs(d.as_bytes()));
    v
}

/// Whether a call may be covered by a grant for the rest of the task: one of [`FILE_WRITE_TOOLS`], its `path` (relative
/// to the workspace, or absolute) inside the workspace with links followed, and none of these:
/// - the workspace is `/`, the home folder, or above it, or is itself a link (as when one was put in its place);
/// - a part of the path below the workspace begins with `.` (`.git/hooks`, `.config`, ...), as given or resolved;
/// - the target exists and is not a plain file, or may be run (any execute bit);
/// - the target, resolved, is in one of Sarina's own folders.
///
/// The offer of `allow_task` and each later write under it both come through here.
pub fn workspace_write(req: &ApprovalRequest, scope: &Scope) -> bool {
    if req.needs != Permission::Write || !FILE_WRITE_TOOLS.contains(&req.tool.as_str()) || !scope.root_ok {
        return false;
    }
    let Some(abs) = scope.target(req) else { return false };
    let dotted = |parts: &[Vec<u8>]| parts.iter().any(|c| c.first() == Some(&b'.'));
    // as given: the path, cleaned, below the workspace as written
    let (Ok(root_abs), Ok(given)) = (crate::gopath::abs(scope.root.as_bytes()), crate::gopath::abs(abs.as_bytes())) else {
        return false;
    };
    match below(&root_abs, &given) {
        Some(parts) if !parts.is_empty() && !dotted(&parts) => {}
        _ => return false,
    }
    // resolved: links followed; the workspace itself must not be a link (one put in its place after the host chose it
    // could lead anywhere below the home folder)
    let rroot = crate::service::resolve(&scope.root);
    if rroot != root_abs {
        return false;
    }
    let resolved = crate::service::resolve(&abs);
    match below(&rroot, &resolved) {
        Some(parts) if !parts.is_empty() && !dotted(&parts) => {}
        _ => return false,
    }
    if scope.owned(&resolved) {
        return false;
    }
    match std::fs::metadata(&abs) {
        Ok(m) => {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.permissions().mode() & 0o111 == 0
        }
        // missing: fine, unless a link is there that leads nowhere yet
        Err(e) => e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(&abs).is_err(),
    }
}

/// Whether a call changes Sarina's own settings: it writes into one of her own folders, or names `sarina.env`.
pub fn touches_own(req: &ApprovalRequest, scope: &Scope) -> bool {
    let names_env = req.arguments.values().any(|v| matches!(v, Any::String(t) if t.contains("sarina.env")));
    names_env || (req.needs == Permission::Write && scope.target(req).is_some_and(|t| scope.owned(&crate::service::resolve(&t))))
}

/// The app's risk line: [`risk_for`], except a call that changes Sarina's own settings says so.
pub fn risk(req: &ApprovalRequest, scope: &Scope) -> String {
    if touches_own(req, scope) {
        return "high: changes Sarina's own settings".into();
    }
    risk_for(req, &scope.root)
}

/// The answers a tool card offers: `allow_task` only for what [`workspace_write`] lets a grant cover.
pub fn choices(req: &ApprovalRequest, scope: &Scope) -> &'static [&'static str] {
    if workspace_write(req, scope) {
        &["allow_once", "allow_task", "deny"]
    } else {
        &["allow_once", "deny"]
    }
}

/// The answers a plan card offers.
pub const PLAN_CHOICES: &[&str] = &[crate::agent::run::PLAN_APPROVE, crate::agent::run::PLAN_REVISE, crate::agent::run::PLAN_REJECT];

#[cfg(test)]
mod tests {
    use super::*;

    fn req(tool: &str, needs: Permission, args: &[(&str, Any)]) -> ApprovalRequest {
        ApprovalRequest {
            tool: tool.into(),
            tool_call_id: String::new(),
            arguments: args.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            needs,
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(clip("abcdef", 3), "abc...");
        let mut m = BTreeMap::new();
        m.insert("1".to_owned(), "first".to_owned());
        assert_eq!(expand_pastes("a [Pasted text #1 +2 lines] [Pasted text #2]", &m), "a first [Pasted text #2]");
        let mut args = BTreeMap::new();
        args.insert("b".to_owned(), Any::Number(5.0));
        args.insert("a".to_owned(), Any::String("x".into()));
        assert_eq!(summarize("t", &args), "t(a=x, b=5)");
    }

    fn s(v: &str) -> Any {
        Any::String(v.into())
    }

    fn w(path: &str) -> ApprovalRequest {
        req("write_file", Permission::Write, &[("path", s(path))])
    }

    /// A made-up home with a workspace below it, a folder outside, and Sarina's own folders; removed when dropped.
    struct Tree {
        top: std::path::PathBuf,
    }

    impl Tree {
        fn new(name: &str) -> Tree {
            let top = std::env::temp_dir().join(format!("sarina-app-cards-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&top);
            for d in [
                "home/ws/sub",
                "home/ws/.git/hooks",
                "home/ws/vault",
                "home/outside",
                "home/.sarina",
                "home/.config/labyrinth",
                "home/.ssh",
            ] {
                std::fs::create_dir_all(top.join(d)).unwrap();
            }
            std::fs::write(top.join("home/ws/plain.txt"), "x").unwrap();
            std::fs::write(top.join("home/ws/run.sh"), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(top.join("home/ws/run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o744)).unwrap();
            Tree { top }
        }

        fn p(&self, rel: &str) -> String {
            self.top.join(rel).to_string_lossy().into_owned()
        }

        fn link(&self, target: &str, at: &str) {
            std::os::unix::fs::symlink(self.top.join(target), self.top.join(at)).unwrap();
        }

        /// The scope of a run in `home/ws`, its vault at `home/ws/vault`.
        fn scope(&self) -> Scope {
            let home = self.p("home");
            let vault = self.p("home/ws/vault");
            let env = move |k: &str| if k == "SARINA_VAULT" { vault.clone() } else { String::new() };
            Scope::new(&self.p("home/ws"), &home, &own_folders(&home, &env, &[]))
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.top);
        }
    }

    /// Only a file write inside the workspace is offered for the rest of the task: not one outside it (absolute, by
    /// `..`, or through a link that leads out), not another writing tool, not a shell command, not a tool that changes
    /// state without a permission.
    #[test]
    fn the_task_grant_is_offered_for_workspace_file_writes_only() {
        let t = Tree::new("only");
        t.link("home/outside", "home/ws/out");
        let sc = t.scope();
        let inside_abs = t.p("home/ws/sub/new.txt");
        for (r, want) in [
            (w("a.txt"), true),
            (req("edit_file", Permission::Write, &[("path", s("sub/b.txt"))]), true),
            (w(&inside_abs), true),
            (w("plain.txt"), true),
            (w("../outside/x"), false),
            (w("/etc/passwd"), false),
            (w("out/x"), false),
            (w(""), false),
            (w("."), false),
            (req("write_file", Permission::Write, &[("path", Any::Number(1.0))]), false),
            (req("write_file", Permission::Write, &[]), false),
            (req("vault_write", Permission::Write, &[("path", s("a.md"))]), false),
            (req("memory_add", Permission::Write, &[("content", s("x"))]), false),
            (req("bash", Permission::Shell, &[("command", s("ls"))]), false),
            (req("write_file", Permission::None, &[("path", s("a.txt"))]), false),
        ] {
            assert_eq!(workspace_write(&r, &sc), want, "{r:?}");
            assert_eq!(choices(&r, &sc).contains(&"allow_task"), want, "{r:?}");
            assert!(choices(&r, &sc).contains(&"allow_once") && choices(&r, &sc).contains(&"deny"));
        }
        assert!(!workspace_write(&w("a.txt"), &Scope::new("", "", &[])));
    }

    /// (a) A workspace that is the home folder, above it, or `/` takes no grant at all.
    #[test]
    fn no_grant_in_the_home_folder_or_above_it() {
        let t = Tree::new("home");
        let home = t.p("home");
        for root in [home.clone(), t.p(""), "/".to_owned(), format!("{home}/ws/..")] {
            let sc = Scope::new(&root, &home, &[]);
            assert!(!workspace_write(&w("a.txt"), &sc), "{root}");
            assert_eq!(choices(&w("a.txt"), &sc), &["allow_once", "deny"], "{root}");
        }
        // a link to the home folder used as the workspace is the home folder
        t.link("home", "home-link");
        assert!(!workspace_write(&w("a.txt"), &Scope::new(&t.p("home-link"), &home, &[])));
        assert!(workspace_write(&w("a.txt"), &Scope::new(&t.p("home/ws"), &home, &[])));
    }

    /// A workspace that is a link, or has been made one since the run's scope was built (a folder swapped for a link
    /// to another folder below the home folder), takes no grant.
    #[test]
    fn no_grant_when_the_workspace_is_a_link() {
        let t = Tree::new("wslink");
        t.link("home/outside", "home/ws-link");
        let home = t.p("home");
        assert!(!workspace_write(&w("a.txt"), &Scope::new(&t.p("home/ws-link"), &home, &[])));
        let sc = t.scope();
        assert!(workspace_write(&w("a.txt"), &sc));
        std::fs::rename(t.top.join("home/ws"), t.top.join("home/ws-was")).unwrap();
        t.link("home/outside", "home/ws");
        assert!(!workspace_write(&w("a.txt"), &sc));
        assert_eq!(choices(&w("a.txt"), &sc), &["allow_once", "deny"]);
    }

    /// (b) No part of the path below the workspace may begin with `.`, as given or resolved.
    #[test]
    fn no_grant_for_a_dotted_path() {
        let t = Tree::new("dot");
        t.link("home/ws/.git", "home/ws/git");
        t.link("home/ws/sub", "home/ws/.sub");
        let sc = t.scope();
        for p in [".git/hooks/pre-commit", "sub/.env", ".config/x", "git/hooks/pre-commit", ".sub/a.txt", "./.git/config"] {
            assert!(!workspace_write(&w(p), &sc), "{p}");
        }
        assert!(workspace_write(&w("sub/a.txt"), &sc));
        assert!(workspace_write(&w("./sub/a.txt"), &sc));
    }

    /// (c) A target that exists must be a plain file nobody may run.
    #[test]
    fn no_grant_for_a_folder_or_a_program() {
        let t = Tree::new("kind");
        t.link("home/ws/run.sh", "home/ws/run-link");
        t.link("home/ws/sub", "home/ws/sub-link");
        t.link("home/ws/nowhere-yet", "home/ws/dangling");
        let sc = t.scope();
        for p in ["sub", "run.sh", "run-link", "sub-link", "dangling"] {
            assert!(!workspace_write(&w(p), &sc), "{p}");
        }
        assert!(workspace_write(&w("plain.txt"), &sc));
    }

    /// (d) Sarina's own folders are never covered, even inside the workspace, and a write there or one naming
    /// sarina.env says it changes her settings.
    #[test]
    fn no_grant_in_sarinas_own_folders() {
        let t = Tree::new("own");
        t.link("home/ws/vault", "home/ws/notes");
        t.link("home/.sarina", "home/ws/agent-config");
        t.link("home/.config/labyrinth", "home/ws/labyrinth");
        t.link("home/.ssh", "home/ws/keys");
        let sc = t.scope();
        for p in ["vault/a.md", "notes/a.md", "agent-config/council.json", "labyrinth/sarina.env", "keys/authorized_keys"] {
            assert!(!workspace_write(&w(p), &sc), "{p}");
        }
        let high = "high: changes Sarina's own settings";
        for p in ["vault/a.md", "notes/a.md", "agent-config/council.json", "labyrinth/sarina.env", "sub/sarina.env"] {
            assert_eq!(risk(&w(p), &sc), high, "{p}");
        }
        assert_eq!(risk(&w(&t.p("home/.config/labyrinth/sarina.env")), &sc), high);
        assert_eq!(
            risk(&req("bash", Permission::Shell, &[("command", s("echo SARINA_ACCESS_TIER=3 >> ~/.config/labyrinth/sarina.env"))]), &sc),
            high
        );
        assert_eq!(risk(&w("sub/a.txt"), &sc), "medium: changes files or saved data");
        assert_eq!(risk(&req("bash", Permission::Shell, &[("command", s("ls"))]), &sc), "high: runs a command on your computer");
        // the own folders: config, state, the session folders a run names, the XDG ones
        let env = |k: &str| match k {
            "XDG_CONFIG_HOME" => "/x/cfg".to_owned(),
            "SARINA_COUNCIL_FILE" => "/x/c/council.json".to_owned(),
            _ => String::new(),
        };
        let own = own_folders("/h", &env, &["/x/sessions", ""]);
        for d in ["/h/.sarina", "/h/.config/labyrinth", "/x/cfg/labyrinth", "/x/c", "/x/sessions", "/var/lib/sarina"] {
            assert!(own.iter().any(|o| o == d), "{d} in {own:?}");
        }
        assert!(own.iter().all(|o| o.starts_with('/')));
    }

    #[test]
    fn effects() {
        assert_eq!(effect("bash", Some(Permission::Shell)), "shell");
        assert_eq!(effect("write_file", Some(Permission::Write)), "write");
        assert_eq!(effect("read_file", Some(Permission::None)), "read");
        assert_eq!(effect("mcp__made_up__tool", Some(Permission::None)), "other");
        assert_eq!(effect("mcp__made_up__tool", None), "other");
    }
}
