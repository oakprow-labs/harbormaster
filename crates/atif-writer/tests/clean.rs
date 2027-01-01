#[cfg(unix)]
mod unix {
    use std::fs::{self, File, Permissions};
    use std::io;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Barrier;
    use std::thread;
    use std::time::{Duration, SystemTime};

    use harbormaster_atif::{Event, Writer};
    use harbormaster_atif_writer::{MAX_LOG_AGE, MAX_LOG_BYTES, clean, run_folder};

    const LOG: &str = "log.atif-e.jsonl";
    const FLAGS: &str = "flags.jsonl";
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const SECOND: Duration = Duration::from_secs(1);

    /// An empty folder of this test that only its owner can write to.
    fn fresh(name: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("clean-{name}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        mode(&path, 0o700);
        path
    }

    fn mode(path: &Path, bits: u32) {
        fs::set_permissions(path, Permissions::from_mode(bits)).unwrap();
    }

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + 20_000 * DAY
    }

    fn aged(path: &Path, age: Duration) {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(now() - age).unwrap();
    }

    fn text(events: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut writer = Writer::new(&mut out, "2026-12-30T00:00:00.000Z").unwrap();
        for (trajectory, id) in events {
            let event = Event {
                event_id: Some((*id).to_owned()),
                timestamp: Some("2026-12-30T00:00:00.000Z".to_owned()),
                ..Event::default()
            };
            writer.event(trajectory, &event).unwrap();
        }
        out
    }

    /// A run folder with a log of these bytes, last changed `age` before now.
    fn put(logs: &Path, run: &str, log: &[u8], age: Duration) -> PathBuf {
        let folder = logs.join(run);
        fs::create_dir(&folder).unwrap();
        mode(&folder, 0o700);
        fs::write(folder.join(LOG), log).unwrap();
        aged(&folder.join(LOG), age);
        folder
    }

    fn ended(logs: &Path, run: &str, age: Duration) -> PathBuf {
        put(logs, run, &text(&[(run, "begin"), (run, "end")]), age)
    }

    fn open(logs: &Path, run: &str, age: Duration) -> PathBuf {
        put(logs, run, &text(&[(run, "begin")]), age)
    }

    fn size(folder: &Path) -> u64 {
        fs::metadata(folder.join(LOG)).unwrap().len()
    }

    fn by_age(logs: &Path, age: Duration) -> io::Result<()> {
        clean(logs, now(), age, u64::MAX)
    }

    fn by_size(logs: &Path, bytes: u64) -> io::Result<()> {
        clean(logs, now(), MAX_LOG_AGE, bytes)
    }

    #[test]
    fn the_limits_are_two_weeks_and_a_gibibyte() {
        assert_eq!(MAX_LOG_AGE, 14 * DAY);
        assert_eq!(MAX_LOG_BYTES, 1 << 30);
    }

    #[test]
    fn an_ended_log_goes_once_it_is_older_than_the_limit() {
        let logs = fresh("age");
        let under = ended(&logs, "under", MAX_LOG_AGE - SECOND);
        let at = ended(&logs, "at", MAX_LOG_AGE);
        let over = ended(&logs, "over", MAX_LOG_AGE + SECOND);
        fs::write(over.join(FLAGS), "{}\n").unwrap();
        by_age(&logs, MAX_LOG_AGE).unwrap();
        assert!(under.join(LOG).exists());
        assert!(at.join(LOG).exists());
        assert!(!over.exists());
    }

    #[test]
    fn the_oldest_ended_logs_go_until_the_rest_fit() {
        let logs = fresh("size");
        let old = ended(&logs, "c-old", 3 * DAY);
        let middle = ended(&logs, "a-mid", 2 * DAY);
        let new = ended(&logs, "b-new", DAY);
        fs::write(new.join(FLAGS), "12345").unwrap();
        let all = size(&old) + size(&middle) + size(&new) + 5;
        by_size(&logs, all + 1).unwrap();
        by_size(&logs, all).unwrap();
        assert!(old.exists() && middle.exists() && new.exists());
        by_size(&logs, all - 1).unwrap();
        assert!(!old.exists() && middle.exists() && new.exists());
        by_size(&logs, size(&new) + 4).unwrap();
        assert!(!middle.exists() && !new.exists());
    }

    #[test]
    fn a_log_whose_folder_cannot_be_removed_is_counted_as_gone() {
        let logs = fresh("stuck-folder");
        let folders: Vec<PathBuf> = (1..=5)
            .rev()
            .map(|day| ended(&logs, &format!("run{day}"), day * DAY))
            .collect();
        let four = folders[1..].iter().map(|folder| size(folder)).sum();
        mode(&logs, 0o500);
        let result = by_size(&logs, four);
        mode(&logs, 0o700);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!folders[0].join(LOG).exists());
        for folder in &folders[1..] {
            assert!(folder.join(LOG).exists(), "{folder:?}");
        }
    }

    #[test]
    fn two_cleaners_at_once_remove_no_more_than_one_and_do_not_fail() {
        for round in 0..20 {
            let logs = fresh("twice");
            let folders: Vec<PathBuf> = (1..=40)
                .rev()
                .map(|hour| ended(&logs, &format!("run{hour:02}"), hour * DAY / 24))
                .collect();
            let fits = folders[20..].iter().map(|folder| size(folder)).sum();
            let start = Barrier::new(2);
            thread::scope(|scope| {
                let cleaners = [(); 2].map(|()| {
                    scope.spawn(|| {
                        start.wait();
                        by_size(&logs, fits)
                    })
                });
                for cleaner in cleaners {
                    cleaner.join().unwrap().unwrap();
                }
            });
            let kept: Vec<bool> = folders.iter().map(|f| f.join(LOG).exists()).collect();
            assert_eq!(kept, [[false; 20], [true; 20]].concat(), "round {round}");
        }
    }

    #[test]
    fn a_last_line_ends_a_log_only_if_it_and_both_its_line_ends_are_in_the_last_mebibyte() {
        const TAIL: usize = 1 << 20;
        for (length, removed) in [(TAIL - 2, true), (TAIL - 1, false), (TAIL, false)] {
            let logs = fresh(&format!("tail-{length}"));
            let mut log = text(&[("run", "begin"), ("run", "end")]);
            // Spaces after the JSON make the last line as long as wanted.
            log.pop();
            let start = log.iter().rposition(|&byte| byte == b'\n').unwrap() + 1;
            log.resize(start + length, b' ');
            log.push(b'\n');
            let folder = put(&logs, "run", &log, Duration::ZERO);
            clean(&logs, now(), MAX_LOG_AGE, 0).unwrap();
            assert_eq!(!folder.exists(), removed, "{length}");
        }
    }

    #[test]
    fn a_log_of_one_line_that_ends_the_run_is_ended() {
        let logs = fresh("one-line");
        let whole = text(&[("run", "end")]);
        let lines: Vec<&[u8]> = whole.split_inclusive(|&byte| byte == b'\n').collect();
        let folder = put(&logs, "run", lines.last().unwrap(), Duration::ZERO);
        clean(&logs, now(), MAX_LOG_AGE, 0).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn a_log_that_is_not_ended_stays_while_it_changed_lately() {
        let logs = fresh("open");
        let under = open(&logs, "under", 2 * DAY - SECOND);
        let at = open(&logs, "at", 2 * DAY);
        let gone = open(&logs, "gone", MAX_LOG_AGE + SECOND);
        clean(&logs, now(), MAX_LOG_AGE, 0).unwrap();
        clean(&logs, now(), Duration::ZERO, 0).unwrap();
        assert!(under.join(LOG).exists());
        assert!(!at.exists());
        assert!(!gone.exists());
    }

    #[test]
    fn the_bytes_of_a_log_that_is_not_ended_are_not_counted() {
        let logs = fresh("uncounted");
        let running = open(&logs, "running", Duration::ZERO);
        let done = ended(&logs, "done", DAY);
        by_size(&logs, size(&done)).unwrap();
        assert!(running.exists() && done.exists());
    }

    #[test]
    fn a_log_changed_after_now_counts_as_just_changed() {
        let logs = fresh("ahead");
        let folder = open(&logs, "ahead", Duration::ZERO);
        let file = File::options().write(true).open(folder.join(LOG)).unwrap();
        file.set_modified(now() + 30 * DAY).unwrap();
        clean(&logs, now(), Duration::ZERO, 0).unwrap();
        assert!(folder.join(LOG).exists());
    }

    #[test]
    fn of_logs_changed_after_now_the_first_by_name_goes_first() {
        let logs = fresh("ahead-order");
        let first = ended(&logs, "run-a", Duration::ZERO);
        let second = ended(&logs, "run-b", Duration::ZERO);
        for (folder, ahead) in [(&first, 2 * DAY), (&second, DAY)] {
            let file = File::options().write(true).open(folder.join(LOG)).unwrap();
            file.set_modified(now() + ahead).unwrap();
        }
        by_size(&logs, size(&second)).unwrap();
        assert!(!first.exists() && second.exists());
    }

    #[test]
    fn only_the_end_of_the_main_trajectory_as_last_whole_line_ends_a_log() {
        let logs = fresh("last-line");
        let whole = text(&[("run", "begin"), ("run", "end")]);
        let kept = [
            ("subagent", text(&[("run", "begin"), ("run/a", "end")])),
            ("other-run", text(&[("another", "end")])),
            ("followed", text(&[("run", "end"), ("run", "b1")])),
            ("unfinished", whole[..whole.len() - 1].to_vec()),
            ("empty", Vec::new()),
            ("junk", b"end\n".to_vec()),
            (
                "not-an-event",
                br#"{"type":"step","trajectory_id":"run","event":{"event_id":"end"}}
"#
                .to_vec(),
            ),
        ];
        for (name, log) in kept {
            let logs = logs.join(name);
            fs::create_dir(&logs).unwrap();
            mode(&logs, 0o700);
            let folder = put(&logs, "run", &log, Duration::ZERO);
            clean(&logs, now(), MAX_LOG_AGE, 0).unwrap();
            assert!(folder.join(LOG).exists(), "{name}");
        }
    }

    #[test]
    fn the_end_is_found_in_a_long_log_and_before_an_unfinished_line() {
        let logs = fresh("long");
        let mut events = vec![("long", "b1"); 20_000];
        events.push(("long", "end"));
        let long = put(&logs, "long", &text(&events), Duration::ZERO);
        assert!(size(&long) > 1 << 20);
        let mut log = text(&[("part", "end")]);
        log.extend_from_slice(b"{\"type\":");
        let part = put(&logs, "part", &log, Duration::ZERO);
        clean(&logs, now(), MAX_LOG_AGE, 0).unwrap();
        assert!(!long.exists());
        assert!(!part.exists());
    }

    #[test]
    fn what_is_not_a_log_of_ours_is_left_alone() {
        let logs = fresh("others");
        let outside = fresh("others-outside");
        let age = 30 * DAY;

        let target = ended(&outside, "linked-folder", age);
        symlink(&target, logs.join("linked-folder")).unwrap();

        let target_log = ended(&outside, "linked-log", age).join(LOG);
        let linked_log = logs.join("linked-log");
        fs::create_dir(&linked_log).unwrap();
        symlink(&target_log, linked_log.join(LOG)).unwrap();
        fs::write(linked_log.join(FLAGS), "").unwrap();

        let pipe = logs.join("pipe");
        fs::create_dir(&pipe).unwrap();
        let made = Command::new("mkfifo").arg(pipe.join(LOG)).status().unwrap();
        assert!(made.success());

        let folder_as_log = logs.join("folder-as-log");
        fs::create_dir_all(folder_as_log.join(LOG)).unwrap();

        let no_log = logs.join("no-log");
        fs::create_dir(&no_log).unwrap();
        fs::write(no_log.join(FLAGS), "").unwrap();
        aged(&no_log.join(FLAGS), age);

        let empty = logs.join("empty");
        fs::create_dir(&empty).unwrap();
        fs::write(logs.join(LOG), "").unwrap();
        aged(&logs.join(LOG), age);

        clean(&logs, now(), Duration::ZERO, 0).unwrap();

        assert!(target.join(LOG).exists());
        assert!(logs.join("linked-folder").is_symlink());
        assert!(target_log.exists());
        assert!(linked_log.join(LOG).is_symlink());
        assert!(linked_log.join(FLAGS).exists());
        assert!(pipe.join(LOG).exists());
        assert!(folder_as_log.join(LOG).is_dir());
        assert!(no_log.join(FLAGS).exists());
        assert!(empty.exists());
        assert!(logs.join(LOG).exists());
    }

    #[test]
    fn only_the_two_known_files_go_and_a_folder_with_more_stays() {
        let logs = fresh("extra");
        let outside = fresh("extra-outside").join("kept");
        fs::write(&outside, "kept").unwrap();
        let unknown = ended(&logs, "unknown", 30 * DAY);
        fs::write(unknown.join("notes.txt"), "").unwrap();
        fs::write(unknown.join(FLAGS), "").unwrap();
        let inside = ended(&logs, "inside", 30 * DAY);
        fs::create_dir(inside.join("sub")).unwrap();
        fs::write(inside.join("sub").join(LOG), "").unwrap();
        let linked = ended(&logs, "linked-flags", 30 * DAY);
        symlink(&outside, linked.join(FLAGS)).unwrap();

        by_age(&logs, MAX_LOG_AGE).unwrap();

        assert!(!unknown.join(LOG).exists() && !unknown.join(FLAGS).exists());
        assert!(unknown.join("notes.txt").exists());
        assert!(!inside.join(LOG).exists());
        assert!(inside.join("sub").join(LOG).exists());
        assert!(!linked.join(LOG).exists());
        assert!(linked.join(FLAGS).is_symlink());
        assert_eq!(fs::read_to_string(outside).unwrap(), "kept");
    }

    #[test]
    fn a_log_that_cannot_be_removed_does_not_keep_the_others() {
        let logs = fresh("stuck");
        let stuck = ended(&logs, "stuck", 40 * DAY);
        let other = ended(&logs, "other", 30 * DAY);
        mode(&stuck, 0o500);
        let result = by_age(&logs, MAX_LOG_AGE);
        mode(&stuck, 0o700);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(stuck.join(LOG).exists());
        assert!(!other.exists());
    }

    #[test]
    fn a_log_that_cannot_be_removed_still_counts_towards_the_size() {
        for (short, newest_stays) in [(0, true), (1, false)] {
            let logs = fresh(&format!("counted-{short}"));
            let stuck = ended(&logs, "run-a", 3 * DAY);
            fs::write(stuck.join(FLAGS), "12345").unwrap();
            let middle = ended(&logs, "run-b", 2 * DAY);
            let newest = ended(&logs, "run-c", DAY);
            let fits = size(&stuck) + 5 + size(&newest);
            mode(&stuck, 0o500);
            let result = by_size(&logs, fits - short);
            mode(&stuck, 0o700);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert!(stuck.join(LOG).exists() && stuck.join(FLAGS).exists());
            assert!(!middle.exists(), "{short}");
            assert_eq!(newest.exists(), newest_stays, "{short}");
        }
    }

    #[test]
    fn a_logs_folder_that_others_can_write_to_is_refused() {
        for bits in [0o720, 0o702, 0o1777] {
            let logs = fresh(&format!("open-{bits:o}"));
            let folder = ended(&logs, "old", 30 * DAY);
            mode(&logs, bits);
            assert!(by_age(&logs, MAX_LOG_AGE).is_err(), "{bits:o}");
            assert!(run_folder(&logs, "new").is_err(), "{bits:o}");
            assert!(folder.join(LOG).exists());
            assert!(!logs.join("new").exists());
        }
        let logs = fresh("readable");
        let folder = ended(&logs, "old", 30 * DAY);
        mode(&logs, 0o755);
        by_age(&logs, MAX_LOG_AGE).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn a_logs_folder_that_is_a_link_a_file_or_missing_is_refused() {
        let root = fresh("not-a-folder");
        let real = root.join("real");
        fs::create_dir(&real).unwrap();
        mode(&real, 0o700);
        let folder = ended(&real, "old", 30 * DAY);
        symlink(&real, root.join("link")).unwrap();
        fs::write(root.join("file"), "").unwrap();
        for name in ["link", "link/", "link/.", "file", "missing"] {
            let logs = root.join(name);
            assert!(by_age(&logs, MAX_LOG_AGE).is_err(), "{name}");
            assert!(run_folder(&logs, "new").is_err(), "{name}");
        }
        assert!(folder.join(LOG).exists());
        assert!(!real.join("new").exists());
    }

    #[test]
    fn a_run_folder_that_others_can_write_to_is_left_alone() {
        let logs = fresh("open-run");
        let folder = ended(&logs, "old", 30 * DAY);
        mode(&folder, 0o720);
        by_age(&logs, MAX_LOG_AGE).unwrap();
        assert!(folder.join(LOG).exists());
    }

    #[test]
    fn a_run_folder_is_made_for_its_owner_only_and_found_again() {
        let logs = fresh("make");
        let folder = run_folder(&logs, "run").unwrap();
        assert_eq!(folder, logs.join("run"));
        let bits = fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(bits & 0o777, 0o700);
        assert_eq!(run_folder(&logs, "run").unwrap(), folder);
    }

    #[test]
    fn a_run_folder_that_cannot_be_trusted_is_refused() {
        let logs = fresh("refuse");
        let outside = fresh("refuse-outside");
        symlink(&outside, logs.join("link")).unwrap();
        fs::write(logs.join("file"), "").unwrap();
        mode(run_folder(&logs, "open").unwrap().as_path(), 0o702);
        for run in ["link", "file", "open", "", ".", "..", "a/b", "a/", "/a"] {
            assert!(run_folder(&logs, run).is_err(), "{run:?}");
        }
    }

    fn command(logs: &Path) -> (i32, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
            .arg("clean")
            .arg(logs)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    #[test]
    fn the_command_removes_logs_older_than_two_weeks() {
        let logs = fresh("command");
        let young = ended(&logs, "young", Duration::ZERO);
        let old = ended(&logs, "old", Duration::ZERO);
        for (folder, days) in [(&young, 13), (&old, 15)] {
            let file = File::options().write(true).open(folder.join(LOG)).unwrap();
            file.set_modified(SystemTime::now() - days * DAY).unwrap();
        }
        assert_eq!(command(&logs), (0, String::new()));
        assert!(young.exists());
        assert!(!old.exists());
    }

    #[test]
    fn the_command_says_why_it_cannot_clean() {
        let (code, error) = command(&fresh("command-error").join("missing"));
        assert_eq!(code, 2);
        assert!(error.starts_with("cannot clean: "), "{error}");
    }
}

#[cfg(not(unix))]
mod elsewhere {
    use std::process::Command;

    #[test]
    fn clean_and_follow_are_refused() {
        for args in [&["clean", "logs"][..], &["follow", "streams", "logs"]] {
            let output = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
                .args(args)
                .output()
                .unwrap();
            let error = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(2));
            assert!(error.contains("does not work on Windows"), "{error}");
        }
    }
}
