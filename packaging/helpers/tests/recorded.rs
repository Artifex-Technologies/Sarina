//! sarina-helpers against the recorded answers of the Python package it was ported from (sarina_helpers), where no voice
//! or speech model is needed: every `serve` request with the stand-in embedding model, `memory-search` on made-up session
//! folders, and the commands' own command lines. tests/record.py wrote the recordings (testdata/recorded/); nothing here
//! needs Python. Each run gets a made-up home and a folder of its own.
//!
//! The runs that load the model need ONNX Runtime (ORT_DYLIB_PATH, else the system's libonnxruntime.so.1). Where there is
//! none the binary says so, and such a run is counted and left out; with SARINA_HELPERS_NEED_ORT=1 (CI) it fails instead.
//! Vectors and scores are compared within the recording's tolerance, because the ONNX Runtime found here is another build
//! than the one the answers came from; everything else byte for byte.

use sarina_helpers::pyjson::{self, V};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NO_ORT: &str = "missing onnxruntime";

/// The differences on purpose, each a piece of the recorded answer and what the port writes there.
const ON_PURPOSE: [(&str, &str); 4] = [
    // the port is a program of its own, not a Python module
    ("usage: python -m sarina_helpers {", "usage: sarina-helpers {"),
    // SAR-271: plainer texts
    ("No saved sessions found.\n", "There are no conversations yet.\n"),
    ("the Go binary to run per turn\n", "the sarina program to run for each turn\n"),
    (
        "extra flag passed to every chat/resume call\n                        (repeatable), e.g. --agent-arg=--allow-write\n",
        "an extra flag for every turn (can be repeated), for\n                        example --agent-arg=--allow-write\n",
    ),
];

fn recording() -> V {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/recorded/helpers.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    pyjson::loads(&text).unwrap_or_else(|_| panic!("{}: not JSON", path.display()))
}

fn get<'a>(v: &'a V, k: &str) -> &'a V {
    v.get(k).unwrap_or_else(|| panic!("the recording has no {k:?}"))
}

fn arr(v: &V) -> &[V] {
    match v {
        V::Arr(a) => a,
        _ => panic!("the recording holds no list here"),
    }
}

fn st(v: &V) -> &str {
    match v {
        V::Str(s) => &s.s,
        _ => panic!("the recording holds no text here"),
    }
}

fn int(v: &V) -> i64 {
    match v {
        V::Int(s) => s.parse().expect("a whole number"),
        V::Str(s) => s.s.parse().expect("a whole number"),
        _ => panic!("the recording holds no number here"),
    }
}

/// The folders a run starts from, as tests/record.py made them for the Python: the stand-in model and the three folders
/// that cannot be loaded, the session folders of memory-search with the times their files were written, an empty home.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str, rec: &V) -> Scratch {
        let root = std::env::temp_dir().join(format!("sarina-helpers-recorded-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let models = root.join("models");
        let recorded = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/recorded/bert");
        for d in ["home", "cwd", "mem-empty", "models/bert", "models/notokenizer", "models/broken", "models/badtokenizer"] {
            std::fs::create_dir_all(root.join(d)).expect("a folder for the test");
        }
        std::fs::copy(recorded.join("model.onnx"), models.join("bert/model.onnx")).expect("the stand-in model");
        std::fs::copy(recorded.join("tokenizer.json"), models.join("bert/tokenizer.json")).expect("the stand-in tokenizer");
        std::fs::copy(recorded.join("model.onnx"), models.join("notokenizer/model.onnx")).expect("copy");
        std::fs::copy(recorded.join("model.onnx"), models.join("badtokenizer/model.onnx")).expect("copy");
        std::fs::write(models.join("badtokenizer/tokenizer.json"), "{\"version\": 1").expect("write");
        std::fs::write(models.join("broken/model.onnx"), "not a model").expect("write");
        std::fs::write(models.join("broken/tokenizer.json"), "{}").expect("write");
        let sessions = root.join("mem/.port_sessions/agent");
        std::fs::create_dir_all(&sessions).expect("a folder for the test");
        let s = get(rec, "sessions");
        for f in arr(get(s, "files")) {
            let path = sessions.join(st(get(f, "name")));
            let hex = st(get(f, "hex")).as_bytes();
            let data: Vec<u8> = hex.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).expect("hex"), 16).expect("hex")).collect();
            std::fs::write(&path, data).expect("write");
            set_mtime(&path, int(get(f, "mtime_ns")));
        }
        for d in arr(get(s, "folders")) {
            std::fs::create_dir(sessions.join(st(d))).expect("a folder for the test");
        }
        Scratch { root }
    }

    fn at(&self) -> &str {
        self.root.to_str().expect("a UTF-8 path")
    }

    /// sarina-helpers with a case's arguments, input and extra environment: (stdout, stderr, exit status), the scratch
    /// folder written <D> as in the recordings.
    fn run(&self, args: &[String], stdin: &[u8], more: &[(String, String)]) -> (String, String, i64) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sarina-helpers"));
        cmd.args(args.iter().map(|a| a.replace("<D>", self.at())));
        cmd.env_clear().env("PATH", "/usr/bin:/bin").env("HOME", self.root.join("home")).env("LANG", "C.UTF-8");
        for k in ["ORT_DYLIB_PATH", "LD_LIBRARY_PATH"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.envs(more.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        cmd.current_dir(self.root.join("cwd")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("sarina-helpers starts");
        let mut input = child.stdin.take().expect("stdin");
        let data = stdin.to_vec();
        // written from a thread: the answers come while the requests are still being sent
        let writer = std::thread::spawn(move || {
            let _ = input.write_all(&data);
        });
        let out = child.wait_with_output().expect("sarina-helpers ends");
        writer.join().expect("the writer");
        let named = |b: &[u8]| String::from_utf8_lossy(b).replace(self.at(), "<D>");
        (named(&out.stdout), named(&out.stderr), out.status.code().map(i64::from).unwrap_or(-1))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn set_mtime(path: &Path, ns: i64) {
    let c = std::ffi::CString::new(path.to_str().expect("a UTF-8 path")).expect("a path");
    let t = libc::timespec { tv_sec: ns / 1_000_000_000, tv_nsec: ns % 1_000_000_000 };
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), 0) };
    assert_eq!(rc, 0, "utimensat {}", path.display());
}

/// "" when two JSON values are the same but for floats within `tol`, else where they part.
fn close(a: &V, b: &V, tol: f64, path: &str) -> String {
    match (a, b) {
        (V::Float(x), V::Float(y)) => {
            if x == y || (x - y).abs() <= tol || (x.is_nan() && y.is_nan()) {
                String::new()
            } else {
                format!("{path}: {x:e} recorded, {y:e} here")
            }
        }
        (V::Arr(x), V::Arr(y)) => {
            if x.len() != y.len() {
                return format!("{path}: {} items recorded, {} here", x.len(), y.len());
            }
            x.iter()
                .zip(y)
                .enumerate()
                .map(|(i, (p, q))| close(p, q, tol, &format!("{path}[{i}]")))
                .find(|d| !d.is_empty())
                .unwrap_or_default()
        }
        (V::Obj(x), V::Obj(y)) => {
            if x.len() != y.len() || x.iter().zip(y).any(|((k, _), (l, _))| k.s != l.s) {
                return format!("{path}: other keys");
            }
            x.iter().zip(y).map(|((k, p), (_, q))| close(p, q, tol, &format!("{path}.{}", k.s))).find(|d| !d.is_empty()).unwrap_or_default()
        }
        _ => {
            if pyjson::dumps(a) == pyjson::dumps(b) {
                String::new()
            } else {
                format!("{path}: {} recorded, {} here", pyjson::dumps(a), pyjson::dumps(b))
            }
        }
    }
}

/// Two texts of lines, each line a JSON value: the same but for floats within `tol` (a line that is no JSON, byte for byte).
fn close_lines(want: &str, got: &str, tol: f64) -> String {
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    if w.len() != g.len() {
        return format!("{} lines recorded, {} here", w.len(), g.len());
    }
    for (i, (a, b)) in w.iter().zip(&g).enumerate() {
        if a == b {
            continue;
        }
        let d = match (pyjson::loads(a), pyjson::loads(b)) {
            (Ok(x), Ok(y)) => close(&x, &y, tol, ""),
            _ => "another text".to_string(),
        };
        if !d.is_empty() {
            let cut = |s: &str| s.chars().take(300).collect::<String>();
            return format!("line {}: {d}\n  recorded {}\n  here     {}", i + 1, cut(a), cut(b));
        }
    }
    String::new()
}

/// memory-search's listing: the same lines, a score ("0.710  name") within 0.001 of the recorded one (three places are
/// printed, and another build of ONNX Runtime may round the last one the other way).
fn close_listing(want: &str, got: &str) -> bool {
    let score = |l: &str| l.split_once("  ").and_then(|(a, rest)| a.parse::<f64>().ok().map(|f| (f, rest.to_string())));
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    w.len() == g.len()
        && w.iter().zip(&g).all(|(a, b)| {
            a == b
                || match (score(a), score(b)) {
                    (Some((x, ra)), Some((y, rb))) => ra == rb && (x - y).abs() < 0.0011,
                    _ => false,
                }
        })
}

/// Whether `printed` is the whole message of a traceback's last line: the line itself, or what follows its exception class.
fn is_the_message(last: &str, printed: &str) -> bool {
    let class = |c: &str| !c.is_empty() && c.chars().all(|ch| ch.is_alphanumeric() || ch == '.' || ch == '_');
    !printed.is_empty()
        && last.strip_suffix(printed).is_some_and(|before| before.is_empty() || before.strip_suffix(": ").is_some_and(class))
}

#[test]
fn only_the_whole_message_of_a_traceback_passes() {
    let last = "onnxruntime.capi.InvalidProtobuf: [ONNXRuntimeError] : 7 : Load model from <D>/m failed:Protobuf parsing failed.";
    assert!(is_the_message(last, "[ONNXRuntimeError] : 7 : Load model from <D>/m failed:Protobuf parsing failed."));
    assert!(is_the_message(last, last));
    assert!(is_the_message("ValueError: bad", "bad"));
    // the end of the message alone, or nothing, is not the message
    assert!(!is_the_message(last, "Protobuf parsing failed."));
    assert!(!is_the_message(last, "7 : Load model from <D>/m failed:Protobuf parsing failed."));
    assert!(!is_the_message(last, "failed."));
    assert!(!is_the_message(last, ""));
    assert!(!is_the_message(last, "another message"));
}

struct Tally {
    ran: usize,
    without_ort: usize,
}

/// Every case of one group of the recording run and compared; the cases that could not run for want of ONNX Runtime are
/// counted (and fail the test where CI says the library must be there).
fn replay(group: &str, name: &str) -> Tally {
    let rec = recording();
    let tol = match get(&rec, "tolerance") {
        V::Float(f) => *f,
        _ => panic!("the recording has no tolerance"),
    };
    let scratch = Scratch::new(name, &rec);
    let mut t = Tally { ran: 0, without_ort: 0 };
    let mut problems = Vec::new();
    for c in arr(get(&rec, group)) {
        let args: Vec<String> = arr(get(c, "args")).iter().map(|a| st(a).to_string()).collect();
        let stdin: String = c.get("stdin").map(|l| arr(l).iter().map(|s| format!("{}\n", st(s))).collect()).unwrap_or_default();
        let more: Vec<(String, String)> = match c.get("env") {
            Some(V::Obj(m)) => m.iter().map(|(k, v)| (k.s.clone(), st(v).to_string())).collect(),
            _ => Vec::new(),
        };
        let (out, err, status) = scratch.run(&args, stdin.as_bytes(), &more);
        if out.contains(NO_ORT) || err.contains(NO_ORT) {
            t.without_ort += 1;
            continue;
        }
        t.ran += 1;
        let mine = |s: &str| ON_PURPOSE.iter().fold(s.to_string(), |s, (python, port)| s.replace(python, port));
        let (want_out, want_status) = (mine(st(get(c, "stdout"))), int(get(c, "status")));
        let label = format!("{} {}", group, args.iter().map(|a| a.chars().take(40).collect::<String>()).collect::<Vec<_>>().join(" "));
        if status != want_status {
            problems.push(format!("{label}: exit status {status}, recorded {want_status}\n  stdout {out:?}\n  stderr {err:?}"));
            continue;
        }
        if out != want_out {
            let d = close_lines(&want_out, &out, tol);
            if !d.is_empty() && !close_listing(&want_out, &out) {
                problems.push(format!("{label}: stdout: {d}"));
            }
        }
        match c.get("traceback") {
            // an exception the Python did not catch: its traceback ends in "the.exception.Class: the message", and the
            // message, whole, is all the port prints
            Some(last) => {
                if !is_the_message(st(last), err.trim()) {
                    problems.push(format!("{label}: stderr {err:?}, the Python's traceback ended in {:?}", st(last)));
                }
            }
            None => {
                let want = mine(st(get(c, "stderr")));
                if err != want {
                    problems.push(format!("{label}: stderr\n  recorded {want:?}\n  here     {err:?}"));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} of {} runs differ from the Python's recorded answers:\n{}",
        problems.len(),
        t.ran,
        problems.join("\n")
    );
    println!("{group}: {} runs as recorded, {} could not run without ONNX Runtime", t.ran, t.without_ort);
    if std::env::var_os("SARINA_HELPERS_NEED_ORT").is_some_and(|v| v == "1") {
        assert_eq!(t.without_ort, 0, "ONNX Runtime was not found (ORT_DYLIB_PATH), and this run needs it");
    }
    t
}

#[test]
fn serve_answers_as_the_python_did() {
    // the 62 requests of the first run (64 lines: two are blank), the folders that cannot be loaded, the command line
    let t = replay("serve", "serve");
    assert_eq!(t.ran + t.without_ort, 11);
    assert!(t.ran >= 5, "the command line needs no ONNX Runtime: {} runs", t.ran);
}

#[test]
fn memory_search_answers_as_the_python_did() {
    let t = replay("memory", "memory");
    assert_eq!(t.ran + t.without_ort, 32);
    assert!(t.ran >= 14, "the command line needs no ONNX Runtime: {} runs", t.ran);
}

#[test]
fn the_command_lines_answer_as_the_python_did() {
    let t = replay("cli", "cli");
    assert_eq!((t.ran, t.without_ort), (6, 0));
}

/// Where the Python stopped or died, the port goes on (no recording to compare with: these are the port's own).
#[test]
fn the_port_goes_on_where_the_python_stopped() {
    let rec = recording();
    let scratch = Scratch::new("own", &rec);
    let serve = ["serve".to_string(), "--model-dir".to_string(), "<D>/models/bert".to_string()];
    // a line that is not UTF-8 is answered, and the next request too
    let (out, _, status) = scratch.run(&serve, b"{\"op\":\"ping\"}\n\xff\xfe\n{\"op\":\"ping\",\"id\":2}\n", &[]);
    if out.contains(NO_ORT) {
        assert!(std::env::var_os("SARINA_HELPERS_NEED_ORT").is_none_or(|v| v != "1"), "ONNX Runtime was not found, and this run needs it");
        println!("own: could not run without ONNX Runtime");
        return;
    }
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!((status, lines.len()), (0, 3), "{out}");
    assert!(lines[1].contains("invalid start byte") && lines[2].ends_with("\"id\":2}"), "{out}");
    // JSON nested 200,000 deep is refused, and the next request answered
    let deep = format!("{{\"op\":\"ping\",\"x\":{}{}}}\n{{\"op\":\"ping\",\"id\":1}}\n", "[".repeat(200_000), "]".repeat(200_000));
    let (out, _, _) = scratch.run(&serve, deep.as_bytes(), &[]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{}", out.chars().take(300).collect::<String>());
    assert!(lines[0].contains("\"ok\":false") && lines[1].contains("\"ok\":true") && lines[1].ends_with("\"id\":1}"), "{lines:?}");
    // a named pipe and a link to nowhere among the sessions are passed over
    let hostile = scratch.root.join("mem-hostile");
    std::fs::create_dir(&hostile).expect("a folder for the test");
    std::fs::copy(scratch.root.join("mem/.port_sessions/agent/a1.json"), hostile.join("a1.json")).expect("copy");
    let pipe = std::ffi::CString::new(hostile.join("pipe.json").to_str().expect("a UTF-8 path")).expect("a path");
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0, "mkfifo");
    std::os::unix::fs::symlink(hostile.join("nowhere"), hostile.join("dangling.json")).expect("a link");
    let args: Vec<String> = ["memory-search", "--model-dir", "<D>/models/bert", "--session-dir", "<D>/mem-hostile", "vault"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (out, err, status) = scratch.run(&args, b"", &[]);
    assert_eq!((status, out.matches("task:").count()), (0, 1), "{out}{err}");
}
