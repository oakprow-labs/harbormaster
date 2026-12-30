use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use harbormaster_atif::{About, End, Outcome, create_file, create_folder, open_plain};
use serde_json::{Value, json};

fn about() -> About {
    About {
        run_id: "fix-1798621200".to_owned(),
        session: "fix".to_owned(),
        stream: "claude".to_owned(),
        work_folder: PathBuf::from("/work/app"),
        started: 1_798_621_200,
        latest_end: 1_798_624_800,
        task: None,
        note: None,
    }
}

fn value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn about_a_run() {
    let mut about = about();
    let mut expected = json!({
        "format": 1, "run_id": "fix-1798621200", "session": "fix", "stream": "claude",
        "work_folder": "/work/app", "started": 1_798_621_200, "latest_end": 1_798_624_800,
    });
    assert_eq!(value(&about.to_json().unwrap()), expected);
    assert_eq!(About::from_json(&about.to_json().unwrap()).unwrap(), about);
    about.task = Some("add-sum".to_owned());
    about.note = Some("note-1".to_owned());
    expected["task"] = json!("add-sum");
    expected["note"] = json!("note-1");
    assert_eq!(value(&about.to_json().unwrap()), expected);
    assert_eq!(About::from_json(&about.to_json().unwrap()).unwrap(), about);
}

#[test]
fn how_a_run_ended() {
    for (outcome, word) in [
        (Outcome::Completed, "completed"),
        (Outcome::Failed, "failed"),
        (Outcome::Cancelled, "cancelled"),
        (Outcome::Lost, "lost"),
    ] {
        let end = End { outcome, cut: true };
        let bytes = end.to_json().unwrap();
        assert_eq!(
            value(&bytes),
            json!({"format": 1, "outcome": word, "cut": true})
        );
        assert_eq!(End::from_json(&bytes).unwrap(), end);
    }
}

#[test]
fn another_format_and_damaged_files_are_refused() {
    let end = r#""outcome":"failed","cut":false"#;
    assert!(End::from_json(format!(r#"{{"format":1,{end}}}"#).as_bytes()).is_ok());
    for format in [
        "",
        r#""format":0,"#,
        r#""format":2,"#,
        r#""format":"1","#,
    ] {
        let text = format!("{{{format}{end}}}");
        let error = End::from_json(text.as_bytes()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{text}");
        assert!(error.to_string().contains("format"), "{error}");
    }
    assert!(End::from_json(br#"{"format":1,"outcome":"done","cut":false}"#).is_err());
    let whole = about().to_json().unwrap();
    for length in 0..whole.len() - 1 {
        assert!(About::from_json(&whole[..length]).is_err(), "{length}");
    }
}

fn scratch(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{name}-{}", std::process::id()));
    create_folder(&path).unwrap();
    path
}

#[test]
fn a_new_file_or_folder_is_never_an_old_one() {
    let folder = scratch("new");
    let file = folder.join("log");
    create_file(&file).unwrap().write_all(b"kept").unwrap();
    for error in [
        create_file(&file).unwrap_err(),
        create_folder(&folder).unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    }
    assert_eq!(fs::read(&file).unwrap(), b"kept");
    open_plain(&file, OpenOptions::new().append(true))
        .unwrap()
        .write_all(b" on")
        .unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"kept on");
    let missing = open_plain(&folder.join("none"), OpenOptions::new().read(true));
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    fs::remove_dir_all(&folder).unwrap();
}

#[cfg(unix)]
#[test]
fn private_and_plain_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let folder = scratch("private");
    let file = folder.join("log");
    create_file(&file).unwrap();
    let mode = |path: &PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&file)), (0o700, 0o600));
    let link = folder.join("link");
    symlink(&file, &link).unwrap();
    let pipe = folder.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    for path in [&link, &pipe, &folder] {
        let error = open_plain(path, OpenOptions::new().read(true)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{path:?}");
    }
    fs::remove_dir_all(&folder).unwrap();
}
