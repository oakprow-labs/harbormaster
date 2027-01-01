//! The file that holds the machine's token, and what is said when the file or the answer to
//! the token is not right. No message here has the token in it, nor the path, in whose place
//! someone may have put the token.
//!
//! `harbormaster-mcp` and `harbormaster` each have a copy of this file, because one could
//! share it with the other only under a new public name. A test keeps the two the same.
//! The dashboard and the waker, which are not published, take the one of `harbormaster-mcp`.

use std::fs::{self, File, Metadata};
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

const MAX_BYTES: u64 = 4096;
const NAMED: &str = "the token file named by HARBORMASTER_TOKEN_FILE";

/// The token in the file at `path`, without the space and line ends around it.
pub(crate) fn read(path: &Path) -> Result<String, String> {
    let cannot = |e: std::io::Error| format!("cannot read {NAMED}: {e}");
    // Asked before opening: opening a pipe waits for a writer.
    if !fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(format!("{NAMED} is not a file"));
    }
    let file = File::open(path).map_err(cannot)?;
    only_its_user(&file.metadata().map_err(cannot)?)?;
    let mut text = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(cannot)?;
    if u64::try_from(text.len()).map_or(true, |len| len > MAX_BYTES) {
        return Err(format!("{NAMED} is too long for a token"));
    }
    let text = String::from_utf8(text).map_err(|_| format!("{NAMED} is not text"))?;
    // It is not space to `trim`, and would be sent as a part of the token.
    if text.starts_with('\u{feff}') {
        return Err(format!(
            "{NAMED} starts with a byte order mark. Save it as UTF-8 without one"
        ));
    }
    match text.trim() {
        "" => Err(format!("{NAMED} is empty")),
        token => Ok(token.to_owned()),
    }
}

#[cfg(unix)]
fn only_its_user(file: &Metadata) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if file.permissions().mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(format!(
            "{NAMED} gives rights to other users. Make it readable by its user alone (chmod 600)"
        ))
    }
}

/// Who may read a file on Windows is in its access list, which the standard library does
/// not read. A file has the rights of its folder there.
#[cfg(not(unix))]
fn only_its_user(_: &Metadata) -> Result<(), String> {
    Ok(())
}

/// A server that does not know `authenticate`.
pub(crate) fn too_old(addr: SocketAddr) -> String {
    nothing_changed(&format!(
        "harbormaster at {addr} is too old for tokens. Upgrade the server, or unset HARBORMASTER_TOKEN_FILE"
    ))
}

pub(crate) fn not_accepted(addr: SocketAddr) -> String {
    nothing_changed(&format!(
        "harbormaster at {addr} did not accept the token in {NAMED}. Check that the server's list has the entry for this token"
    ))
}

pub(crate) fn not_shown(addr: SocketAddr, why: &str) -> String {
    nothing_changed(&format!(
        "cannot show harbormaster at {addr} the token: {why}"
    ))
}

pub(crate) fn no_answer(addr: SocketAddr, limit: Duration) -> String {
    nothing_changed(&format!(
        "harbormaster at {addr} did not answer the token within {limit:?}"
    ))
}

/// The token goes before any request, so a failure here has changed nothing.
fn nothing_changed(failed: &str) -> String {
    format!("{failed}. Nothing was changed")
}
