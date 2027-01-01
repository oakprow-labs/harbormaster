//! The files of a new Turso database are for their owner alone.

use std::path::Path;

/// Makes `file` empty with mode 0600, for Turso to fill. A file that is there is left as it
/// is. A failure is left for Turso to report. Windows has no such mode: a new file gets the
/// rights of its folder.
pub(crate) fn create(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let mut options = std::fs::OpenOptions::new();
        let _ = options.write(true).create_new(true).mode(0o600).open(file);
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// Gives a plain file mode 0600. Only for a file that Turso has open and locked: before
/// that it may belong to a running server. The file is not opened here, because closing it
/// would end Turso's lock.
pub(crate) fn restrict(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        if std::fs::metadata(file).is_ok_and(|metadata| metadata.is_file()) {
            let _ = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}
