//! A pseudo-terminal for a test (packaging/helpers' tests take this file too).

use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::{Command, Stdio};

/// Runs the command with its standard output and error on a pseudo-terminal of its own (raw, so what is read is what was
/// written): what the terminal was given, and the exit status.
pub fn on_a_terminal(mut cmd: Command) -> (String, Option<i32>) {
    // both ends close on exec from the start: a program another test starts just then would hold the terminal open
    let open = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: posix_openpt and open give descriptors that are owned from here on; the name is written into a buffer of
    // this frame, and the terminal's modes are read into and set from a termios of it.
    let (master, slave) = unsafe {
        let master = libc::posix_openpt(open);
        let mut name = [0 as libc::c_char; 128];
        assert!(master >= 0 && libc::grantpt(master) == 0 && libc::unlockpt(master) == 0);
        assert_eq!(libc::ptsname_r(master, name.as_mut_ptr(), name.len()), 0);
        let slave = libc::open(name.as_ptr(), open);
        let mut modes: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(slave, &mut modes), 0);
        libc::cfmakeraw(&mut modes);
        assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &modes), 0);
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };
    let end = || Stdio::from(slave.try_clone().unwrap());
    let mut child = cmd.stdin(Stdio::null()).stdout(end()).stderr(end()).spawn().unwrap();
    drop((cmd, slave));
    let mut seen = Vec::new();
    // it ends in an error (EIO) when the last program on the other end is gone
    let _ = std::fs::File::from(master).read_to_end(&mut seen);
    (String::from_utf8(seen).unwrap(), child.wait().unwrap().code())
}
