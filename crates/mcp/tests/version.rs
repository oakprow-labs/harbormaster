//! `--version` and `--help` of the program, which need no server.

use std::process::Stdio;

use tokio::process::Command;

#[tokio::test]
async fn version_and_help_are_printed_to_standard_output() {
    let version = concat!("harbormaster-mcp ", env!("CARGO_PKG_VERSION"), "\n");
    for (argument, starts) in [
        ("--version", version),
        ("--help", "usage: harbormaster-mcp <127.0.0.1:port>"),
    ] {
        let run = Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
            .arg(argument)
            .env_remove("HARBORMASTER_ADDR")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .expect("exits")
            .unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(0), "{argument}");
        assert!(said.starts_with(starts), "{argument}: {said}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{argument}");
    }
}

/// As `harbormaster` does, which takes the two words for a database and an address.
#[tokio::test]
async fn neither_is_taken_with_another_argument() {
    for argument in ["--version", "--help"] {
        let run = Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
            .args([argument, "x"])
            .env_remove("HARBORMASTER_ADDR")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .expect("exits")
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{argument}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{argument}");
    }
}
