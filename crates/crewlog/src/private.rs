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

/// Makes `file` as [`create`] does, or gives the one that is there mode 0600 and leaves
/// its content, for a log beside a database that is new.
pub(crate) fn create_or_restrict(file: &Path) {
    if !create(file) {
        restrict(file);
    }
}

/// Gives a plain file mode 0600 and returns it open for writing. Anything else is left
/// alone, as opening a pipe would wait for a reader.
#[cfg(unix)]
fn restrict(file: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::PermissionsExt;

    if !std::fs::metadata(file).is_ok_and(|metadata| metadata.is_file()) {
        return None;
    }
    let file = std::fs::OpenOptions::new().write(true).open(file).ok()?;
    let owner_only = std::fs::Permissions::from_mode(0o600);
    file.set_permissions(owner_only).ok()?;
    Some(file)
}

#[cfg(not(unix))]
fn restrict(_: &Path) -> Option<std::fs::File> {
    None
}

/// Empties `file` and gives it mode 0600, for a file whose content Turso would drop. One
/// that cannot be changed is left for Turso to deal with.
pub(crate) fn empty(file: &Path) {
    if let Some(file) = restrict(file) {
        let _ = file.set_len(0);
    }
}
