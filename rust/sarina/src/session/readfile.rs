//! Go: `session/readfile.go`: a session file (or a session's notes) read as a regular file of bounded size. It is opened
//! without blocking, so a named pipe or a device planted under the name is refused at once instead of waiting forever
//! for a writer; a link is followed.
//!
//! Not in Go: `load_by_id` takes only an id a session is stored under ([`super::check_stored_id`]), checked before any
//! file is touched, and only a file that holds that same id. The id inside a file names the notes that are read into the
//! conversation, the scratchpad folder and the file the session is saved to, so a file `demo.json` that says it is
//! `other` would read `other`'s notes and be saved over `other.json`.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;

/// Go's `MaxFileBytes`.
pub const MAX_FILE_BYTES: u64 = 64 << 20;

/// Go's `ReadFile`: [`read_regular`] with [`MAX_FILE_BYTES`].
pub fn read_file(path: &[u8]) -> Result<Vec<u8>, String> {
    read_regular(path, MAX_FILE_BYTES)
}

/// Go's `ReadRegular`, with Go's error texts.
pub fn read_regular(path: &[u8], max: u64) -> Result<Vec<u8>, String> {
    let p = crate::gopath::os_path(path);
    let f =
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p).map_err(|e| crate::goerr::path("open", path, &e))?;
    let st = f.metadata().map_err(|e| crate::goerr::path("stat", path, &e))?;
    let shown = crate::gotext::lossy(path);
    if !st.file_type().is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    if st.len() > max {
        // refused before reading: a sparse file of gigabytes is not read to find it too long
        return Err(format!("{shown} is larger than {max} bytes; not read"));
    }
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b).map_err(|e| crate::goerr::path("read", path, &e))?;
    if b.len() as u64 > max {
        return Err(format!("{shown} is larger than {max} bytes; not read"));
    }
    Ok(b)
}

/// Go's `Load`: a session file read and parsed (retired tool names rewritten in memory).
pub fn load(path: &str) -> Result<super::Session, String> {
    super::parse(&read_file(path.as_bytes())?)
}

/// Go's `LoadByID`, for an id a session is stored under and a file that holds that id (see the module comment). An
/// id that is refused is refused before the folder is looked at.
pub fn load_by_id(dir: &str, id: &str) -> Result<super::Session, String> {
    super::check_stored_id(id)?;
    let s = load(&super::path(dir, id))?;
    if s.id != id {
        return Err(format!(
            "the file holds the session id {}, not {}: a session file names only itself",
            super::shown_id(&s.id),
            crate::gotext::quote(id)
        ));
    }
    Ok(s)
}
