//! labyrinth-sarina-speak-voiced TEXT: say TEXT with the voice service (labyrinth-voiced), sentence by sentence.
//!
//! Each sentence arrives as a wav file while the next is still being made: this plays it, writes the loudness of the speech for
//! the panel's voice island (speech.env: when playing starts, then one number 0 to 100 per 50 ms), and deletes it. Exit 0 if
//! something was said; 1 if the service could not be reached or sent nothing, or the run folder is not this account's own (a
//! link there is not followed): the caller then falls back to the Piper voice; 2 without TEXT. A port of the Python script
//! of the same name in Labyrinth_OS.
//!
//! Stopping (not in the Python, which left the player playing and its files behind): on SIGTERM, SIGINT or SIGHUP the player
//! and everything it started end (it runs in a process group of its own; what has not ended two seconds after being asked
//! is killed), the sentence files already received and speech.env are removed, and the exit status is 128 + the signal. The
//! player also ends when this program dies any other way (the parent-death signal), and the service removes what a caller
//! that died left behind.

use crate::json::{self, Value};
use crate::proc;
use crate::py::{self, Crash, Env, PyResult};
use crate::vaultdir;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// The signal that asked this program to stop (0: none yet).
static STOP: AtomicI32 = AtomicI32::new(0);
/// The process group of the player while it plays (0: none): what a stop ends.
static PLAYER: AtomicI32 = AtomicI32::new(0);
/// The connection to the service (-1: none): a stop closes its reading side, so a read that waits ends and the service's
/// next sentence is refused (the service then removes that file itself).
static SOCK: AtomicI32 = AtomicI32::new(-1);

/// The loudness of the sentence being played, for the panel.
const LOUDNESS: &str = "speech.env";

/// How long a player that was asked to end may take, in seconds: after that its process group is killed.
const PLAYER_GRACE: libc::c_uint = 2;

/// The handler of a stop: only what may be called from a signal handler (atomics, kill, alarm, shutdown). The files are
/// removed by the main loop, which sees STOP after whatever it was waiting for has ended. A second stop does the same
/// again, harmlessly; the time a player is given runs from the first.
extern "C" fn on_stop(sig: libc::c_int) {
    let first = STOP.swap(sig, Ordering::SeqCst) == 0;
    end_player();
    if first {
        unsafe { libc::alarm(PLAYER_GRACE) };
    }
    let fd = SOCK.load(Ordering::SeqCst);
    if fd >= 0 {
        unsafe { libc::shutdown(fd, libc::SHUT_RD) };
    }
}

/// The time a stopped player was given is over (SIGALRM): a player that ignores SIGTERM, or a program of its own that
/// does, is killed, so the stop never waits for the sentence to play to its end.
extern "C" fn on_grace_over(_: libc::c_int) {
    let group = PLAYER.load(Ordering::SeqCst);
    if group > 0 {
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

fn end_player() {
    let group = PLAYER.load(Ordering::SeqCst);
    if group > 0 {
        unsafe { libc::kill(-group, libc::SIGTERM) };
    }
}

fn stopped() -> bool {
    STOP.load(Ordering::SeqCst) != 0
}

fn watch_for_stop() {
    let handlers: [(libc::c_int, extern "C" fn(libc::c_int)); 4] =
        [(libc::SIGALRM, on_grace_over), (libc::SIGTERM, on_stop), (libc::SIGINT, on_stop), (libc::SIGHUP, on_stop)];
    for (sig, handler) in handlers {
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// Plays one file and waits for the player. The player leads a process group of its own, which a stop ends whole, and is
/// sent SIGTERM by the kernel should this program die without a chance to do so.
fn play(player: &str, path: &str) -> Result<(), Stop> {
    let mut c = proc::command(&[player.to_string(), path.to_string()], None, None);
    c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).process_group(0);
    let me = unsafe { libc::getpid() };
    unsafe {
        c.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong);
            if libc::getppid() != me {
                libc::_exit(143); // this program died between the fork and the line above
            }
            Ok(())
        });
    }
    let mut child = c.spawn().map_err(|_| Stop::Caught)?;
    let pid = child.id() as libc::pid_t;
    PLAYER.store(pid, Ordering::SeqCst);
    if stopped() {
        end_player(); // the stop came before the line above
    }
    // waited for without being collected, so the group's number cannot be given to another process while PLAYER holds it
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        while libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) == -1
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {}
    }
    PLAYER.store(0, Ordering::SeqCst);
    let _ = child.wait();
    Ok(())
}

extern "C" {
    fn pow(x: f64, y: f64) -> f64;
}

/// What can end the loop: an OSError or ValueError (the script catches them and stops), or anything else (it ends the program).
enum Stop {
    Caught,
    Crash(Crash),
}

impl From<Crash> for Stop {
    fn from(c: Crash) -> Stop {
        Stop::Crash(c)
    }
}

/// The 16-bit samples of a wav file as Python's wave module reads them (array("h") over the frames, whatever the sample width),
/// and its frame rate. Err(Caught): the file cannot be opened or its frames are an odd number of bytes; Err(Crash): it is not a
/// wav file the wave module reads.
fn read_wav(path: &str) -> Result<(Vec<i16>, u32), Stop> {
    let data = std::fs::read(path).map_err(|_| Stop::Caught)?;
    let bad = |m: &str| Stop::Crash(Crash::new(format!("wave.Error: {}", m)));
    if data.len() < 12 {
        return Err(Stop::Crash(Crash::new("EOFError")));
    }
    if &data[0..4] != b"RIFF" {
        return Err(bad("file does not start with RIFF id"));
    }
    if &data[8..12] != b"WAVE" {
        return Err(bad("not a WAVE file"));
    }
    let riff_end = (8 + u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize).min(data.len());
    let mut pos = 12;
    let mut fmt: Option<(u16, u32, u16)> = None; // channels, rate, sample width in bytes
    loop {
        if pos + 8 > riff_end {
            break;
        }
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let body = pos + 8;
        let end = (body + size).min(riff_end); // a chunk is read through the RIFF chunk, so never past its end
        if id == b"fmt " {
            let f = &data[body..end];
            if f.len() < 16 {
                return Err(Stop::Crash(Crash::new("struct.error")));
            }
            let tag = u16::from_le_bytes([f[0], f[1]]);
            let channels = u16::from_le_bytes([f[2], f[3]]);
            let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            if tag != 1 && tag != 0xfffe {
                return Err(bad(&format!("unknown format: {}", tag)));
            }
            let bits = u16::from_le_bytes([f[14], f[15]]);
            let width = bits.div_ceil(8);
            if width == 0 {
                return Err(bad("bad sample width"));
            }
            if tag == 0xfffe {
                // WAVE_FORMAT_EXTENSIBLE: the sub-format must be PCM
                const PCM: [u8; 16] = [1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
                if f.len() < 40 {
                    return Err(Stop::Crash(Crash::new("struct.error")));
                }
                if f[24..40] != PCM {
                    return Err(bad("unknown extended format"));
                }
            }
            if channels == 0 {
                return Err(bad("bad # of channels"));
            }
            fmt = Some((channels, rate, width));
        } else if id == b"data" {
            let Some((channels, rate, width)) = fmt else { return Err(bad("data chunk before fmt chunk")) };
            let framesize = channels as usize * width as usize;
            let nframes = size / framesize;
            let take = (nframes * framesize).min(end - body);
            let bytes = &data[body..body + take];
            if bytes.len() % 2 != 0 {
                return Err(Stop::Caught); // array.frombytes: ValueError
            }
            let samples = bytes.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            return Ok((samples, rate));
        }
        pos = body + size + (size & 1);
    }
    Err(bad("fmt chunk and/or data chunk missing"))
}

/// Loudness per 50 ms, relative to the loudest moment (0 to 100; a pause is flat).
fn envelope(path: &str) -> Result<Vec<i64>, Stop> {
    let (data, rate) = read_wav(path)?;
    let step = std::cmp::max(1, (rate / 20) as usize);
    let mut rms: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let chunk = &data[i..(i + step).min(data.len())];
        let sum: u64 = chunk.iter().map(|&v| (v as i64 * v as i64) as u64).sum();
        rms.push((sum as f64 / chunk.len() as f64).sqrt() / 32768.0);
        i += step;
    }
    let peak = rms.iter().copied().fold(None, |m: Option<f64>, r| match m {
        None => Some(r),
        Some(m) => Some(if r > m { r } else { m }),
    });
    let peak = peak.unwrap_or(0.0);
    Ok(rms
        .iter()
        .map(|&r| {
            if peak > 1e-4 && r > 0.04 * peak {
                let x = unsafe { pow(r / peak, std::hint::black_box(0.9)) };
                let m = if x < 1.0 { x } else { 1.0 };
                (m * 100.0) as i64
            } else {
                0
            }
        })
        .collect())
}

/// int(v or 0) for a pause in the service's message.
fn ms(v: Option<&Value>) -> Result<i128, Stop> {
    let v = match v {
        Some(v) if v.truthy() => v,
        _ => return Ok(0),
    };
    match v {
        Value::Int(s) => s.parse::<i128>().map_err(|_| Stop::Crash(Crash::new("OverflowError"))),
        Value::Bool(b) => Ok(*b as i128),
        Value::Float(f) => {
            if f.is_nan() {
                Err(Stop::Caught)
            } else if f.is_infinite() {
                Err(Stop::Crash(Crash::new("OverflowError")))
            } else {
                Ok(f.trunc() as i128)
            }
        }
        Value::Str(s) => py::parse_int(s).ok_or(Stop::Caught),
        _ => Err(Stop::Crash(Crash::new("TypeError: int() argument"))),
    }
}

/// time.sleep(min(ms, 1500) / 1000): a negative pause is a ValueError. A stop ends the pause.
fn pause(v: Option<&Value>) -> Result<(), Stop> {
    let n = ms(v)?.min(1500);
    if n < 0 {
        return Err(Stop::Caught);
    }
    let until = std::time::Instant::now() + Duration::from_millis(n as u64);
    while !stopped() {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
    Ok(())
}

/// The sentence file a message of the service names, when it is one the service made in our private folder.
fn sentence_file(msg: &Value, run_abs: &str) -> Result<Option<String>, Stop> {
    let path = match msg.get("wav") {
        None => return Ok(None),
        Some(v) if !v.truthy() => return Ok(None),
        Some(Value::Str(p)) => p.clone(),
        Some(_) => return Err(Stop::Crash(Crash::new("TypeError: expected str"))),
    };
    Ok((py::dirname(&py::abspath(&path)?) == run_abs).then_some(path))
}

/// json.dumps({"op": "speak", "text": text}) for the text as it came on the command line (a byte that is not UTF-8 is written
/// as Python's surrogate escape, \udcXX).
pub fn request(text: &[u8]) -> String {
    let mut out = String::from("{\"op\": \"speak\", \"text\": ");
    let mut s = String::new();
    let mut rest = text;
    let mut escaped = String::from("\"");
    loop {
        match std::str::from_utf8(rest) {
            Ok(v) => {
                s.push_str(v);
                break;
            }
            Err(e) => {
                let good = e.valid_up_to();
                s.push_str(std::str::from_utf8(&rest[..good]).unwrap());
                // flush what is valid, then the bad byte as its surrogate
                let mut part = String::new();
                json::dump_str(&s, &mut part);
                escaped.push_str(&part[1..part.len() - 1]);
                s.clear();
                escaped.push_str(&format!("\\udc{:02x}", rest[good]));
                rest = &rest[good + 1..];
            }
        }
    }
    let mut part = String::new();
    json::dump_str(&s, &mut part);
    escaped.push_str(&part[1..part.len() - 1]);
    escaped.push('"');
    out.push_str(&escaped);
    out.push('}');
    out
}

pub fn main(args: &[std::ffi::OsString]) -> i32 {
    use std::os::unix::ffi::OsStrExt;
    if args.is_empty() {
        return 2;
    }
    let text: Vec<u8> = args.iter().map(|a| a.as_bytes().to_vec()).collect::<Vec<_>>().join(&b' ');
    let environ = Env::from_process();
    let runtime = match environ.truthy("XDG_RUNTIME_DIR") {
        Some(d) => d.to_string(),
        None => format!("/run/user/{}", py::getuid()),
    };
    let run = py::join(&runtime, "labyrinth-sarina");
    let sock = environ.get("LABYRINTH_VOICED_SOCKET").map(|s| s.to_string()).unwrap_or_else(|| py::join(&run, "voiced.sock"));
    let player = environ.get_or("LABYRINTH_PLAYER", "pw-play").to_string();
    // the loudness goes into this account's own folder or nowhere: without it the caller's other voice speaks
    let Some(dir) = vaultdir::in_runtime(&runtime) else { return 1 };
    match speak(&text, &run, &dir, &sock, &player) {
        Ok(code) => code,
        Err(Crash(what)) => {
            py::eprint_line(&format!("Traceback: {}", what));
            1
        }
    }
}

/// `run` is the programs' own folder, `dir` the same one open.
fn speak(text: &[u8], run: &str, dir: &vaultdir::Folder, sock: &str, player: &str) -> PyResult<i32> {
    let timeout = Some(Duration::from_secs(60)); // the first sentence may wait for the models to load
    let stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(_) => return Ok(1),
    };
    if stream.set_read_timeout(timeout).is_err() || stream.set_write_timeout(timeout).is_err() {
        return Ok(1);
    }
    let mut w = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return Ok(1),
    };
    if w.write_all(format!("{}\n", request(text)).as_bytes()).and_then(|_| w.flush()).is_err() {
        return Ok(1);
    }
    let mut said = false;
    SOCK.store(stream.as_raw_fd(), Ordering::SeqCst);
    watch_for_stop();
    let mut r = BufReader::new(stream);
    let result = (|| -> Result<(), Stop> {
        let run_abs = py::abspath(run)?;
        loop {
            let mut line = Vec::new();
            let n = r.read_until(b'\n', &mut line).map_err(|_| Stop::Caught)?;
            if n == 0 || stopped() {
                // stopped: this sentence is not played, and its file goes with those that follow it
                if let Some(p) = json::loads_bytes(&line).ok().and_then(|m| sentence_file(&m, &run_abs).ok().flatten()) {
                    let _ = std::fs::remove_file(p);
                }
                break;
            }
            let msg = json::loads_bytes(&line).map_err(|_| Stop::Caught)?;
            if !matches!(msg, Value::Obj(_)) {
                return Err(Stop::Crash(Crash::new("AttributeError: object has no attribute 'get'")));
            }
            let done = msg.get("done").map(|v| v.truthy()).unwrap_or(false);
            let error = msg.get("error").filter(|v| v.truthy());
            if done || error.is_some() {
                if let Some(e) = error {
                    py::eprint_line(&format!("voiced: {}", e.py_str()));
                }
                break;
            }
            // only files the service made in our private folder
            let Some(path) = sentence_file(&msg, &run_abs)? else { continue };
            let step = (|| -> Result<(), Stop> {
                pause(msg.get("pause_before_ms"))?;
                if stopped() {
                    return Ok(());
                }
                let levels = envelope(&path)?;
                let body = format!(
                    "{}\n{}\n",
                    (py::time_now() * 1000.0) as i64 + 120,
                    levels.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(" ")
                );
                dir.replace_text(LOUDNESS, &format!(".{LOUDNESS}.{}.tmp", std::process::id()), &body).map_err(|_| Stop::Caught)?;
                play(player, &path)?;
                if stopped() {
                    return Ok(());
                }
                said = true;
                pause(msg.get("pause_after_ms"))?;
                Ok(())
            })();
            let _ = std::fs::remove_file(&path);
            step?;
            if stopped() {
                break;
            }
        }
        Ok(())
    })();
    let sig = STOP.load(Ordering::SeqCst);
    if sig != 0 {
        // the sentences the service had already sent are never played: their files go too (the reading side is closed, so
        // this ends as soon as what had arrived is read)
        if let Ok(run_abs) = py::abspath(run) {
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                if let Some(p) = json::loads_bytes(&line).ok().and_then(|m| sentence_file(&m, &run_abs).ok().flatten()) {
                    let _ = std::fs::remove_file(p);
                }
                line.clear();
            }
        }
        let _ = dir.remove(LOUDNESS);
        return Ok(128 + sig);
    }
    SOCK.store(-1, Ordering::SeqCst);
    let _ = dir.remove(LOUDNESS);
    match result {
        Ok(()) | Err(Stop::Caught) => Ok(if said { 0 } else { 1 }),
        Err(Stop::Crash(c)) => Err(c),
    }
}
