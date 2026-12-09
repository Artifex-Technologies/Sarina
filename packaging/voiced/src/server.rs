//! The socket: $XDG_RUNTIME_DIR/labyrinth-sarina/voiced.sock (private to the user), one JSON request line per connection,
//! the same requests and answers as labyrinth-voiced:
//!
//!   {"op":"speak","text":"Hello. How are you?"}  ->  {"wav": "...", "text": "Hello.", "pause_before_ms": 0, "pause_after_ms": 0}
//!                                                     per sentence, then {"done": true} (or {"error": "..."})
//!   {"op":"ping"}    ->  {"ok": true, "loaded": false, "engine": "chatterbox"}
//!   {"op":"warm"}    ->  {"ok": true} at once; loads the voice in the background
//!   {"op":"unload"}  ->  frees the graphics card memory, then {"ok": true}
//!
//! A sentence's file belongs to the caller once its line is sent: the caller plays it and removes it. A caller that was
//! stopped or died leaves files behind, so after the last line of a `speak` the connection is read until the caller closes
//! it, and what is still there of the files sent on it is removed (the Python left them until the session ended). Files
//! of an earlier run of the service are removed at start.

use crate::voice::{now, Service};
use sarina_voice::json::{self, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// The longest request line read (a speak request is a few kilobytes; the Python had no limit).
const MAX_LINE: u64 = 4 << 20;

pub fn serve(service: Arc<Service>, sock: &str) -> std::io::Result<()> {
    let run = &service.settings.run;
    if !run.is_dir() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(run)?;
    }
    match std::fs::remove_file(sock) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(sock)?;
    std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o600))?;
    remove_old_sentences(run);

    let idle = service.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(30));
        if idle.loaded.load(Ordering::SeqCst) && now() - *idle.last.lock().unwrap_or_else(|e| e.into_inner()) > idle.settings.idle {
            // only when nothing holds the voice (lock.locked() in the Python)
            if let Ok(mut slot) = idle.lock.try_lock() {
                *slot = None;
                idle.loaded.store(false, Ordering::SeqCst);
                drop(slot);
                eprintln!("voiced: idle, graphics card memory freed");
            }
        }
    });

    for conn in listener.incoming() {
        match conn {
            Ok(conn) => {
                let s = service.clone();
                std::thread::spawn(move || handle(&s, conn));
            }
            Err(e) => eprintln!("voiced: accept: {}", e),
        }
    }
    Ok(())
}

use std::os::unix::fs::DirBuilderExt;

/// The sentence files (voiced-PID-N.wav) an earlier run of the service left in the run folder: nobody plays them any more.
fn remove_old_sentences(run: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(run) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("voiced-") && name.ends_with(".wav") && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The file a line sent to the caller names ({"wav": path, ...}), if it names one.
fn sentence_file(line: &str) -> Option<String> {
    match json::loads(line).ok()?.get("wav")? {
        Value::Str(p) => Some(p.clone()),
        _ => None,
    }
}

/// Waits until the caller closes the connection (it has played everything, was stopped, or died), then removes what is
/// still there of the files sent to it. Until then the files are the caller's: it may still be playing them.
fn remove_left_behind(conn: &UnixStream, sent: &[String]) {
    let mut buf = [0u8; 4096];
    let mut r = conn;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    for p in sent {
        let _ = std::fs::remove_file(p);
    }
}

fn handle(service: &Arc<Service>, conn: UnixStream) {
    let mut w = match conn.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut send = |line: &str| -> bool { w.write_all(format!("{}\n", line).as_bytes()).and_then(|_| w.flush()).is_ok() };
    let mut line = Vec::new();
    if BufReader::new((&conn).take(MAX_LINE)).read_until(b'\n', &mut line).is_err() {
        return;
    }
    let req = if line.is_empty() {
        Value::Obj(Vec::new())
    } else {
        match json::loads_bytes(&line) {
            Ok(v) => v,
            Err(_) => return, // not JSON: the connection is closed, nothing said (as the Python did)
        }
    };
    if !matches!(req, Value::Obj(_)) {
        eprintln!("voiced: a request that is not a JSON object");
        return;
    }
    let ok = || json::dumps(&json::obj(vec![("ok", Value::Bool(true))]));
    match req.get("op").and_then(|v| v.as_str()) {
        Some("ping") => {
            let loaded = service.loaded.load(Ordering::SeqCst);
            send(&json::dumps(&json::obj(vec![
                ("ok", Value::Bool(true)),
                ("loaded", Value::Bool(loaded)),
                ("engine", json::s("chatterbox")),
            ])));
        }
        Some("warm") => {
            send(&ok());
            let s = service.clone();
            std::thread::spawn(move || {
                let mut slot = s.lock.lock().unwrap_or_else(|e| e.into_inner());
                s.touch();
                if let Err(e) = s.load(&mut slot) {
                    eprintln!("voiced: could not load the voice: {}", e);
                }
            });
        }
        Some("unload") => {
            service.unload();
            send(&ok());
        }
        Some("speak") => {
            // str(req.get("text", "")): a value that is not a string is said as Python writes it
            let text = match req.get("text") {
                None => String::new(),
                Some(v) => v.py_str(),
            };
            let mut sent: Vec<String> = Vec::new();
            let mut send_sentence = |line: &str| -> bool {
                let ok = send(line);
                if ok {
                    sent.extend(sentence_file(line));
                }
                ok
            };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| service.speak(&text, &mut send_sentence)));
            let msg = match r {
                Ok(Ok(())) => json::dumps(&json::obj(vec![("done", Value::Bool(true))])),
                Ok(Err(e)) => json::dumps(&json::obj(vec![("error", json::s(&e.chars().take(200).collect::<String>()))])),
                Err(_) => json::dumps(&json::obj(vec![("error", json::s("internal error"))])),
            };
            send(&msg);
            remove_left_behind(&conn, &sent);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sarina-voiced-server-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_file_a_line_names() {
        assert_eq!(
            sentence_file(r#"{"wav": "/run/x/voiced-1-2.wav", "text": "Hi.", "pause_before_ms": 0}"#),
            Some("/run/x/voiced-1-2.wav".into())
        );
        assert_eq!(sentence_file(r#"{"done": true}"#), None);
        assert_eq!(sentence_file(r#"{"error": "no voice"}"#), None);
        assert_eq!(sentence_file(r#"{"wav": 5}"#), None);
        assert_eq!(sentence_file("not json"), None);
    }

    #[test]
    fn what_a_caller_left_behind_is_removed_once_it_is_gone_and_not_before() {
        let d = folder("left");
        let (played, left, other) = (d.join("voiced-1-1.wav"), d.join("voiced-1-2.wav"), d.join("voiced-1-9.wav"));
        for p in [&left, &other] {
            std::fs::write(p, b"RIFF").unwrap();
        }
        let sent = vec![played.to_string_lossy().into_owned(), left.to_string_lossy().into_owned()];
        let (service, mut caller) = UnixStream::pair().unwrap();
        let waiting = std::thread::spawn(move || remove_left_behind(&service, &sent));
        // while the caller is there (it may be playing), and whatever it still writes, the files are its own
        caller.write_all(b"anything\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!waiting.is_finished() && left.exists());
        drop(caller); // stopped, killed or done: the connection closes
        waiting.join().unwrap();
        assert!(!left.exists(), "a file that was sent and not removed by the caller");
        assert!(other.exists(), "a file that was not sent on this connection is another caller's");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sentence_files_of_an_earlier_run_are_removed_at_start() {
        let d = folder("old");
        for name in ["voiced-123-1.wav", "voiced-123-22.wav", "speech.env", "other.wav", "voiced-notes.txt"] {
            std::fs::write(d.join(name), b"x").unwrap();
        }
        std::fs::create_dir(d.join("voiced-dir.wav")).unwrap();
        remove_old_sentences(&d);
        let mut left: Vec<String> =
            std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["other.wav", "speech.env", "voiced-dir.wav", "voiced-notes.txt"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
