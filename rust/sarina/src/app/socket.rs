//! Not in Go (SAR-138): where the app host listens and who it lets in. The socket is
//! `$XDG_RUNTIME_DIR/labyrinth-sarina/app.sock` (the folder 0700, the socket 0600, both this account's), either bound here
//! or handed over by a systemd user socket unit; every connection's peer is checked (SO_PEERCRED) to be this account.
//! There is no token: the account is the credential. Nothing here ever opens a TCP socket.
//!
//! An existing path is never followed or taken over: a link, something that is not a socket, a socket of another
//! account, or a socket another host still answers on is refused; only a stale socket of this account is replaced.

use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::host::Host;

/// The folder under the run-time folder (the voice path's).
pub const DIR: &str = "labyrinth-sarina";
pub const SOCKET: &str = "app.sock";

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// The socket's path: `$XDG_RUNTIME_DIR/labyrinth-sarina/app.sock`; the variable must name an absolute folder.
pub fn socket_path(getenv: &dyn Fn(&str) -> String) -> Result<PathBuf, String> {
    let rt = crate::testguard::checked_dir("XDG_RUNTIME_DIR", getenv("XDG_RUNTIME_DIR"));
    if rt.is_empty() || !rt.starts_with('/') {
        return Err("XDG_RUNTIME_DIR isn't set to an absolute folder (the app host needs a user session)".into());
    }
    Ok(Path::new(&rt).join(DIR).join(SOCKET))
}

/// The socket's folder made (0700) or checked: a real folder (never a link), this account's, and set to 0700; its open
/// descriptor back (the lock is taken on it).
pub fn prepare_dir(dir: &Path) -> Result<std::fs::File, String> {
    let shown = dir.display();
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("couldn't create {shown}: {e}")),
    }
    let c = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).map_err(|_| format!("{shown} can't be used as a path"))?;
    // SAFETY: a NUL-terminated path; the descriptor is owned by the File below.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!("{shown} isn't a folder (it may be a link or a file)"));
    }
    // SAFETY: fd was just opened and is owned here.
    let f = unsafe { std::fs::File::from_raw_fd(fd) };
    let m = f.metadata().map_err(|e| format!("couldn't read {shown}: {e}"))?;
    if m.uid() != euid() {
        return Err(format!("{shown} belongs to another account"));
    }
    if m.mode() & 0o7777 != 0o700 {
        f.set_permissions(std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("couldn't set {shown} to 0700: {e}"))?;
    }
    Ok(f)
}

/// The socket's folder, held locked (flock, exclusive) for the host's life: two hosts starting at once cannot both
/// take the path, so one never removes the other's fresh socket as stale. Released when dropped (or the host ends).
#[derive(Debug)]
pub struct DirLock {
    _held: std::fs::File,
}

/// What is already at the socket's path, as far as taking it over goes.
#[derive(Debug, PartialEq)]
pub enum Existing {
    /// nothing there
    None,
    /// a socket of this account (stale, or another host's)
    OwnSocket,
}

/// Whether a path that exists may be taken over: only a socket of this account, never through a link.
pub fn check_existing(is_symlink: bool, is_socket: bool, uid: u32, own: u32) -> Result<Existing, String> {
    if is_symlink {
        return Err("is a symbolic link".into());
    }
    if uid != own {
        return Err("belongs to another account".into());
    }
    if !is_socket {
        return Err("isn't a socket".into());
    }
    Ok(Existing::OwnSocket)
}

/// The socket bound at `path` (its folder prepared and locked first), 0600 whatever the umask, with the folder's lock,
/// which the caller keeps for as long as it serves.
pub fn bind(path: &Path) -> Result<(UnixListener, DirLock), String> {
    let shown = path.display();
    let dir = path.parent().ok_or_else(|| format!("{shown} has no folder"))?;
    let folder = prepare_dir(dir)?;
    // a moment's grace: a child this process forks holds the descriptor until it execs (it is close-on-exec)
    let until = Instant::now() + Duration::from_millis(500);
    // SAFETY: flock on a descriptor owned by `folder`.
    while unsafe { libc::flock(folder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        if Instant::now() >= until {
            return Err(format!("another app host is already listening on {shown}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let lock = DirLock { _held: folder };
    let existing = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Existing::None,
        Err(e) => return Err(format!("couldn't check {shown}: {e}")),
        Ok(m) => {
            use std::os::unix::fs::FileTypeExt;
            check_existing(m.file_type().is_symlink(), m.file_type().is_socket(), m.uid(), euid())
                .map_err(|why| format!("{shown} can't be used: it {why}"))?
        }
    };
    if existing == Existing::OwnSocket {
        if UnixStream::connect(path).is_ok() {
            return Err(format!("another app host is already listening on {shown}"));
        }
        std::fs::remove_file(path).map_err(|e| format!("couldn't remove the old socket {shown}: {e}"))?;
    }
    // the folder is 0700 and this account's, so no one else reaches the socket in the moment before its own mode is
    // set (the umask is left alone: it is the whole process's)
    let bound = UnixListener::bind(path);
    let l = bound.map_err(|e| format!("couldn't listen on {shown}: {e}"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| format!("couldn't set {shown} to 0600: {e}"))?;
    Ok((l, lock))
}

/// The socket a systemd socket unit handed over (LISTEN_PID is this process, LISTEN_FDS is 1), checked to be a
/// listening Unix stream socket whose file is this account's and 0600; the variables are taken out of the environment
/// so no child sees them. None when none was handed over.
pub fn activated() -> Result<Option<UnixListener>, String> {
    let pid = std::env::var("LISTEN_PID").unwrap_or_default();
    let fds = std::env::var("LISTEN_FDS").unwrap_or_default();
    for k in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        std::env::remove_var(k);
    }
    if pid.is_empty() || pid != std::process::id().to_string() {
        return Ok(None);
    }
    if fds != "1" {
        return Err(format!("the socket unit handed over {fds:?} sockets, but the app host takes exactly one"));
    }
    const FD: i32 = 3;
    let int_opt = |opt: libc::c_int| -> Option<libc::c_int> {
        let mut v: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: getsockopt fills an int of the length given.
        let r = unsafe { libc::getsockopt(FD, libc::SOL_SOCKET, opt, (&mut v as *mut libc::c_int).cast(), &mut len) };
        (r == 0).then_some(v)
    };
    if int_opt(libc::SO_DOMAIN) != Some(libc::AF_UNIX)
        || int_opt(libc::SO_TYPE) != Some(libc::SOCK_STREAM)
        || int_opt(libc::SO_ACCEPTCONN) != Some(1)
    {
        return Err("the socket handed over isn't a listening Unix stream socket".into());
    }
    // SAFETY: fd 3 was handed to this process by the service manager and is owned from here on.
    unsafe { libc::fcntl(FD, libc::F_SETFD, libc::FD_CLOEXEC) };
    // SAFETY: as above.
    let l = unsafe { UnixListener::from_raw_fd(FD) };
    let addr = l.local_addr().map_err(|e| format!("couldn't read the socket's address: {e}"))?;
    let path = addr.as_pathname().ok_or("the socket handed over has no path")?;
    let m = std::fs::symlink_metadata(path).map_err(|e| format!("couldn't check {}: {e}", path.display()))?;
    if m.uid() != euid() || m.mode() & 0o777 != 0o600 {
        return Err(format!("{} must belong to this account with mode 0600 (SocketMode=0600)", path.display()));
    }
    Ok(Some(l))
}

/// The account and process at the other end of a connection (SO_PEERCRED).
pub fn peer_cred(s: &UnixStream) -> Option<libc::ucred> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: getsockopt fills a ucred of the length given.
    let r =
        unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
    (r == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred)
}

/// Whether a peer may talk to the host: only this account.
pub fn peer_allowed(peer: Option<u32>, own: u32) -> bool {
    peer == Some(own)
}

/// What a refused connection is told, whatever the reason.
pub const REFUSED: &str = "only this account's own programs may connect, and nothing the host started";

/// How far up a peer's parents are followed before it is refused anyway.
const MAX_DEPTH: usize = 128;

/// This process made a child subreaper (PR_SET_CHILD_SUBREAPER): a process a run started that leaves its parent (a
/// double fork, setsid) is still this process's descendant, so [`started_by`] still finds it.
pub fn become_subreaper() -> Result<(), String> {
    // SAFETY: prctl with PR_SET_CHILD_SUBREAPER takes one integer argument.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong) }
        != 0
    {
        return Err(format!("couldn't become a subreaper: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Field `n` (counted from 1, as proc(5) does; 3 or more) of /proc/PID/stat, read after the command's LAST closing
/// parenthesis, so a command name holding one cannot move the fields.
fn stat_field<T: std::str::FromStr>(pid: i32, n: usize) -> Option<T> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[close + 1..]).ok()?;
    rest.split_whitespace().nth(n.checked_sub(3)?)?.parse().ok()
}

/// A process's parent (field 4 of /proc/PID/stat).
fn parent_of(pid: i32) -> Option<i32> {
    stat_field(pid, 4)
}

/// When a process started, in clock ticks since boot (field 22 of /proc/PID/stat).
pub(crate) fn started_at(pid: i32) -> Option<u64> {
    stat_field(pid, 22)
}

/// The processes whose parent is `pid` now, from /proc (what a spoken turn's prefetches left, `crate::spoken`).
pub(crate) fn children_of(pid: i32) -> Vec<i32> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<i32>().ok()).filter(|&p| parent_of(p) == Some(pid)).collect()
}

/// Whether `pid` must be refused as started by the host `host`: the host is among its parents, or its parents cannot
/// be followed (a process gone, no pid, a chain longer than [`MAX_DEPTH`]). The host itself is not its own descendant.
pub fn started_by(pid: i32, host: i32) -> bool {
    if pid <= 0 {
        return true;
    }
    if pid == host {
        return false;
    }
    let mut p = pid;
    for _ in 0..MAX_DEPTH {
        let Some(pp) = parent_of(p) else { return true };
        if pp == host {
            return true;
        }
        if pp <= 1 {
            return false;
        }
        p = pp;
    }
    true
}

/// Why `serve` returned.
#[derive(Debug, PartialEq)]
pub enum Ended {
    Idle,
    Stopped,
}

/// The host on `listener` until `stop` fires (or its sender goes) or it has been idle for its idle time; then nothing
/// it started is left (`Host::shut_down`). The conversation marker is looked after on every round (`Host::keep_marker`)
/// and removed at the end.
pub fn serve(host: Arc<Host>, listener: UnixListener, stop: Receiver<()>) -> Ended {
    let _ = listener.set_nonblocking(true);
    let own = euid();
    let me = std::process::id() as i32;
    let ended = loop {
        let mut pfd = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd, owned here.
        unsafe { libc::poll(&mut pfd, 1, 250) };
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let cred = peer_cred(&stream);
                    if !peer_allowed(cred.map(|c| c.uid), own) || cred.is_none_or(|c| started_by(c.pid, me)) {
                        super::wire::refuse(&stream, REFUSED);
                        continue;
                    }
                    let h = host.clone();
                    if std::thread::Builder::new().name("app-client".into()).spawn(move || h.client(stream)).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(50));
                    break;
                }
            }
        }
        match stop.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => break Ended::Stopped,
            Err(TryRecvError::Empty) => {}
        }
        host.keep_marker();
        if let Some(after) = host.cfg.limits.idle_exit {
            let mut g = host.lock();
            if host.idle(&g) {
                if g.idle_since.elapsed() >= after {
                    break Ended::Idle;
                }
            } else {
                g.idle_since = Instant::now();
            }
        }
    };
    host.shut_down();
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_may_be_taken_over() {
        assert_eq!(check_existing(false, true, 1000, 1000), Ok(Existing::OwnSocket));
        assert_eq!(check_existing(true, true, 1000, 1000), Err("is a symbolic link".into()));
        assert_eq!(check_existing(false, true, 1001, 1000), Err("belongs to another account".into()));
        assert_eq!(check_existing(false, false, 1000, 1000), Err("isn't a socket".into()));
        assert!(peer_allowed(Some(1000), 1000));
        assert!(!peer_allowed(Some(1001), 1000) && !peer_allowed(Some(0), 1000) && !peer_allowed(None, 1000));
        assert!(socket_path(&|_: &str| String::new()).is_err());
        assert!(socket_path(&|_: &str| "relative".into()).is_err());
        assert_eq!(socket_path(&|_: &str| "/x/run".into()).unwrap(), Path::new("/x/run/labyrinth-sarina/app.sock"));
    }

    /// A child, and its child, are started by this process; this process, its parent and pid 1 are not; a pid that is
    /// gone, or none, is refused.
    #[test]
    fn who_the_host_started() {
        let me = std::process::id() as i32;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let grandchild: i32 = line.trim().parse().unwrap();
        assert!(started_by(child.id() as i32, me));
        assert!(started_by(grandchild, me));
        assert!(!started_by(me, me));
        // SAFETY: getppid has no preconditions.
        assert!(!started_by(unsafe { libc::getppid() }, me));
        assert!(!started_by(1, me));
        assert!(started_by(0, me) && started_by(-1, me) && started_by(i32::MAX, me));
        // SAFETY: kill on our own grandchild's pid.
        unsafe { libc::kill(grandchild, libc::SIGKILL) };
        let _ = child.wait();
    }
}
