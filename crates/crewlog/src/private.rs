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

/// Empties `file` and gives it mode 0600, for a file whose content Turso would drop. One
/// that cannot be changed is left for Turso to deal with.
pub(crate) fn empty(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let owner_only = std::fs::Permissions::from_mode(0o600);
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(file)
            && file.set_permissions(owner_only).is_ok()
        {
            let _ = file.set_len(0);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
    }
}
