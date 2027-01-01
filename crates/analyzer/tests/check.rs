use std::path::{Path, PathBuf};
use std::process::Command;

const META: &str =
    r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#;

fn run(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_harbormaster-analyzer"))
        .args(args)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.code().unwrap(),
        text(output.stdout),
        text(output.stderr),
    )
}

fn check(log: &Path) -> (i32, String, String) {
    run(&["check", log.to_str().unwrap()])
}

fn written(name: &str, text: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../atif/tests/data")
        .join(name)
}

#[test]
fn a_good_run_gives_the_summary_and_exit_code_0() {
    let (code, out, _) = check(&sample("good.atif-e.jsonl"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out, "actions: 4, failed: 0, unknown: 0, gaps: 0\n");
}

#[test]
fn flags_are_printed_as_json_and_give_exit_code_1() {
    let (code, out, _) = check(&sample("failures.atif-e.jsonl"));
    assert_eq!(code, 1, "{out}");
    let run = r#""run":"fix-1798621200","trajectory":"fix-1798621200""#;
    let expected = format!(
        "{{\"flag\":\"repeat-failure\",{run},\"event_id\":\"b450\",\"count\":4,\
         \"name\":\"shell\",\"command\":\"cargo test\"}}\n\
         {{\"flag\":\"log-incomplete\",{run},\"event_id\":\"end\",\"count\":1,\"why\":\"cut\"}}\n\
         actions: 4, failed: 4, unknown: 0, gaps: 3\n"
    );
    assert_eq!(out, expected);
}

#[test]
fn a_log_that_cannot_be_read_gives_exit_code_2() {
    let newer = META.replace("v2.0", "v3.0\\u001b");
    let cases = [
        written("empty", ""),
        written("other", "hello\u{1b}\n"),
        written("newer", &format!("{newer}\n")),
        sample("no-such-log"),
        sample(""),
    ];
    for log in cases {
        let (code, out, err) = check(&log);
        assert_eq!((code, out.as_str()), (2, ""), "{log:?}");
        assert!(!err.is_empty() && !err.contains('\u{1b}'), "{err:?}");
    }
}

#[test]
fn another_call_is_refused() {
    for args in [
        &[][..],
        &["check"],
        &["follow"],
        &["follow", "a", "b"],
        &["check", "a", "b"],
    ] {
        let (code, _, err) = run(args);
        assert_eq!(code, 2, "{args:?}");
        assert!(err.contains("check LOG"), "{err}");
    }
}

#[test]
fn an_unknown_command_is_refused() {
    let log = sample("good.atif-e.jsonl");
    let (code, out, err) = run(&["unknown", log.to_str().unwrap()]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("usage:"), "{err}");
}

#[test]
fn a_last_line_without_its_end_is_read() {
    let lost = r#"{"type":"event","event":{"trajectory":{"status":"lost"}}}"#;
    let (code, out, _) = check(&written("unended", &format!("{META}\n{lost}")));
    assert_eq!(code, 1, "{out}");
}

#[test]
fn flags_found_before_a_bad_meta_record_are_printed() {
    let failure = r#"{"type":"event","event":{"action":{"arguments":{"p":1},"errored":true}}}"#;
    let text = format!(
        "{META}\n{}{{\"type\":\"meta\"}}\n",
        format!("{failure}\n").repeat(4)
    );
    let (code, out, err) = check(&written("late-meta", &text));
    assert_eq!(code, 2, "{out}");
    assert!(out.starts_with(r#"{"flag":"repeat-failure""#), "{out}");
    assert!(!out.contains("actions:"), "{out}");
    assert!(err.contains("not an ATIF 2 events log"), "{err}");
}

#[test]
fn an_error_text_is_cut() {
    let newer = META.replace("v2.0", &"\\u001b".repeat(40));
    let (code, _, err) = check(&written("long-version", &format!("{newer}\n")));
    assert_eq!(code, 2);
    assert!(err.trim_end().len() <= 100, "{err}");
}
