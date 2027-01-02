//! `sarina memory-search` (Python's `memory_search.py` and its `__main__` part): semantic search over saved agent sessions.
//! Reads Sarina's session files (`<dir>/<id>.json`, `messages` an array of objects with string `role`/`content`), each
//! once, and embeds an excerpt of each on every call, a bounded batch at a time (`embed::BATCH`): no index file is kept, so
//! a search takes time in proportion to the number of sessions, and memory that does not grow with it.
//!
//! Hostile folders, where the Python stopped or hung: a session file that is not a regular file (a named pipe, a device) is
//! skipped without being opened for reading (the Python blocked on a pipe for ever), as is one that cannot be stat'ed (a
//! dangling link stopped the Python with a traceback) or one over `MAX_SESSION_BYTES`.

use crate::argparse::{Opt, Outcome, Parser, Ty};
use crate::embed::{pathlib_str, rank, EmbeddingModel};
use crate::pyjson::{self, PStr, V};
use sarina_voice::{py, screen};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::OpenOptionsExt;

pub const EXCERPT_CHAR_LIMIT: usize = 800;
/// A session file larger than this is skipped (the Python read any size).
pub const MAX_SESSION_BYTES: u64 = 256 << 20;

pub const PARSER: Parser = Parser {
    prog: "sarina memory-search",
    opts: &[Opt::store("--model-dir").required(), Opt::store("--session-dir"), Opt::store("--cwd"), Opt::store("--top-k").ty(Ty::Int)],
    positional: Some("query"),
};

#[derive(Clone, Debug, PartialEq)]
pub struct Excerpt {
    pub session_id: String,
    pub task: String,
    pub outcome: String,
}

impl Excerpt {
    pub fn text(&self) -> String {
        py::strip(&format!("{}\n{}", self.task, self.outcome)).to_string()
    }
}

/// `<system-reminder>.*?</system-reminder>` (DOTALL) removed.
pub fn strip_reminders(s: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(OPEN) {
        let Some(j) = rest[i + OPEN.len()..].find(CLOSE) else { break };
        out.push_str(&rest[..i]);
        rest = &rest[i + OPEN.len() + j + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// The first user message left non-empty once reminders are gone (the task), the last non-empty assistant one (the outcome).
pub fn excerpt_from_messages(session_id: &str, messages: &[V]) -> Excerpt {
    let (mut task, mut outcome) = (String::new(), String::new());
    for m in messages {
        if !matches!(m, V::Obj(_)) {
            continue;
        }
        let role = m.get("role");
        let text = match m.get("content") {
            Some(V::Str(s)) => s.s.as_str(),
            _ => "",
        };
        let is = |r: &str| matches!(role, Some(V::Str(s)) if s.s == r);
        if is("user") && task.is_empty() {
            task = py::strip(&strip_reminders(text)).to_string();
        } else if is("assistant") && !text.is_empty() {
            outcome = text.to_string();
        }
    }
    Excerpt { session_id: session_id.to_string(), task: take(&task, EXCERPT_CHAR_LIMIT), outcome: take(&outcome, EXCERPT_CHAR_LIMIT) }
}

/// `Path(name).stem` (Python 3.14: leading dots are part of the stem, a trailing dot is a suffix)
fn stem(name: &str) -> &str {
    let lead = name.len() - name.trim_start_matches('.').len();
    match name[lead..].rfind('.') {
        Some(j) => &name[..lead + j],
        None => name,
    }
}

/// A regular file's bytes, opened without blocking (a planted pipe is never waited on).
fn read_regular(path: &std::path::Path) -> Option<Vec<u8>> {
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    let md = f.metadata().ok()?;
    if !md.is_file() || md.len() > MAX_SESSION_BYTES {
        return None;
    }
    let mut b = Vec::new();
    f.take(MAX_SESSION_BYTES + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= MAX_SESSION_BYTES).then_some(b)
}

pub fn load_excerpt(path: &std::path::Path, name: &str) -> Option<Excerpt> {
    let bytes = read_regular(path)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let data = pyjson::loads(text).ok()?;
    let V::Obj(_) = data else { return None };
    let Some(V::Arr(messages)) = data.get("messages") else { return None };
    let sid = match data.get("session_id") {
        Some(V::Str(s)) if !s.s.is_empty() => s.s.clone(),
        _ => stem(name).to_string(),
    };
    Some(excerpt_from_messages(&sid, messages))
}

/// Every session in `dir` (`*.json`, dot files too, as pathlib's glob), newest first; unreadable ones skipped.
pub fn index_sessions(dir: &str) -> Vec<Excerpt> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    if !std::path::Path::new(dir).is_dir() {
        return Vec::new();
    }
    let mut files: Vec<(f64, std::path::PathBuf, String)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        let path = e.path();
        let Ok(md) = std::fs::metadata(&path) else { continue };
        use std::os::unix::fs::MetadataExt;
        // os.stat_result.st_mtime: seconds + nanoseconds * 1e-9, as a double
        let mtime = md.mtime() as f64 + md.mtime_nsec() as f64 * 1e-9;
        files.push((mtime, path, name));
    }
    files.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    files.iter().filter_map(|(_, p, n)| load_excerpt(p, n)).collect()
}

/// What embeds texts for a search: the model, or a stand-in in a test.
pub type Embed<'a> = dyn FnMut(&[PStr]) -> Result<Vec<Vec<f64>>, String> + 'a;

/// The search over the sessions in `dir`: (excerpt, score), best first; None when the folder holds no session. The folder
/// is read once (the Python, and the port before, read and parsed every file twice: once to see whether there were any).
/// Duplicate session ids show the last excerpt of that id, as the Python's dict did.
pub fn search_sessions(query: &str, embed: &mut Embed, dir: &str, top_k: i64) -> Result<Option<Vec<(Excerpt, f64)>>, String> {
    let excerpts = index_sessions(dir);
    if excerpts.is_empty() {
        return Ok(None);
    }
    let qv = embed(std::slice::from_ref(&PStr::new(query)))?.pop().ok_or("no vector for the query")?;
    let texts: Vec<PStr> = excerpts.iter().map(|e| PStr::new(if e.text().is_empty() { e.session_id.clone() } else { e.text() })).collect();
    let vectors = embed(&texts)?;
    let by_id = |sid: &str| excerpts.iter().rev().find(|e| e.session_id == sid).cloned();
    let cands: Vec<(String, Vec<f64>)> = excerpts.iter().map(|e| e.session_id.clone()).zip(vectors).collect();
    Ok(Some(rank(&qv, &cands, Some(top_k)).into_iter().filter_map(|(sid, s)| by_id(&sid).map(|e| (e, s))).collect()))
}

/// f'{score:.3f}'
pub fn fmt3(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    format!("{x:.3}")
}

pub fn format_results(results: &[(Excerpt, f64)]) -> String {
    let mut lines = Vec::new();
    for (e, score) in results {
        lines.push(format!("{}  {}", fmt3(*score), e.session_id));
        lines.push(format!("  task:    {}", e.task));
        lines.push(format!("  outcome: {}", e.outcome));
    }
    lines.join("\n")
}

/// The command: its exit status. What a session or an error says is shown on a terminal, not obeyed ([`screen`]).
pub fn main(args: &[String], out: &mut (impl Write + IsTerminal), err: &mut (impl Write + IsTerminal)) -> i32 {
    let p = match PARSER.parse(args) {
        Outcome::Ok(p) => p,
        Outcome::Help(h) => {
            let _ = out.write_all(h.as_bytes());
            return 0;
        }
        Outcome::Error(e) => {
            let _ = err.write_all(e.as_bytes());
            return 2;
        }
    };
    let dir = match p.get("--session-dir") {
        Some(d) if !d.is_empty() => pathlib_str(d),
        _ => crate::embed::path_join(&crate::embed::path_join(p.get("--cwd").unwrap_or("."), ".port_sessions"), "agent"),
    };
    let top_k = p.get("--top-k").and_then(crate::argparse::py_int).unwrap_or(10);
    let mut model = match EmbeddingModel::load(p.get("--model-dir").unwrap_or_default()) {
        Ok(m) => m,
        Err(e) => {
            // the Python printed its MLUnavailable to stdout; any other failure was a traceback on stderr
            if e.starts_with("no model.onnx") || e.starts_with("no tokenizer.json") || e.starts_with("missing onnxruntime") {
                let _ = screen::say(out, &e);
            } else {
                let _ = screen::say(err, &e);
            }
            return 1;
        }
    };
    match search_sessions(&p.words.join(" "), &mut |texts| model.embed(texts), &dir, top_k) {
        Ok(None) => {
            let _ = writeln!(out, "There are no conversations yet.");
            0
        }
        Ok(Some(r)) => {
            let _ = screen::say(out, &format_results(&r));
            0
        }
        Err(e) => {
            let _ = screen::say(err, &e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts() {
        let m = pyjson::loads(
            r#"[1,{"role":"user","content":"<system-reminder>x</system-reminder>  "},{"role":"user","content":"a<system-reminder>\ny</system-reminder>b <system-reminder>open"},{"role":"assistant","content":"done"},{"role":"assistant","content":""},{"role":"assistant","content":5}]"#,
        )
        .unwrap();
        let V::Arr(a) = m else { panic!() };
        let e = excerpt_from_messages("s", &a);
        assert_eq!(e.task, "ab <system-reminder>open");
        assert_eq!(e.outcome, "done");
        assert_eq!(stem("a.b.json"), "a.b");
        assert_eq!(stem(".json"), ".json");
        assert_eq!(stem("..json"), "..json");
        assert_eq!(stem(".a.json"), ".a");
    }

    /// A folder of the test's own under the temporary folder, removed when the test ends.
    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let p = std::env::temp_dir().join(format!("sarina-memory-search-{}-{}", std::process::id(), name));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Folder(p)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A stand-in for the model: a text's vector depends on the text alone (its length and its first byte).
    fn stand_in(texts: &[PStr]) -> Vec<Vec<f64>> {
        texts.iter().map(|t| vec![t.s.len() as f64, *t.s.as_bytes().first().unwrap_or(&0) as f64, 1.0]).collect()
    }

    /// How often each file of `dir` is opened while `during` runs (inotify's IN_OPEN on the folder).
    fn opens(dir: &std::path::Path, during: impl FnOnce()) -> std::collections::BTreeMap<String, usize> {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0, "inotify_init1");
        assert!(unsafe { libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_OPEN) } >= 0, "inotify_add_watch");
        during();
        let mut seen = std::collections::BTreeMap::new();
        let mut buf = [0u8; 65536];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let mut at = 0usize;
            while at < n as usize {
                let ev: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(at).cast()) };
                let name = &buf[at + 16..at + 16 + ev.len as usize];
                let name = String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or(&[])).into_owned();
                if !name.is_empty() {
                    *seen.entry(name).or_insert(0) += 1;
                }
                at += 16 + ev.len as usize;
            }
        }
        unsafe { libc::close(fd) };
        seen
    }

    #[test]
    fn each_session_is_read_once_and_embedded_in_bounded_batches() {
        let d = Folder::new("once");
        for i in 0..100 {
            let text = format!(
                r#"{{"messages":[{{"role":"user","content":"task {}"}},{{"role":"assistant","content":"done {i}"}}]}}"#,
                "x".repeat(i)
            );
            std::fs::write(d.0.join(format!("s{i:03}.json")), text).unwrap();
        }
        let dir = d.0.to_str().unwrap().to_string();
        let mut batches: Vec<usize> = Vec::new();
        let mut embed = |texts: &[PStr]| {
            crate::embed::in_batches(texts, crate::embed::BATCH, |b| {
                batches.push(b.len());
                Ok(stand_in(b))
            })
        };
        let mut found = None;
        let seen = opens(&d.0, || found = Some(search_sessions("task xxxxx", &mut embed, &dir, 5)));
        let found = found.unwrap().unwrap().expect("sessions were found");
        assert_eq!(seen.len(), 100, "every session file was opened: {seen:?}");
        assert!(seen.values().all(|&n| n == 1), "a session file was opened more than once: {seen:?}");
        assert_eq!(batches, [1, 32, 32, 32, 4], "the query, then the sessions, at most {} at a time", crate::embed::BATCH);
        // the same answer as every session in one batch gives
        let whole = search_sessions("task xxxxx", &mut |t: &[PStr]| Ok(stand_in(t)), &dir, 5).unwrap().unwrap();
        assert_eq!(found, whole);
        assert_eq!(found.len(), 5);
    }

    #[test]
    fn a_folder_without_sessions_embeds_nothing() {
        let d = Folder::new("none");
        std::fs::write(d.0.join("notes.txt"), "not a session").unwrap();
        std::fs::write(d.0.join("broken.json"), "{").unwrap();
        let mut embed = |_: &[PStr]| -> Result<Vec<Vec<f64>>, String> { panic!("nothing to embed") };
        assert_eq!(search_sessions("anything", &mut embed, d.0.to_str().unwrap(), 5), Ok(None));
        assert_eq!(search_sessions("anything", &mut embed, d.0.join("missing").to_str().unwrap(), 5), Ok(None));
    }

    #[test]
    fn three_places_as_python() {
        // f'{x:.3f}' in Python 3.14
        assert_eq!(fmt3(0.0005), "0.001");
        assert_eq!(fmt3(0.1235), "0.123");
        assert_eq!(fmt3(0.0625), "0.062");
        assert_eq!(fmt3(-0.0001), "-0.000");
        assert_eq!(fmt3(1.0), "1.000");
    }
}
