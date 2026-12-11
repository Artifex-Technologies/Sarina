//! The integration service when its process has no descriptor left: the listener waits before it tries again (a retry at
//! once would fail at once, and take a whole core for as long as the descriptors are held), and the service answers
//! again once connections close.
//!
//! The `sarina-rs` binary runs as `service` with a descriptor limit of 40 (set by the shell that starts it), in a
//! made-up home and workspace, on a loopback port the kernel picks, with an environment made from nothing; no session
//! is created, so nothing is ever sent to a model's server.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The service's process, ended with the test however the test ends.
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The processor time the process has used so far (user and system), in seconds.
fn cpu_seconds(pid: u32) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // after the name in parentheses: the state, then the numbered fields; utime and stime are the 14th and 15th of all
    let rest: Vec<&str> = stat.rsplit_once(')').unwrap().1.split_whitespace().collect();
    let ticks: u64 = rest[11].parse::<u64>().unwrap() + rest[12].parse::<u64>().unwrap();
    // SAFETY: sysconf with a valid name only reads a constant of the system.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    ticks as f64 / per_second
}

/// How many of the descriptor numbers below `limit` the process has in use: the limit bounds the numbers, and a process
/// may have been handed descriptors with higher ones by whatever started the test.
fn descriptors(pid: u32, limit: usize) -> usize {
    let below = |e: &std::fs::DirEntry| e.file_name().to_str().and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n < limit);
    std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten().filter(below).count()
}

#[test]
fn a_full_descriptor_table_is_waited_out() {
    const LIMIT: usize = 40;
    let top = std::env::temp_dir().join(format!("sarina-service-limits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    for d in ["home", "ws"] {
        std::fs::create_dir_all(top.join(d)).unwrap();
    }
    if !cfg!(feature = "testhook") {
        panic!("this test gives Sarina a made-up Heimdall lock and signed list, which only a build with the test hooks reads: run the tests with `--features testhook` (rust/sarina/Cargo.toml)");
    }
    let child = Command::new("/bin/sh")
        .args(["-c", &format!("ulimit -n {LIMIT} && exec \"$0\" \"$@\""), env!("CARGO_BIN_EXE_sarina-rs")])
        .args(["service", "--port", "0", "--session-dir"])
        .arg(top.join("sessions"))
        .arg("--scratchpad-root")
        .arg(top.join("scratch"))
        .current_dir(top.join("ws"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", top.join("home"))
        .env("SARINA_CONTAINED_PATH", top.join("no-lock"))
        .env("SARINA_TRUST_DIR", top.join("no-trust"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut service = Service(child);
    let pid = service.0.id();
    // the banner names the port the kernel picked
    let mut banner = BufReader::new(service.0.stderr.take().unwrap());
    let addr = loop {
        let mut line = String::new();
        assert!(banner.read_line(&mut line).unwrap() > 0, "the service ended before its banner");
        if let Some(rest) = line.strip_prefix("sarina service listening on http://") {
            break rest.split_whitespace().next().unwrap().to_owned();
        }
    };
    assert!(addr.starts_with("127.0.0.1:"), "{addr}");

    // more connections than the table has room for, each silent: the service takes them until no descriptor is left
    let held: Vec<TcpStream> = (0..LIMIT + 20).map(|_| TcpStream::connect(&addr).unwrap()).collect();
    let until = Instant::now() + Duration::from_secs(10);
    while descriptors(pid, LIMIT) < LIMIT {
        assert!(Instant::now() < until, "{} of {LIMIT} descriptors in use after 10 s", descriptors(pid, LIMIT));
        std::thread::sleep(Duration::from_millis(20));
    }
    // with connections still waiting to be accepted, the listener must not spin
    let before = cpu_seconds(pid);
    std::thread::sleep(Duration::from_secs(2));
    let used = cpu_seconds(pid) - before;
    assert_eq!(descriptors(pid, LIMIT), LIMIT, "the table is still full");
    assert!(used < 0.5, "{used:.2} s of processor time in 2 s with no descriptor left");

    // the connections closed: the service answers again
    drop(held);
    let mut c = TcpStream::connect(&addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    c.write_all(format!("GET /healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = c.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n") && answer.contains(r#""status":"ok""#), "{answer:?}");
    drop(service);
    let _ = std::fs::remove_dir_all(&top);
}
