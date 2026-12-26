//! What to print about a server that hangs, before it is killed.

use std::fmt::Write;

/// Each thread's name, state and wait channel, and the process's signals.
/// Only Linux has these files; elsewhere the text is empty.
pub fn report(pid: u32) -> String {
    let mut report = String::new();
    let Ok(threads) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return report;
    };
    for thread in threads.flatten() {
        let read = |file| std::fs::read_to_string(thread.path().join(file)).unwrap_or_default();
        let status = read("status");
        let fields: Vec<_> = status
            .lines()
            .filter(|line| {
                [
                    "Name:", "State:", "SigPnd:", "ShdPnd:", "SigBlk:", "SigCgt:",
                ]
                .iter()
                .any(|field| line.starts_with(field))
            })
            .map(|line| line.replace('\t', " "))
            .collect();
        let id = thread.file_name();
        let _ = writeln!(
            report,
            "thread {}: {}, wchan: {}",
            id.display(),
            fields.join(", "),
            read("wchan")
        );
    }
    report
}
