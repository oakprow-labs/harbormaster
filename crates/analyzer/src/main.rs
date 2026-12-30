use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use harbormaster_analyzer::{Rules, shown};
use harbormaster_atif::Reader;

const USAGE: &str = "usage: harbormaster-analyzer check LOG";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command, log] if command == "check" => check(Path::new(log)),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::from(1),
        Err(message) => {
            // Nothing is left to tell if standard error is gone.
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(2)
        }
    }
}

/// Prints the flags and the summary of one log; true if there are flags.
fn check(log: &Path) -> Result<bool, String> {
    let cannot = |error: &dyn std::fmt::Display| shown(&format!("{error}"));
    let file = File::open(log).map_err(|error| cannot(&error))?;
    // A finished log may lack its last line end.
    let mut reader = Reader::new(file.chain(&b"\n"[..]));
    let mut rules = Rules::new();
    let mut flags = Vec::new();
    // What was found before an error is still printed.
    let failed = loop {
        match reader.next_entry() {
            Ok(Some(entry)) => flags.extend(rules.take(&entry)),
            Ok(None) if reader.meta().is_none() => {
                break Some("not an ATIF 2 events log: no meta record".to_owned());
            }
            Ok(None) => break None,
            Err(error) => break Some(cannot(&error)),
        }
    };
    let mut out = io::stdout().lock();
    let mut print = || -> io::Result<()> {
        for flag in &flags {
            serde_json::to_writer(&mut out, flag)?;
            writeln!(out)?;
        }
        if failed.is_some() {
            return Ok(());
        }
        let all = rules.summary();
        writeln!(
            out,
            "actions: {}, failed: {}, unknown: {}, gaps: {}",
            all.actions, all.failed, all.unknown, all.gaps
        )
    };
    print().map_err(|error| cannot(&error))?;
    match failed {
        Some(message) => Err(message),
        None => Ok(!flags.is_empty()),
    }
}
