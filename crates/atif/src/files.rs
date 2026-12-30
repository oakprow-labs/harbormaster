//! Files and folders for runs. On Unix only their owner can use new ones; on
//! Windows they get the rights of the folder they are in.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;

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
