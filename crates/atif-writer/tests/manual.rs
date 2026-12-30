//! What `docs/ATIF.md` warns of is what the writer does.

#![cfg(unix)]

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::json;

/// The manual without its line breaks and bold marks.
fn manual() -> String {
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ATIF.md");
    let page = fs::read_to_string(page).unwrap().replace("**", "");
    page.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn some_masks_have_no_mark() {
    let init = json!({"type": "system", "subtype": "init",
        "cwd": "/w/password=hunter2hunter2/x"});
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-marks");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let (stream, log) = (root.join("run.jsonl"), root.join("run.atif-e.jsonl"));
    fs::write(&stream, format!("{init}\n")).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
        .args(["convert", "claude"])
        .args([&stream, &log])
        .status()
        .unwrap();
    assert!(status.success());
    let log = fs::read_to_string(log).unwrap();

    assert!(log.contains("[REDACTED]"), "{log}");
    assert!(!log.contains("modified_fields"), "{log}");
    assert!(manual().contains("no mark does not mean that nothing is missing"));
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private(folder: PathBuf) -> PathBuf {
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    folder
}

#[test]
fn a_second_writer_on_the_same_streams_is_not_refused() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-two-writers");
    let _ = fs::remove_dir_all(&root);
    let streams = private(root.join("streams"));
    let mut writers = ["logs", "other-logs"].map(|name| {
        let logs = private(root.join(name));
        let child = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
            .arg("follow")
            .args([&streams, &logs])
            .spawn()
            .unwrap();
        (Program(child), logs.join("follow.lock"))
    });

    let started = Instant::now();
    while !writers.iter().all(|(_, lock)| lock.exists()) {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
    }
    // A refused one would be gone by now.
    std::thread::sleep(Duration::from_millis(500));
    for (writer, _) in &mut writers {
        assert!(writer.0.try_wait().unwrap().is_none());
    }
    assert!(manual().contains("nothing stops a second writer on the same streams folder"));
}
