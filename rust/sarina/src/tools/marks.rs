//! Not in Go: the marks that stand for a secret value hidden from the model (`agent::secrets::Known`, the redactor) are
//! not the file's text. An edit or a file written from what the model was shown would put the mark where the password
//! was, and a command would use it as one, so such a call is refused before anybody is asked about it.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::files::{arg_str, edit_loop_error, read_bounded};
use super::fsutil::{resolve_for_write, resolve_in_root};
use super::private::private_guard;
use super::registry::{Class, Context, Tool};
use super::secret::secret_guard;
use crate::goany::Any;
use crate::goregexp;
use crate::gotext::lossy;

/// A mark, or the answers' `[hidden]` (1) as the value of a credential's setting; alone it may be a style sheet's.
static MARK: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(
        r#"\[REDACTED:[a-z]+\]|(?i:pass(?:word|wd|phrase)?|pwd|secret|token|key|credential|auth)[A-Za-z0-9_.\-]*\\*["']?[ \t]*[:=][ \t]*\\*["']?(\[hidden\])"#,
    )
    .expect("mark pattern")
});

/// How often each mark stands in `text`.
fn marks(text: &str) -> BTreeMap<&str, usize> {
    let mut out = BTreeMap::new();
    for c in MARK.captures_iter(text) {
        if let Some(m) = c.get(1).or(c.get(0)) {
            *out.entry(m.as_str()).or_insert(0) += 1;
        }
    }
    out
}

/// A mark `new` holds more often than `old`.
fn added<'a>(old: &str, new: &'a str) -> Option<&'a str> {
    let old = marks(old);
    marks(new).into_iter().find(|(mark, n)| old.get(mark).copied().unwrap_or(0) < *n).map(|(mark, _)| mark)
}

/// The text of the file a write or an edit is for; "" where there is none. None: the tool refuses the path itself.
fn file_text(tool: &str, given: &str, path: &[u8]) -> Option<String> {
    let verb = if tool == "edit_file" { "edit" } else { "write" };
    secret_guard(given, path, verb).and_then(|_| private_guard(given, path, verb)).ok()?;
    match std::fs::metadata(crate::gopath::os_path(path)) {
        Ok(m) if m.is_file() => read_bounded(path).ok().map(|b| lossy(&b)),
        Ok(_) => None,
        Err(_) => Some(String::new()),
    }
}

/// Why a call that changes something may not run with these arguments, or None. Sarina's own lists (tasks, the plan) may
/// hold a mark. A file that has such marks itself keeps them: only one more than it has is refused.
pub fn refusal(t: &Tool, args: &BTreeMap<String, Any>, tc: &Context) -> Option<String> {
    let name = t.spec.name.as_str();
    if t.class != Class::Mutating || matches!(name, "task_create" | "task_update" | "todo_write" | "update_plan") {
        return None;
    }
    if !matches!(name, "write_file" | "edit_file") {
        let mut todo: Vec<&Any> = args.values().collect();
        while let Some(v) = todo.pop() {
            match v {
                Any::String(text) => {
                    if let Some(mark) = added("", text) {
                        return Some(format!(
                            "refused: this call holds {mark}, which only stands for a secret value that is hidden from you. The mark itself \
                             would be used in its place. Leave the value out, or give the user the command or text and let them fill it in"
                        ));
                    }
                }
                Any::Array(items) => todo.extend(items),
                Any::Object(members) => todo.extend(members.values()),
                _ => {}
            }
        }
        return None;
    }
    let given = arg_str(args, "path");
    let (old, new) = (arg_str(args, "old_text"), arg_str(args, if name == "edit_file" { "new_text" } else { "content" }));
    if marks(&old).is_empty() && marks(&new).is_empty() {
        return None;
    }
    let path = if name == "edit_file" { resolve_in_root(&tc.root, &given) } else { resolve_for_write(&tc.root, &given) }.ok()?;
    let there = file_text(name, &given, &path)?;
    let shown = added("", &old).filter(|_| !there.contains(&old));
    let mark = shown.or_else(|| added(if name == "edit_file" { &old } else { &there }, &new))?;
    // an attempt like any other edit that fails: the same one again and again is stopped
    let (n, stop) = tc.state.attempt(&path);
    if stop {
        return Some(edit_loop_error(&given, n));
    }
    Some(format!(
        "refused: {mark} isn't text of {given}. It stands for a secret value that is hidden from you, and writing it would replace \
         the value with the mark. Nothing was changed. Use edit_file on lines without a hidden value, or tell the user what to \
         change there themselves"
    ))
}
