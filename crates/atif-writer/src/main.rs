use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
#[cfg(unix)]
use std::time::SystemTime;

const USAGE: &str = "usage: harbormaster-atif-writer convert claude STREAM LOG
       harbormaster-atif-writer clean LOGS";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command, kind, stream, log] if command == "convert" && kind == "claude" => {
            harbormaster_atif_writer::convert(Path::new(stream), Path::new(log))
                .map_err(|error| format!("cannot convert: {error}"))
        }
        #[cfg(unix)]
        [command, logs] if command == "clean" => clean(Path::new(logs)),
        #[cfg(not(unix))]
        [command, ..] if command == "clean" || command == "follow" => Err(format!(
            "`{}` does not work on Windows",
            command.to_string_lossy()
        )),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // Nothing is left to tell if standard error is gone.
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(unix)]
fn clean(logs: &Path) -> Result<(), String> {
    use harbormaster_atif_writer::{MAX_LOG_AGE, MAX_LOG_BYTES};

    harbormaster_atif_writer::clean(logs, SystemTime::now(), MAX_LOG_AGE, MAX_LOG_BYTES)
        .map_err(|error| format!("cannot clean: {error}"))
}
