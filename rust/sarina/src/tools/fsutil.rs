//! Go: `go/tools/fsutil.go`, the path half: where a file tool's path leads, and whether that stays in the workspace
//! (`ResolveInRoot` for a path that must exist, `ResolveForWrite` for one that may not yet), and the text helpers
//! (`TruncateOutput`, `preview`, `relPath`).

use std::os::unix::ffi::OsStrExt;

use crate::gopath;
use crate::gotext::is_space;
use crate::tools::private::home_dir;

/// Go's `TruncateOutput`: the head and tail of s when it exceeds max characters.
pub fn truncate_output(s: &str, max: i64) -> String {
    let r: Vec<char> = s.chars().collect();
    if max <= 0 || r.len() as i64 <= max {
        return s.to_owned();
    }
    let max = max as usize;
    let head = max * 2 / 3;
    let tail = max - head;
    let omitted = r.len() - head - tail;
    let mut out: String = r[..head].iter().collect();
    out.push_str(&format!("\n[... {omitted} characters omitted ...]\n"));
    out.extend(&r[r.len() - tail..]);
    out
}

/// Go's `expandHome`: "~", "~/x" and "~\x" against $HOME (left as they are when $HOME is empty).
pub fn expand_home(p: &str) -> String {
    if p == "~" || p.starts_with("~/") || p.starts_with("~\\") {
        let home = home_dir();
        if !home.is_empty() {
            return String::from_utf8_lossy(&gopath::join(&[home.as_bytes(), &p.as_bytes()[1..]])).into_owned();
        }
    }
    p.to_owned()
}

/// Go's `realRoot`: root with its links followed, or root when that fails.
pub fn real_root(root: &[u8]) -> Vec<u8> {
    gopath::eval_symlinks(root).unwrap_or_else(|_| root.to_vec())
}

/// Go's `within`: p is root or below it.
pub fn within(root: &[u8], p: &[u8]) -> bool {
    gopath::rel(root, p).is_ok_and(|r| r != b".." && !r.starts_with(b"../"))
}

fn full_path(root: &str, p: &str) -> Vec<u8> {
    let mut full = expand_home(p).into_bytes();
    if !gopath::is_abs(&full) {
        full = gopath::join(&[root.as_bytes(), &full]);
    }
    gopath::clean(&full)
}

/// Go's `ResolveInRoot`: p against root for a path that must exist, following links; anything that escapes the workspace
/// is refused.
pub fn resolve_in_root(root: &str, p: &str) -> Result<Vec<u8>, String> {
    if p.is_empty() {
        return Err("path is required".into());
    }
    let resolved = gopath::eval_symlinks(&full_path(root, p)).map_err(|e| format!("cannot access {p}: {e}"))?;
    if !within(&real_root(root.as_bytes()), &resolved) {
        return Err(format!("{p} is outside the workspace"));
    }
    Ok(resolved)
}

/// Go's `ResolveForWrite`: resolve_in_root for a path that may not exist yet. The deepest existing ancestor is resolved
/// through links, so a write cannot leave the workspace through a link, and a dangling link is refused rather than followed.
pub fn resolve_for_write(root: &str, p: &str) -> Result<Vec<u8>, String> {
    if p.is_empty() {
        return Err("path is required".into());
    }
    let full = full_path(root, p);
    let mut cur = full;
    let mut tail: Vec<Vec<u8>> = Vec::new();
    while std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(&cur)).is_err() {
        let parent = gopath::dir(&cur);
        if parent == cur {
            return Err(format!("cannot access {p}"));
        }
        tail.insert(0, gopath::base(&cur));
        cur = parent;
    }
    let resolved = gopath::eval_symlinks(&cur).map_err(|e| format!("cannot write {p}: {e} (a dangling symlink is not followed)"))?;
    let mut parts: Vec<&[u8]> = vec![&resolved];
    parts.extend(tail.iter().map(Vec::as_slice));
    let resolved = gopath::join(&parts);
    if !within(&real_root(root.as_bytes()), &resolved) {
        return Err(format!("{p} is outside the workspace"));
    }
    Ok(resolved)
}

/// Go's `StateDir`: a folder Sarina keeps her own state in (saved sessions, their notes, scratchpads), checked before it
/// is used. Under the workspace's own .port_sessions (where those live by default) it must resolve inside the workspace,
/// as a file tool's write must, so a planted link cannot lead the session files out of it or session_search into
/// another folder's files; any other folder is the operator's choice and is returned as it is.
pub fn state_dir(root: &str, dir: &str) -> Result<String, String> {
    if root.is_empty() || dir.is_empty() {
        return Ok(dir.to_string());
    }
    let (Ok(abs), Ok(d)) = (gopath::abs(root.as_bytes()), gopath::abs(dir.as_bytes())) else { return Ok(dir.to_string()) };
    let state = gopath::join(&[&abs, b".port_sessions"]);
    if !within(&state, &d) {
        return Ok(dir.to_string());
    }
    let rel = gopath::rel(&abs, &d).unwrap_or_default();
    let abs_s = String::from_utf8_lossy(&abs).into_owned();
    if let Err(e) = resolve_for_write(&abs_s, &String::from_utf8_lossy(&rel)) {
        return Err(format!("no state is kept in {}: {e}", String::from_utf8_lossy(&d)));
    }
    Ok(dir.to_string())
}

/// Not in Go: the folder this run keeps its saved sessions and their notes in, for the guards that keep the model's
/// own writes out of it ([`stored_session_guard`], the bash guard's redirections): as it is named and as it is with
/// its links followed, a folder that does not exist yet included (the first session is not saved until its turn ends).
/// `session_directory` is the tool context's ("": `<root>/.port_sessions/agent`). Empty when there is no such folder
/// to keep apart: no workspace, or a session folder that is the workspace itself or holds it (then every file of the
/// workspace would be refused; the operator chose to keep the two together).
pub fn session_store(root: &str, session_directory: &str) -> Vec<Vec<u8>> {
    if root.is_empty() {
        return Vec::new();
    }
    let dir = if session_directory.is_empty() {
        gopath::join(&[root.as_bytes(), b".port_sessions", b"agent"])
    } else {
        session_directory.as_bytes().to_vec()
    };
    let Ok(dir) = gopath::abs(&dir) else { return Vec::new() };
    let real = real_or_would_be(&dir);
    let roots = [gopath::abs(root.as_bytes()).unwrap_or_else(|_| root.as_bytes().to_vec()), real_root(root.as_bytes())];
    if roots.iter().any(|r| within(&dir, r) || within(&real, r)) {
        return Vec::new();
    }
    if real == dir {
        vec![dir]
    } else {
        vec![dir, real]
    }
}

/// Where a path is with its links followed; for a path that does not exist yet, where it would be made: its deepest
/// existing ancestor with links followed, and the rest below it. The path as given when nothing of it can be resolved.
fn real_or_would_be(p: &[u8]) -> Vec<u8> {
    let mut cur = gopath::clean(p);
    let mut tail: Vec<Vec<u8>> = Vec::new();
    loop {
        if let Ok(real) = gopath::eval_symlinks(&cur) {
            let mut parts: Vec<&[u8]> = vec![&real];
            parts.extend(tail.iter().map(Vec::as_slice));
            return gopath::join(&parts);
        }
        let parent = gopath::dir(&cur);
        if parent == cur {
            return p.to_vec();
        }
        tail.insert(0, gopath::base(&cur));
        cur = parent;
    }
}

/// Whether a resolved path lies in the folder of the saved sessions ([`session_store`]'s answer).
pub fn in_session_store(store: &[Vec<u8>], resolved: &[u8]) -> bool {
    store.iter().any(|d| within(d, resolved))
}

/// Not in Go: a file tool does not write into the folder of the saved sessions. A stored session is read back as the
/// conversation so far, with its notes, so a file the model wrote there would be history nobody had; reading one stays
/// allowed. `resolved` is the path with its links followed, as the file tools resolve it.
pub fn stored_session_guard(given: &str, resolved: &[u8], verb: &str, root: &str, session_directory: &str) -> Result<(), String> {
    if in_session_store(&session_store(root, session_directory), resolved) {
        return Err(format!(
            "refusing to {verb} {given}: it is in the folder of the saved sessions, which keeps the record of the conversations. \
             I can read a saved session, never change one or add one"
        ));
    }
    Ok(())
}

/// Go's `relPath`: p relative to the workspace root (or its real path), else p.
pub fn rel_path(root: &str, p: &[u8]) -> Vec<u8> {
    for base in [root.as_bytes().to_vec(), real_root(root.as_bytes())] {
        if let Ok(rel) = gopath::rel(&base, p) {
            if rel != b".." && !rel.starts_with(b"../") {
                return rel;
            }
        }
    }
    p.to_vec()
}

/// Go's `preview`: whitespace runs collapsed to one space, cut to n characters (with "...").
pub fn preview(s: &str, n: usize) -> String {
    let joined = s.split(is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let r: Vec<char> = joined.chars().collect();
    if r.len() > n {
        let mut out: String = r[..n].iter().collect();
        out.push_str("...");
        return out;
    }
    joined
}
