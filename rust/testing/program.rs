//! A file that a test has written and then runs, for the tests of every crate here (`#[path]`).

/// Makes the file at `path` a program that a test can start at once. Linux runs no file that is open for writing ("Text file busy"),
/// and the test harness runs tests beside each other: a program that another test starts in the moment in which this process has the
/// file open has it open too, until it runs its own program. So a child process puts a copy in the file's place, which this process
/// never had open.
pub fn runnable(path: impl AsRef<std::path::Path>) {
    let path = path.as_ref();
    let done = std::process::Command::new("/bin/sh")
        .args(["-c", r#"PATH=/usr/bin:/bin; cp -- "$0" "$0.new" && chmod 755 -- "$0.new" && mv -f -- "$0.new" "$0""#])
        .arg(path)
        .status();
    assert!(done.is_ok_and(|s| s.success()), "{} could not be made runnable", path.display());
}
