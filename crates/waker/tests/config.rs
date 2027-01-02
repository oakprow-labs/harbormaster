use std::path::{Path, PathBuf};
use std::time::Duration;

use harbormaster_waker::config::{Config, Limits, Stream};

const PROGRAM: &str = if cfg!(windows) {
    r"C:\bin\agent.exe"
} else {
    "/bin/agent"
};

fn error(text: &str) -> String {
    Config::parse(text).unwrap_err().to_string()
}

/// The error for a session with one more line, which is line 3.
fn error_in_session(line: &str) -> String {
    error(&format!("[pc/a]\nprogram = {PROGRAM}\n{line}"))
}

#[test]
fn a_short_file_gets_the_cautious_defaults() {
    let config = Config::parse(&format!("[pc/alice]\nprogram = {PROGRAM}\n")).unwrap();
    assert_eq!(config.poll, Duration::from_secs(10));
    assert_eq!(config.runs_per_hour, 20);
    let [alice] = config.sessions.as_slice() else {
        panic!("{config:?}");
    };
    assert_eq!((alice.name.as_str(), alice.machine()), ("pc/alice", "pc"));
    assert_eq!(alice.program, Path::new(PROGRAM));
    assert!(alice.args.is_empty() && alice.dir.is_none() && !alice.machine_tasks);
    let limits = Limits {
        runs_per_hour: 6,
        taskless_ping_runs_per_hour: 2,
        pings_per_task: 10,
        starts_per_task: 3,
        failures: 5,
        run_time: Duration::from_secs(3600),
    };
    assert_eq!(alice.limits, limits);
}

/// The example in the manual has every number there is, at its default.
#[cfg(unix)]
#[test]
fn the_example_in_the_manual_is_right() {
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/WAKER.md");
    let page = std::fs::read_to_string(page).unwrap();
    let (_, example) = page.split_once("```ini\n").unwrap();
    let (example, _) = example.split_once("```").unwrap();
    let config = Config::parse(example).unwrap();
    assert_eq!(config.poll, Duration::from_secs(10));
    assert_eq!(config.runs_per_hour, 20);
    assert_eq!(config.sessions[0].limits, Limits::default());
    for key in [
        "poll-seconds",
        "arg",
        "dir",
        "machine-tasks",
        "runs-per-hour",
        "taskless-ping-runs-per-hour",
        "pings-per-task",
        "starts-per-task",
        "failures",
        "run-minutes",
    ] {
        let line = |line: &str| line.trim_start().starts_with(&format!("{key} = "));
        assert!(example.lines().any(line), "no {key} in the example");
        assert!(page.contains(&format!("`{key}")), "nothing about {key}");
    }
}

#[test]
fn every_key_is_read() {
    let text = format!(
        "# two sessions\r\n poll-seconds = 30 \nruns-per-hour=9\n\n\
         [pc/50%_off]\nprogram = {PROGRAM}\narg = -p\narg = $(date); say \"a = b\" # all\n\
         dir = {PROGRAM}\nmachine-tasks = yes\nruns-per-hour = 5\n\
         taskless-ping-runs-per-hour = 0\npings-per-task = 7\nstarts-per-task = 2\n\
         failures = 4\nrun-minutes = 3\n[pc/bob]\nprogram = {PROGRAM}\nmachine-tasks = no\n"
    );
    let config = Config::parse(&text).unwrap();
    assert_eq!(config.poll, Duration::from_secs(30));
    assert_eq!(config.runs_per_hour, 9);
    let [first, bob] = config.sessions.as_slice() else {
        panic!("{config:?}");
    };
    assert_eq!(first.name, "pc/50%_off");
    assert_eq!(first.args, ["-p", "$(date); say \"a = b\" # all"]);
    assert_eq!(first.dir, Some(PathBuf::from(PROGRAM)));
    assert!(first.machine_tasks && !bob.machine_tasks);
    let limits = Limits {
        runs_per_hour: 5,
        taskless_ping_runs_per_hour: 0,
        pings_per_task: 7,
        starts_per_task: 2,
        failures: 4,
        run_time: Duration::from_secs(180),
    };
    assert_eq!(first.limits, limits);
    assert_eq!(bob.limits, Limits::default());
}

#[test]
fn a_line_that_is_not_known_is_an_error_with_its_number() {
    assert_eq!(
        error("\nrun-per-hour = 5"),
        "line 2: \"run-per-hour\" is not a key that is known here"
    );
    assert_eq!(
        error("program = /bin/agent"),
        "line 1: \"program\" is not a key that is known here"
    );
    assert_eq!(
        error_in_session("poll-seconds = 10"),
        "line 3: \"poll-seconds\" is not a key that is known here"
    );
    assert_eq!(error_in_session("dir"), "line 3: is not `key = value`");
    assert_eq!(error_in_session("arg ="), "line 3: \"arg\" has no value");
    assert_eq!(
        error_in_session("arg = a\u{1b}[31m"),
        "line 3: has a control character"
    );
    assert_eq!(
        error_in_session("machine-tasks = true"),
        "line 3: `machine-tasks` is yes or no"
    );
}

#[test]
fn nothing_is_given_twice_but_arguments() {
    assert_eq!(
        error("poll-seconds = 5\npoll-seconds = 5"),
        "line 2: \"poll-seconds\" is given twice"
    );
    assert_eq!(
        error_in_session(&format!("program = {PROGRAM}")),
        "line 3: \"program\" is given twice"
    );
    assert_eq!(
        error_in_session("[pc/a]"),
        "line 3: \"pc/a\" is listed twice"
    );
}

#[test]
fn a_session_needs_a_name_with_one_slash_and_a_program() {
    for name in [
        "",
        "pc",
        "pc/",
        "/a",
        "pc/a/b",
        "pc/a b",
        "pc/a:b",
        "pc/a,b",
        " pc/a",
        "pc/\u{202e}a",
        "pc/\u{3164}",
        "pc/zo\u{eb}",
    ] {
        let error = error(&format!("[{name}]\nprogram = {PROGRAM}"));
        assert!(error.starts_with("line 1: "), "{name:?}: {error}");
        assert!(error.contains("is not a name like"), "{name:?}: {error}");
    }
    for (length, right) in [(200, true), (201, false)] {
        let name = format!("pc/{}", "a".repeat(length - 3));
        let config = Config::parse(&format!("[{name}]\nprogram = {PROGRAM}"));
        assert_eq!(config.is_ok(), right, "{length}");
    }
    assert_eq!(
        error("[pc/a"),
        "line 1: a session is written [machine/name]"
    );
    assert_eq!(error("\n[pc/a]\n"), "line 2: \"pc/a\" has no `program`");
    assert_eq!(error(""), "line 1: the file ends and lists no session");
}

#[test]
fn programs_and_folders_are_whole_paths() {
    assert_eq!(
        error("[pc/a]\nprogram = agent"),
        "line 2: `program` is a whole path, not \"agent\""
    );
    assert_eq!(
        error_in_session("dir = work"),
        "line 3: `dir` is a whole path, not \"work\""
    );
}

#[test]
fn numbers_have_a_least_and_a_most() {
    let session = format!("[pc/a]\nprogram = {PROGRAM}\n");
    let general = [("poll-seconds", 2, 3600), ("runs-per-hour", 0, 1000)];
    let of_session = [
        ("runs-per-hour", 0, 100),
        ("taskless-ping-runs-per-hour", 0, 100),
        ("pings-per-task", 0, 1000),
        ("starts-per-task", 1, 100),
        ("failures", 1, 100),
        ("run-minutes", 1, 1440),
    ];
    let mut tried = Vec::new();
    for (key, least, most) in general {
        tried.push((key, least, most, String::new(), &session));
    }
    let nothing = String::new();
    for (key, least, most) in of_session {
        tried.push((key, least, most, session.clone(), &nothing));
    }
    for (key, least, most, before, after) in tried {
        for (value, right) in [
            (least - 1, false),
            (least, true),
            (most, true),
            (most + 1, false),
        ] {
            let config = Config::parse(&format!("{before}{key} = {value}\n{after}"));
            assert_eq!(config.is_ok(), right, "{key} = {value}: {config:?}");
        }
        for value in ["", "x", "1.5", "99999999999999999999"] {
            let config = Config::parse(&format!("{before}{key} = {value}\n{after}"));
            assert!(config.is_err(), "{key} = {value}");
        }
    }
}

#[test]
fn one_session_of_a_machine_takes_its_tasks() {
    let session = |name| format!("[{name}]\nprogram = {PROGRAM}\nmachine-tasks = yes\n");
    assert_eq!(
        error(&(session("pc/a") + &session("pc/b"))),
        "line 4: another session has `machine-tasks = yes` for this machine"
    );
    assert!(Config::parse(&(session("pc/a") + &session("pc2/b"))).is_ok());
}

#[test]
fn a_session_can_ask_for_its_stream_to_be_kept() {
    let text = format!(
        "streams = {PROGRAM}\n[pc/a]\nprogram = {PROGRAM}\nstream = claude\n\
         [pc/b]\nprogram = {PROGRAM}\n"
    );
    let config = Config::parse(&text).unwrap();
    assert_eq!(config.streams, Some(PathBuf::from(PROGRAM)));
    assert_eq!(config.sessions[0].stream, Some(Stream::Claude));
    assert_eq!(config.sessions[1].stream, None);
    let without = Config::parse(&format!("[pc/a]\nprogram = {PROGRAM}")).unwrap();
    assert_eq!((without.streams, without.sessions[0].stream), (None, None));
}

#[test]
fn a_stream_needs_a_known_kind_and_a_whole_path_for_the_streams() {
    let session = format!("[pc/a]\nprogram = {PROGRAM}\n");
    assert_eq!(
        error(&format!("{session}stream = claude")),
        "line 1: \"pc/a\" has `stream`, which needs `streams` at the top"
    );
    assert_eq!(
        error(&format!("streams = {PROGRAM}\n{session}stream = Claude")),
        "line 4: `stream` is claude"
    );
    assert_eq!(
        error(&format!("streams = raw\n{session}")),
        "line 1: `streams` is a whole path, not \"raw\""
    );
    assert_eq!(
        error_in_session(&format!("streams = {PROGRAM}")),
        "line 3: \"streams\" is not a key that is known here"
    );
    assert!(Config::parse(&format!("streams = {PROGRAM}\n{session}")).is_ok());
}

#[test]
fn a_database_url_in_the_file_is_not_shown() {
    let url = "postgres://u:MADEUP@h/db";
    for (line, says) in [
        (format!("{url}?sslmode=require"), "is not a key"),
        (format!("dir = {url}"), "is a whole path"),
        ("[u:MADEUP@h/db]".into(), "is not a name like"),
    ] {
        let error = error_in_session(&line);
        assert!(!error.contains("MADEUP"), "{error}");
        assert!(error.starts_with("line 3: "), "{error}");
        assert!(error.contains(says), "{error}");
    }
    let error = error(&format!("[pc/a]\nprogram = {url}"));
    assert!(!error.contains("MADEUP"), "{error}");
    assert!(
        error.starts_with("line 2: `program` is a whole path"),
        "{error}"
    );
}

#[test]
fn each_mark_of_a_password_hides_a_quoted_text() {
    for mark in [":", "@", "?", "%40"] {
        let error = error_in_session(&format!("x{mark}MADEUP = 1"));
        assert!(!error.contains("MADEUP"), "{error}");
        assert!(error.contains("may hold a password"), "{error}");
    }
    let path = error("streams = x=MADEUP");
    assert!(!path.contains("MADEUP"), "{path}");
    for name in ["pc/a@MADEUP", "pc/a?MADEUP", "pc/a=MADEUP", "pc/a%40MADEUP"] {
        let error = error(&format!("[{name}]"));
        assert!(!error.contains("MADEUP"), "{error}");
        assert!(error.starts_with("line 1: "), "{error}");
    }
    let session = format!("[pc/a@MADEUP]\nprogram = {PROGRAM}\n");
    for text in [session.repeat(2), format!("{session}stream = claude")] {
        let error = error(&text);
        assert!(!error.contains("MADEUP"), "{error}");
        assert!(error.contains("may hold a password"), "{error}");
    }
}

#[test]
fn a_repeated_or_empty_key_that_may_hold_a_password_is_not_shown() {
    let key = "u:MADEUP@h/db";
    for (lines, says) in [
        (format!("{key} = 1\n{key} = 1"), "line 4: "),
        (format!("{key} ="), "line 3: "),
    ] {
        let error = error_in_session(&lines);
        assert!(!error.contains("MADEUP"), "{error}");
        assert!(error.starts_with(says), "{error}");
        assert!(error.contains("may hold a password"), "{error}");
    }
}
