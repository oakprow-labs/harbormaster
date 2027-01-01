//! The files of a new Turso database are for their owner alone.

use std::path::Path;

/// Makes the missing ones of `files` empty with mode 0600, for Turso to fill. A file that
/// is there keeps its mode. A failure is left for Turso to report. Windows has no such
/// mode: a new file gets the rights of its folder.
pub(crate) fn create(files: &[impl AsRef<Path>]) {
    #[cfg(unix)]
    for file in files {
        use std::os::unix::fs::OpenOptionsExt;

        let mut options = std::fs::OpenOptions::new();
        let _ = options.write(true).create_new(true).mode(0o600).open(file);
    }
    #[cfg(not(unix))]
    let _ = files;
}
