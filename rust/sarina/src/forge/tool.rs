//! Go: `forge/tool.go`: forge_list, forge_write and forge_run (offered only with SARINA_FORGE=on; no tool approves an
//! agent), and the owner's commands forge-list, forge-approve (at a terminal only) and forge-remove.

use super::{hash_of, Files, Manifest, Runner, Store};
use crate::goany::Any;
use crate::goctx::Ctx;
use crate::gojson;
use crate::gopath;
use crate::tools::defs::tool;
use crate::tools::files::{arg_str, fail};
use crate::tools::registry::{Output, Tool};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Go's `Enabled`.
pub fn enabled() -> bool {
    std::env::var("SARINA_FORGE").is_ok_and(|v| v == "on")
}

/// Go's `DefaultStore`: SARINA_FORGE_DIR and SARINA_FORGE_STATE, or the folders under the home.
pub fn default_store() -> Store {
    let home = crate::testguard::home();
    let mut dir = std::env::var("SARINA_FORGE_DIR").unwrap_or_default();
    let mut state = std::env::var("SARINA_FORGE_STATE").unwrap_or_default();
    if dir.is_empty() {
        dir = crate::gotext::lossy(&gopath::join(&[home.as_bytes(), b".local", b"share", b"sarina", b"forge", b"agents"]));
    }
    if state.is_empty() {
        state = crate::gotext::lossy(&gopath::join(&[home.as_bytes(), b".local", b"state", b"sarina", b"forge"]));
    }
    Store::new(&dir, &state)
}

/// Go's `profile`.
fn profile() -> String {
    match std::env::var("SARINA_FORGE_PROFILE") {
        Ok(p) if !p.is_empty() => p,
        _ => "agent-run".into(),
    }
}

/// Go's `limboRunner`.
struct LimboRunner;

impl Runner for LimboRunner {
    fn run_bundle(&self, ctx: &Ctx, profile: &str, command: &str, bundle: &[u8], timeout: i64) -> Result<(String, bool), String> {
        let getenv = |k: &str| std::env::var(k).unwrap_or_default();
        let run = crate::limbo::Client::default().validate_bundle(ctx, profile, command, bundle, timeout, &getenv).map_err(|e| e.0)?;
        Ok((run.as_text(), run.infrastructure_failure()))
    }
}

fn md(pairs: Vec<(&str, &str)>) -> BTreeMap<String, Any> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), Any::String(v.to_string()))).collect()
}

/// Go's `unescapeFlat`: a whole file written on one line with `\n` as two characters gets real line breaks (and tabs).
pub fn unescape_flat(content: &str) -> String {
    if content.contains('\n') || content.matches("\\n").count() < 2 {
        return content.to_string();
    }
    crate::insight::replace_once(content, &[("\\n", "\n"), ("\\t", "\t")])
}

/// Go's `Tools`: the three forge tools with SARINA_FORGE=on, sharing one store.
pub fn tools() -> Vec<Tool> {
    if !enabled() {
        return Vec::new();
    }
    tools_with(default_store())
}

/// The three forge tools on a given store (the tests': a made-up one).
pub fn tools_with(store: Store) -> Vec<Tool> {
    let s = Arc::new(store);
    let (s1, s2, s3) = (s.clone(), s.clone(), s);
    vec![
        tool(
            "forge_list",
            Arc::new(move |_, _| {
                let names = match s1.list() {
                    Ok(n) => n,
                    Err(e) => return fail(e),
                };
                if names.is_empty() {
                    return Output { content: "No agents yet.".into(), metadata: md(vec![("action", "forge_list")]), error: None };
                }
                let mut b = String::new();
                for n in names {
                    match s1.load(&n) {
                        Err(e) => b += &format!("{n}: unusable ({e})\n"),
                        Ok((m, _)) => b += &format!("{n} [{}]: {} (approved by the owner: {})\n", m.language, m.purpose, s1.approved(&n)),
                    }
                }
                Output { content: b.trim_end_matches('\n').into(), metadata: md(vec![("action", "forge_list")]), error: None }
            }),
        ),
        tool(
            "forge_write",
            Arc::new(move |a, _| {
                let mut files: Files = BTreeMap::new();
                if let Some(Any::Array(list)) = a.get("files") {
                    for f in list {
                        let Any::Object(fm) = f else { continue };
                        let p = arg_str(fm, "path");
                        if !p.is_empty() {
                            files.insert(p, unescape_flat(&arg_str(fm, "content")).into_bytes());
                        }
                    }
                }
                let m = Manifest {
                    name: arg_str(a, "name"),
                    purpose: arg_str(a, "purpose"),
                    language: arg_str(a, "language"),
                    command: arg_str(a, "command"),
                    timeout_seconds: 0,
                };
                match s2.create(&m, &files) {
                    Err(e) => fail(e),
                    Ok(h) => {
                        // Not in Go: the files written, as the agent's folder names them, so the session's history has
                        // them and an answer that says "I created main.py" is known to be true
                        let mut metadata = md(vec![("action", "forge_write"), ("agent", &m.name), ("hash", &h)]);
                        metadata.insert("changed_paths".into(), Any::Array(files.keys().map(|p| Any::String(p.clone())).collect()));
                        Output {
                            content: format!(
                                "Agent {} written ({} files, hash {}). It has not run anywhere. Run it with forge_run; the owner approves it with forge-approve.",
                                m.name,
                                files.len(),
                                &h[..12]
                            ),
                            metadata,
                            error: None,
                        }
                    }
                }
            }),
        ),
        tool(
            "forge_run",
            Arc::new(move |a, tc| {
                let name = arg_str(a, "name");
                match s3.run_with_input(&tc.ctx, &LimboRunner, &name, &profile(), &arg_str(a, "input")) {
                    Err(e) => fail(e),
                    Ok(text) => Output { content: text, metadata: md(vec![("action", "forge_run"), ("agent", &name)]), error: None },
                }
            }),
        ),
    ]
}

/// `sarina forge-list [--json]`.
pub fn list_command(env: &mut crate::cli::Env, args: &[String]) -> i32 {
    let s = default_store();
    let listed = s.list();
    if args.len() == 1 && args[0] == "--json" {
        let mut rows = Vec::new();
        for n in listed.as_deref().unwrap_or_default() {
            let js = |v: &str| {
                let mut o = String::new();
                gojson::write_str(&mut o, v, true);
                o
            };
            let fields: Vec<(&str, String)> = match s.load(n) {
                Err(e) => vec![
                    ("name", js(n)),
                    ("language", js("")),
                    ("purpose", js("")),
                    ("command", js("")),
                    ("files", "0".into()),
                    ("hash", js("")),
                    ("approved", "false".into()),
                    ("problem", js(&e)),
                ],
                Ok((m, files)) => vec![
                    ("name", js(n)),
                    ("language", js(&m.language)),
                    ("purpose", js(&m.purpose)),
                    ("command", js(&m.command)),
                    ("files", files.len().to_string()),
                    ("hash", js(&hash_of(&m, &files)[..12])),
                    ("approved", s.approved(n).to_string()),
                ],
            };
            let mut row = String::from("{");
            row += &fields.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect::<Vec<_>>().join(",");
            row.push('}');
            rows.push(row);
        }
        env.println(&format!("[{}]", rows.join(",")));
        return 0;
    }
    let names = match listed {
        Ok(n) => n,
        Err(e) => {
            env.println(&e);
            return 1;
        }
    };
    if names.is_empty() {
        env.println("There are no agents yet.");
    }
    for n in names {
        match s.load(&n) {
            Err(e) => env.println(&format!("{n}: can't be used ({e})")),
            // the purpose is a model's text: on its one line, with nothing hidden
            Ok((m, _)) => {
                env.println(&format!("{n} [{}] approved={}: {}", m.language, s.approved(&n), crate::gotext::visible_line(&m.purpose)))
            }
        }
    }
    0
}

/// Whether standard input is a character device (Go's `os.ModeCharDevice` on `os.Stdin`).
fn stdin_is_char_device() -> bool {
    // SAFETY: fstat on descriptor 0 into a zeroed stat buffer of the right type.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(0, &mut st) }) == 0 && (st.st_mode & libc::S_IFMT) == libc::S_IFCHR
}

/// What forge-approve shows before the owner's yes: everything the agent is. Not Go's (it wrote the files as they
/// were): the purpose, the command and every file are a model's text, so each goes through [`gotext::visible`] (the
/// purpose and the command, which have a line each, through [`gotext::visible_line`]). An escape sequence in a file
/// cannot take lines off the screen or reorder the code that is being approved, and a purpose cannot write a second
/// "Starts with" line. Bytes that are not UTF-8 show as U+FFFD. Every part that is not shown as it is is named under
/// the files, so code that spells `\x0d` out is not taken for code that holds the character. The hash is of the files
/// as they are.
pub fn approval_text(m: &Manifest, files: &Files, hash: &str) -> String {
    use crate::gotext::{visible, visible_line};
    let mut changed = Vec::new();
    let mut part = |what: &str, text: &str, shown: String| {
        if shown != text {
            changed.push(what.to_owned());
        }
        shown
    };
    let purpose = part("the purpose", &m.purpose, visible_line(&m.purpose));
    let command = part("the command", &m.command, visible_line(&m.command));
    let mut out = format!("Agent {} [{}]\nPurpose: {purpose}\nStarts with: {command}\n\n", m.name, m.language);
    let mut not_text = Vec::new();
    for (k, body) in files {
        let text = crate::gotext::lossy(body);
        if std::str::from_utf8(body).is_err() {
            not_text.push(k.as_str());
        }
        out += &format!("===== {k} =====\n{}\n", part(k, &text, visible(&text)));
    }
    if !changed.is_empty() {
        out += &format!(
            "\nThese parts contain characters that don't show in a terminal: {}\nThey're written out above, like \\x1b or \\u{{202e}}. A backslash in the text itself is shown twice there.\n",
            changed.join(", ")
        );
    }
    if !not_text.is_empty() {
        out += &format!("\nThese files contain bytes that aren't text, shown as U+FFFD: {}\n", not_text.join(", "));
    }
    out + &format!("\nVersion {}\nApprove exactly this version? To approve it, type yes: ", &hash[..12])
}

/// `sarina forge-approve NAME`: everything the agent is, then the owner types yes at a terminal.
pub fn approve_command(env: &mut crate::cli::Env, args: &[String]) -> i32 {
    if args.len() != 1 {
        env.eprintln("usage: sarina forge-approve NAME");
        return 2;
    }
    if !stdin_is_char_device() {
        env.eprintln("forge-approve only works in a terminal, because a program can't answer for you.");
        return 2;
    }
    let s = default_store();
    let (m, files) = match s.load(&args[0]) {
        Ok(x) => x,
        Err(e) => {
            env.eprintln(&e);
            return 1;
        }
    };
    let hash = hash_of(&m, &files);
    env.stdout.extend_from_slice(approval_text(&m, &files, &hash).as_bytes());
    env.flush();
    let mut line = Vec::new();
    {
        use std::io::Read;
        let mut byte = [0u8; 1];
        let mut stdin = std::io::stdin().lock();
        while let Ok(1) = stdin.read(&mut byte) {
            line.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
    }
    if crate::gotext::trim_space(&crate::gotext::lossy(&line)) != "yes" {
        env.println("You didn't type yes, so nothing was approved.");
        return 1;
    }
    if let Err(e) = s.approve(&m.name, &hash) {
        env.eprintln(&e);
        return 1;
    }
    env.println("Approved. If the agent changes, you have to approve it again.");
    0
}

/// `sarina forge-remove NAME`.
pub fn remove_command(env: &mut crate::cli::Env, args: &[String]) -> i32 {
    if args.len() != 1 {
        env.eprintln("usage: sarina forge-remove NAME");
        return 2;
    }
    if let Err(e) = default_store().remove(&args[0]) {
        env.eprintln(&e);
        return 1;
    }
    env.println(&format!("Removed {}.", args[0]));
    0
}
