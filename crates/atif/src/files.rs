//! Files and folders for runs. On Unix only their owner can use new ones; on
//! Windows they get the rights of the folder they are in.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;

/// The events log in the folder of a run.
pub const LOG_FILE: &str = "log.atif-e.jsonl";
/// The flags raised for that log, beside it.
pub const FLAGS_FILE: &str = "flags.jsonl";

/// Refuses a link, anything that is no folder, and a folder that its group or
/// everybody may write to. Whose it is cannot be asked without a new
/// dependency.
#[cfg(unix)]
pub fn check_folder(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    // Put together anew: `link/` would be the folder that the link leads to.
    let path: std::path::PathBuf = path.components().collect();
    let found = fs::symlink_metadata(path)?;
    let refused = |why| Err(io::Error::new(ErrorKind::InvalidInput, why));
    if !found.is_dir() {
        return refused("not a folder");
    }
    if found.permissions().mode() & 0o022 != 0 {
        return refused("others can write to the folder");
    }
    Ok(())
}

/// Makes a folder that is not there yet, with mode 0700.
pub fn create_folder(path: &Path) -> io::Result<()> {
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut private = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
        private
    };
    builder.create(path)
}

/// Makes a file that is not there yet, with mode 0600, for writing.
pub fn create_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Opens a file that is there, after a look that it is a plain one: a link or a
/// folder is refused, and a named pipe would make the opening wait. Something
/// else can still take its place between the look and the opening.
pub fn open_plain(path: &Path, options: &OpenOptions) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "not a plain file"));
    }
    options.open(path)
}
