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
//!
//! No caller holds a thread of the service for ever: the request line is waited for `REQUEST_WAIT`, a line that the
//! caller does not take `SEND_WAIT`, and the caller's closing `PLAY_WAIT` (then its files are removed as left behind).

use crate::voice::{now, Service};
use sarina_voice::json::{self, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest request line read (a speak request is a few kilobytes; the Python had no limit).
const MAX_LINE: u64 = 4 << 20;

/// How long a caller has to send its request line after connecting (the callers send it at once).
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// How long a line may wait for a caller that does not read (the voice is held while a sentence is handed over).
const SEND_WAIT: Duration = Duration::from_secs(30);
/// How long after the last line a caller may keep the connection, and with it its files: the time to play what was sent
/// (a spoken answer is under a minute). After that the files count as left behind.
const PLAY_WAIT: Duration = Duration::from_secs(600);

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
/// A file whose PID is a process that runs now (and not this one) is left: it may be a second service's, with a socket of
/// its own, whose caller is about to play it. Nothing else is touched, whatever its name starts with.
fn remove_old_sentences(run: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(run) else { return };
    let me = std::process::id();
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(pid) = sentence_pid(&name.to_string_lossy()) else { continue };
        if (pid == me || !runs(pid)) && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The PID in a sentence file's name (voiced-PID-N.wav, as Service::next_path writes it), or None for any other name.
fn sentence_pid(name: &str) -> Option<u32> {
    let (pid, n) = name.strip_prefix("voiced-")?.strip_suffix(".wav")?.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    pid.parse().ok().filter(|&p| p > 0)
}

/// Whether a process with this PID exists (it may be another user's).
fn runs(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// The file a line sent to the caller names ({"wav": path, ...}), if it names one.
fn sentence_file(line: &str) -> Option<String> {
    match json::loads(line).ok()?.get("wav")? {
        Value::Str(p) => Some(p.clone()),
        _ => None,
    }
}

/// Waits until the caller closes the connection (it has played everything, was stopped, or died), then removes what is
/// still there of the files sent to it. Until then the files are the caller's: it may still be playing them. A caller
/// that keeps the connection longer than `wait` is not waited for any more.
fn remove_left_behind(conn: &UnixStream, sent: &[String], wait: Duration) {
    let until = Instant::now() + wait;
    let mut buf = [0u8; 4096];
    let mut r = conn;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || conn.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            // interrupted, or the time given to this read is up: the loop sees how much is left
            Err(e)
                if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    for p in sent {
        let _ = std::fs::remove_file(p);
    }
}

/// The request line of a connection, or None: the caller sent none within `wait`, or the connection failed.
fn request_line(conn: &UnixStream, wait: Duration) -> Option<Vec<u8>> {
    conn.set_read_timeout(Some(wait)).ok()?;
    let mut line = Vec::new();
    BufReader::new(conn.take(MAX_LINE)).read_until(b'\n', &mut line).ok()?;
    Some(line)
}

fn handle(service: &Arc<Service>, conn: UnixStream) {
    let mut w = match conn.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    if w.set_write_timeout(Some(SEND_WAIT)).is_err() {
        return;
    }
    let mut send = |line: &str| -> bool { w.write_all(format!("{}\n", line).as_bytes()).and_then(|_| w.flush()).is_ok() };
    let Some(line) = request_line(&conn, REQUEST_WAIT) else { return };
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
            remove_left_behind(&conn, &sent, PLAY_WAIT);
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
        let waiting = std::thread::spawn(move || remove_left_behind(&service, &sent, PLAY_WAIT));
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
    fn a_caller_that_never_closes_is_not_waited_for_for_ever() {
        let d = folder("kept-open");
        let left = d.join("voiced-1-1.wav");
        std::fs::write(&left, b"RIFF").unwrap();
        let (service, mut caller) = UnixStream::pair().unwrap();
        let t0 = Instant::now();
        // the caller stays connected, and goes on writing, past the time it was given
        let writing = std::thread::spawn(move || {
            while caller.write_all(b"still here\n").is_ok() && t0.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        remove_left_behind(&service, &[left.to_string_lossy().into_owned()], Duration::from_millis(300));
        assert!(t0.elapsed() >= Duration::from_millis(300) && t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        assert!(!left.exists(), "its file counts as left behind");
        drop(service);
        writing.join().unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_caller_that_sends_no_request_is_given_up() {
        let (service, mut caller) = UnixStream::pair().unwrap();
        let t0 = Instant::now();
        assert_eq!(request_line(&service, Duration::from_millis(200)), None);
        assert!(t0.elapsed() >= Duration::from_millis(200) && t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        // one that does is read as before, and so is one that closes without a line
        caller.write_all(b"{\"op\":\"ping\"}\nmore").unwrap();
        assert_eq!(request_line(&service, Duration::from_secs(5)), Some(b"{\"op\":\"ping\"}\n".to_vec()));
        let (service, caller) = UnixStream::pair().unwrap();
        drop(caller);
        assert_eq!(request_line(&service, Duration::from_secs(5)), Some(Vec::new()));
    }

    #[test]
    fn sentence_files_of_an_earlier_run_are_removed_at_start() {
        let d = folder("old");
        // a PID no process has (above the kernel's highest), this process's own from an earlier life, and one that runs
        let (gone, me, other) = (4_194_305u32, std::process::id(), std::os::unix::process::parent_id());
        assert!(!runs(gone) && runs(me) && runs(other) && other != me);
        let mine = [format!("voiced-{gone}-1.wav"), format!("voiced-{gone}-22.wav"), format!("voiced-{me}-3.wav")];
        let live = format!("voiced-{other}-1.wav");
        let not_sentences = [
            "speech.env",
            "other.wav",
            "voiced-notes.txt",
            "voiced-notes.wav",
            "voiced-12.wav",
            "voiced-1-2-3.wav",
            "voiced--1.wav",
            "voiced-0-1.wav",
        ];
        for name in mine.iter().map(String::as_str).chain([live.as_str()]).chain(not_sentences) {
            std::fs::write(d.join(name), b"x").unwrap();
        }
        std::fs::create_dir(d.join(format!("voiced-{gone}-7.wav"))).unwrap();
        std::os::unix::fs::symlink(d.join("other.wav"), d.join(format!("voiced-{gone}-8.wav"))).unwrap();
        remove_old_sentences(&d);
        let mut left: Vec<String> =
            std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut want: Vec<String> = not_sentences.iter().map(|n| n.to_string()).collect();
        want.extend([live, format!("voiced-{gone}-7.wav"), format!("voiced-{gone}-8.wav")]);
        want.sort();
        assert_eq!(left, want, "only sentence files of a service that is gone are removed");
        let _ = std::fs::remove_dir_all(&d);
    }
}
