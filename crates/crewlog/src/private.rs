//! The files of a new Turso database are for their owner alone.

use std::path::Path;

/// Makes `file` empty with mode 0600, for Turso to fill, and says whether it did. A file
/// that is there keeps its mode. A failure is left for Turso to report. Windows has no
/// such mode: a new file gets the rights of its folder.
pub(crate) fn create(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let mut options = std::fs::OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        options.open(file).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        false
    }
}
