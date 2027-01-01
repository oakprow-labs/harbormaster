//! A database URL given as the server's address is not shown.

use std::process::{Command, Stdio};

#[test]
fn a_database_url_for_the_address_is_not_shown() {
    for url in ["postgres://u:MADEUP@host/db", "u:MADEUP@host:1", "u:MADEUP"] {
        let output = Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
            .arg(url)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains("MADEUP"), "{error}");
        assert_eq!(output.status.code(), Some(1), "{error}");
        assert!(error.contains("invalid socket address"), "{error}");
    }
}
