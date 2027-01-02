#[cfg(unix)]
mod unix {
    use std::fs::{self, File, OpenOptions, Permissions};
    use std::io::{self, ErrorKind, Write};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use harbormaster_atif::{About, End, Entry, Event, Outcome, Reader};
    use harbormaster_atif_writer::{Disk, Follower, Look, OsDisk, remove_run};
    use serde_json::Value;

    const LATEST_END: u64 = 1_000_000;

    /// A call that fails, a line that cannot be read, and a subagent that has
    /// not ended when the run does.
    const STREAM: &str = concat!(
        r#"{"type":"system","subtype":"init","cwd":"/work","model":"m","claude_code_version":"1"}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-02-03T10:00:01.000Z","message":{"id":"a","content":[{"type":"text","text":"Testing."},{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"cargo test"}}]}}"#,
        "\n",
        "not json\n",
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c1","content":"failed","is_error":true}]}}"#,
        "\n",
        r#"{"type":"assistant","agent_id":"s1","parent_tool_use_id":"c2","message":{"id":"b","content":[{"type":"text","text":"Looking."}]}}"#,
        "\n",
        r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":3,"output_tokens":4}}"#,
        "\n",
    );

    struct Folders {
        raw: PathBuf,
        logs: PathBuf,
    }

    impl Folders {
        /// A run that has started and printed nothing yet.
        fn new(name: &str) -> Self {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("follow-{name}"));
            let _ = fs::remove_dir_all(&root);
            let (raw, logs) = (root.join("streams/run"), root.join("logs"));
            for folder in [&raw, &logs] {
                fs::create_dir_all(folder).unwrap();
                fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
            }
            let folders = Self { raw, logs };
            folders.put("stream.jsonl", b"");
            folders.put("about.json", &about("run").to_json().unwrap());
            folders
        }

        /// A run that has printed all and is over.
        fn over(name: &str, stream: &str) -> Self {
            let folders = Self::new(name);
            folders.print(stream.as_bytes());
            folders.end(Outcome::Completed, false);
            folders
        }

        fn put(&self, name: &str, bytes: &[u8]) {
            fs::write(self.raw.join(name), bytes).unwrap();
        }

        fn print(&self, bytes: &[u8]) {
            let stream = OpenOptions::new()
                .append(true)
                .open(self.raw.join("stream.jsonl"));
            stream.unwrap().write_all(bytes).unwrap();
        }

        fn end(&self, outcome: Outcome, cut: bool) {
            self.put("end.json", &End { outcome, cut }.to_json().unwrap());
        }

        fn follower(&self) -> Follower {
            Follower::new(&self.raw, &self.logs)
        }

        fn log(&self) -> PathBuf {
            self.logs.join("run/log.atif-e.jsonl")
        }
    }

    fn about(run_id: &str) -> About {
        About {
            run_id: run_id.to_owned(),
            session: "pc/alice".to_owned(),
            stream: "claude".to_owned(),
            work_folder: "/work".into(),
            started: 1,
            latest_end: LATEST_END,
            task: None,
            note: None,
        }
    }

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn look(follower: &mut Follower) -> Look {
        follower.look(&mut OsDisk, at(100)).unwrap()
    }

    fn events(log: &Path) -> Vec<(String, Event)> {
        let mut reader = Reader::new(File::open(log).unwrap());
        let mut events = Vec::new();
        while let Some(entry) = reader.next_entry().unwrap() {
            match entry {
                Entry::Event {
                    trajectory_id,
                    event,
                } => events.push((trajectory_id.unwrap(), *event)),
                other => panic!("{other:?}"),
            }
        }
        events
    }

    fn ids(log: &Path) -> Vec<String> {
        let ids = events(log)
            .into_iter()
            .map(|(trajectory, event)| format!("{trajectory} {}", event.event_id.unwrap()));
        ids.collect()
    }

    fn own(log: &Path, field: &str) -> Value {
        let (_, last) = events(log).pop().unwrap();
        let extensions = last.trajectory.unwrap().extensions;
        extensions["dev.oakprow.harbormaster"][field].clone()
    }

    fn status(log: &Path) -> String {
        let (_, last) = events(log).pop().unwrap();
        last.trajectory.unwrap().status.unwrap()
    }

    /// The ids of the log of a run that nothing disturbed.
    fn undisturbed(name: &str) -> Vec<String> {
        let folders = Folders::over(name, STREAM);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        ids(&folders.log())
    }

    /// Every file of the raw folder, by name.
    fn raw_files(folders: &Folders) -> Vec<(String, Vec<u8>)> {
        let entries = fs::read_dir(&folders.raw).unwrap();
        let mut files: Vec<(String, Vec<u8>)> = entries
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    /// Takes so many bytes and then has no space. A sync works `syncs` times.
    struct Full {
        bytes: usize,
        syncs: usize,
    }

    impl Full {
        fn after(bytes: usize) -> Self {
            Self {
                bytes,
                syncs: usize::MAX,
            }
        }
    }

    impl Disk for Full {
        fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            let taken = bytes.len().min(self.bytes);
            file.write_all(&bytes[..taken])?;
            self.bytes -= taken;
            if taken < bytes.len() {
                return Err(ErrorKind::StorageFull.into());
            }
            Ok(())
        }

        fn sync(&mut self, _: &File) -> io::Result<()> {
            self.syncs = self.syncs.checked_sub(1).ok_or(ErrorKind::StorageFull)?;
            Ok(())
        }
    }

    #[test]
    fn a_run_that_is_over_becomes_a_log_and_its_stream_stays() {
        let folders = Folders::over("whole", STREAM);
        let raw = raw_files(&folders);
        let names: Vec<&str> = raw.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["about.json", "end.json", "stream.jsonl"]);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        // Where each line of the stream starts.
        let at: Vec<usize> = std::iter::once(0)
            .chain(STREAM.match_indices('\n').map(|(end, _)| end + 1))
            .collect();
        assert_eq!(
            ids(&folders.log()),
            [
                "run begin".to_owned(),
                format!("run b{}#1", at[1]),
                format!("run b{}", at[1]),
                format!("run b{}", at[2]),
                format!("run b{}", at[3]),
                format!("run/s1 b{}#1", at[4]),
                format!("run/s1 b{}", at[4]),
                "run/s1 end".to_owned(),
                "run end".to_owned(),
            ]
        );
        assert_eq!(status(&folders.log()), "completed");
        assert_eq!(raw_files(&folders), raw);
        let mode = fs::metadata(folders.log()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_stream_is_followed_as_it_grows_byte_by_byte() {
        let expected = undisturbed("grows-whole");
        let folders = Folders::new("grows");
        let mut follower = folders.follower();
        for byte in STREAM.as_bytes() {
            folders.print(&[*byte]);
            assert_eq!(look(&mut follower), Look::Going);
        }
        folders.end(Outcome::Completed, false);
        assert_eq!(look(&mut follower), Look::Ended);
        assert_eq!(ids(&folders.log()), expected);
    }

    #[test]
    fn a_writer_stopped_at_any_byte_goes_on_where_it_stopped() {
        let expected = undisturbed("stopped-whole");
        for stop in 0.. {
            let folders = Folders::over("stopped", STREAM);
            let first = folders.follower().look(&mut Full::after(stop), at(100));
            if first.is_ok() {
                assert!(stop > 1000, "{stop}");
                return;
            }
            assert!(folders.raw.join("stream.jsonl").exists(), "{stop}");
            assert_eq!(look(&mut folders.follower()), Look::Ended, "{stop}");
            assert_eq!(ids(&folders.log()), expected, "{stop}");
        }
    }

    #[test]
    fn a_writer_without_space_goes_on_once_there_is_some() {
        let expected = undisturbed("space-whole");
        let folders = Folders::over("space", STREAM);
        let mut follower = folders.follower();
        let error = follower.look(&mut Full::after(700), at(100)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        follower.look(&mut Full::after(10), at(100)).unwrap_err();
        assert_eq!(look(&mut follower), Look::Ended);
        assert_eq!(ids(&folders.log()), expected);
    }

    #[test]
    fn the_stream_stays_until_the_log_and_its_folders_are_synced() {
        for syncs in 0..3 {
            let folders = Folders::over("unsynced", STREAM);
            let mut disk = Full {
                bytes: usize::MAX,
                syncs,
            };
            let mut follower = folders.follower();
            follower.look(&mut disk, at(100)).unwrap_err();
            assert!(folders.raw.join("stream.jsonl").exists());
            let written = fs::read(folders.log()).unwrap();

            // Another writer, as after a kill between `end` and the sync.
            assert_eq!(look(&mut folders.follower()), Look::Ended);

            assert!(folders.raw.join("stream.jsonl").exists());
            assert_eq!(fs::read(folders.log()).unwrap(), written);
        }
    }

    #[test]
    fn the_log_of_an_ended_run_is_written_again_before_its_sync() {
        let folders = Folders::over("again", STREAM);
        let mut disk = Full {
            bytes: usize::MAX,
            syncs: 0,
        };
        let mut follower = folders.follower();
        follower.look(&mut disk, at(100)).unwrap_err();
        // A sync that failed can have dropped what was not yet on the disk. It
        // is still to be written again after a write that failed too.
        for _ in 0..2 {
            let error = follower.look(&mut Full::after(0), at(100));
            assert_eq!(error.unwrap_err().kind(), ErrorKind::StorageFull);
            assert!(folders.raw.join("stream.jsonl").exists());
        }
        assert_eq!(look(&mut follower), Look::Ended);
        // It is on the disk now, so nothing is left to write.
        let after = follower.look(&mut Full::after(0), at(100));
        assert_eq!(after.unwrap(), Look::Ended);
    }

    #[test]
    fn a_log_written_again_after_a_failed_sync_holds_each_event_once() {
        let folders = Folders::over("again-once", STREAM);
        let mut disk = Full {
            bytes: usize::MAX,
            syncs: 0,
        };
        let mut follower = folders.follower();
        follower.look(&mut disk, at(100)).unwrap_err();
        let written = fs::read(folders.log()).unwrap();
        assert_eq!(look(&mut follower), Look::Ended);
        assert_eq!(fs::read(folders.log()).unwrap(), written);
    }

    #[test]
    fn an_ended_log_is_not_written_again_at_a_fresh_start() {
        let folders = Folders::over("fresh", STREAM);
        let raw = raw_files(&folders);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        let written = fs::read(folders.log()).unwrap();
        let log = File::options().write(true).open(folders.log()).unwrap();
        log.set_modified(at(1000)).unwrap();

        let mut follower = folders.follower();
        for _ in 0..2 {
            let again = follower.look(&mut Full::after(0), at(100));
            assert_eq!(again.unwrap(), Look::Ended);
        }

        assert_eq!(fs::read(folders.log()).unwrap(), written);
        let changed = fs::metadata(folders.log()).unwrap().modified().unwrap();
        assert_eq!(changed, at(1000));
        assert_eq!(raw_files(&folders), raw);
    }

    #[test]
    fn an_ended_log_is_synced_at_a_fresh_start() {
        let folders = Folders::over("fresh-sync", STREAM);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        for syncs in 0..3 {
            let mut disk = Full { bytes: 0, syncs };
            let error = folders.follower().look(&mut disk, at(100));
            assert_eq!(error.unwrap_err().kind(), ErrorKind::StorageFull);
        }
    }

    #[test]
    fn a_log_that_lost_its_end_is_translated_again() {
        let folders = Folders::over("lost-end", STREAM);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        let whole = ids(&folders.log());
        let written = fs::read_to_string(folders.log()).unwrap();
        let end = written.lines().last().unwrap();
        // As a power loss can leave it.
        fs::write(folders.log(), &written[..written.len() - end.len() - 1]).unwrap();
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        assert_eq!(ids(&folders.log()), whole);
    }

    #[test]
    fn a_removal_that_stopped_half_way_is_finished() {
        let folders = Folders::over("half", STREAM);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        for name in ["stream.jsonl", "end.json"] {
            fs::remove_file(folders.raw.join(name)).unwrap();
        }
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        remove_run(&mut OsDisk, &folders.raw).unwrap();
        assert!(!folders.raw.exists());
        // Also once nothing is left to remove.
        remove_run(&mut OsDisk, &folders.raw).unwrap();
    }

    #[test]
    fn a_linked_run_folder_is_not_emptied() {
        let folders = Folders::over("linked-removal", STREAM);
        let elsewhere = folders.raw.with_file_name("elsewhere");
        fs::rename(&folders.raw, &elsewhere).unwrap();
        symlink(&elsewhere, &folders.raw).unwrap();
        remove_run(&mut OsDisk, &folders.raw).unwrap_err();
        assert!(elsewhere.join("stream.jsonl").exists());
        assert!(elsewhere.join("about.json").exists());
    }

    #[test]
    fn a_folder_with_something_else_in_it_stays() {
        let folders = Folders::over("else", STREAM);
        folders.put("notes.txt", b"mine");
        folders.put("end.json.new", b"{");
        let raw = raw_files(&folders);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        assert_eq!(raw_files(&folders), raw);
        remove_run(&mut OsDisk, &folders.raw).unwrap();
        let left: Vec<_> = fs::read_dir(&folders.raw)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }

    #[test]
    fn a_run_without_an_end_is_lost_five_minutes_after_its_latest_end() {
        let folders = Folders::new("lost");
        folders.print(STREAM.lines().next().unwrap().as_bytes());
        folders.print(b"\n");
        let mut follower = folders.follower();
        let due = at(LATEST_END + 300);
        let before = due - Duration::from_millis(1);
        assert_eq!(follower.look(&mut OsDisk, before).unwrap(), Look::Going);
        assert_eq!(follower.look(&mut OsDisk, due).unwrap(), Look::Ended);
        assert_eq!(status(&folders.log()), "lost");
        assert_eq!(own(&folders.log(), "cut"), 0);
    }

    #[test]
    fn a_last_line_without_its_end_counts_as_cut_only_if_it_is_part() {
        for (name, last, cut) in [
            ("part", r#"{"type":"assi"#, 1),
            ("blank", "  ", 0),
            ("json", r#"{"type":"made-up"}"#, 0),
        ] {
            let folders = Folders::over(name, &format!("{STREAM}{last}"));
            assert_eq!(look(&mut folders.follower()), Look::Ended);
            assert_eq!(own(&folders.log(), "cut"), cut, "{name}");
            let unknown = u64::from(name == "json");
            assert_eq!(own(&folders.log(), "unknown"), unknown, "{name}");
        }
    }

    #[test]
    fn a_stream_that_the_waker_cut_counts_as_cut() {
        let folders = Folders::over("waker-cut", STREAM);
        folders.end(Outcome::Failed, true);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        assert_eq!(own(&folders.log(), "cut"), 1);
        assert_eq!(status(&folders.log()), "failed");
    }

    #[test]
    fn a_stream_removed_before_the_end_is_read_to_its_end_and_counts_as_cut() {
        let folders = Folders::new("vanished");
        let mut follower = folders.follower();
        assert_eq!(look(&mut follower), Look::Going);
        folders.print(STREAM.as_bytes());
        fs::remove_dir_all(&folders.raw).unwrap();
        assert_eq!(look(&mut follower), Look::Ended);
        assert_eq!(ids(&folders.log()), undisturbed("vanished-whole"));
        assert_eq!(own(&folders.log(), "cut"), 1);
        assert_eq!(look(&mut folders.follower()), Look::Gone);
    }

    #[test]
    fn a_stream_that_got_shorter_counts_as_cut() {
        let folders = Folders::new("shorter");
        folders.print(STREAM.as_bytes());
        let mut follower = folders.follower();
        assert_eq!(look(&mut follower), Look::Going);
        folders.put("stream.jsonl", b"{}\n");
        assert_eq!(look(&mut follower), Look::Ended);
        assert_eq!(own(&folders.log(), "cut"), 1);
    }

    #[test]
    fn a_log_that_the_stream_does_not_lead_to_is_left_alone() {
        let folders = Folders::new("other");
        folders.print(STREAM.as_bytes());
        assert_eq!(look(&mut folders.follower()), Look::Going);
        let log = fs::read(folders.log()).unwrap();
        folders.put("stream.jsonl", b"{\"type\":\"made-up\"}\n");
        folders.end(Outcome::Completed, false);
        let mut follower = folders.follower();
        assert_eq!(look(&mut follower), Look::LeftAlone);
        assert_eq!(look(&mut follower), Look::LeftAlone);
        assert_eq!(fs::read(folders.log()).unwrap(), log);
        assert!(folders.raw.join("stream.jsonl").exists());
    }

    #[test]
    fn a_log_whose_last_line_is_no_record_is_left_alone() {
        let folders = Folders::over("damaged", STREAM);
        fs::create_dir(folders.logs.join("run")).unwrap();
        fs::set_permissions(folders.logs.join("run"), Permissions::from_mode(0o700)).unwrap();
        fs::write(folders.log(), "damaged\n").unwrap();
        assert_eq!(look(&mut folders.follower()), Look::LeftAlone);
        assert_eq!(fs::read(folders.log()).unwrap(), b"damaged\n");
        assert!(folders.raw.join("stream.jsonl").exists());
    }

    /// What `end` and the line that says the log is full may take.
    const KEPT: u64 = 8192;

    #[test]
    fn a_log_at_its_limit_counts_one_cut_and_ends() {
        let folders = Folders::over("sizes", STREAM);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        let written = fs::read_to_string(folders.log()).unwrap();
        // The meta line and the first three events.
        let three: usize = written.split_inclusive('\n').take(4).map(str::len).sum();
        let three = three as u64;
        for (name, max, kept) in [
            ("at", three + KEPT, 3),
            ("over", three + KEPT + 1, 3),
            ("under", three + KEPT - 1, 2),
        ] {
            let folders = Folders::over(name, STREAM);
            assert_eq!(
                look(&mut folders.follower().max_log(max)),
                Look::Ended,
                "{name}"
            );
            let ids = ids(&folders.log());
            assert_eq!(ids[kept..], ["run cut", "run end"], "{name}");
            assert_eq!(own(&folders.log(), "cut"), 1, "{name}");
            assert_eq!(own(&folders.log(), "unreadable"), 1, "{name}");
            assert_eq!(status(&folders.log()), "completed", "{name}");
            assert!(fs::metadata(folders.log()).unwrap().len() <= max, "{name}");

            for stop in 0.. {
                let folders = Folders::over("full-stopped", STREAM);
                let mut follower = folders.follower().max_log(max);
                if follower.look(&mut Full::after(stop), at(100)).is_ok() {
                    break;
                }
                let mut follower = folders.follower().max_log(max);
                assert_eq!(look(&mut follower), Look::Ended, "{stop}");
                assert_eq!(self::ids(&folders.log()), ids, "{stop}");
                assert_eq!(own(&folders.log(), "cut"), 1, "{stop}");
            }
        }
    }

    #[test]
    fn times_never_go_back_and_a_line_without_one_has_the_moment_of_reading() {
        let line = |time: &str, text: &str| {
            format!(
                "{{\"type\":\"assistant\",{time}\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n"
            )
        };
        let folders = Folders::new("times");
        let early = "\"timestamp\":\"1970-01-01T00:00:01Z\",";
        folders.print(line(early, "a").as_bytes());
        folders.print(line("", "b").as_bytes());
        let mut follower = folders.follower();
        follower.look(&mut OsDisk, at(50)).unwrap();
        folders.print(line(early, "c").as_bytes());
        follower.look(&mut OsDisk, at(60)).unwrap();
        folders.print(line("", "d").as_bytes());
        // A writer that starts again, by a clock that was set back.
        folders.follower().look(&mut OsDisk, at(40)).unwrap();
        folders.print(line(early, "e").as_bytes());
        folders.follower().look(&mut OsDisk, at(90)).unwrap();
        folders.print(line("", "f").as_bytes());
        folders.follower().look(&mut OsDisk, at(90)).unwrap();
        let times: Vec<String> = events(&folders.log())
            .into_iter()
            .map(|(_, event)| event.timestamp.unwrap()[11..19].to_owned())
            .collect();
        assert_eq!(
            times,
            [
                "00:00:01", "00:00:01", "00:00:50", "00:00:50", "00:00:50", "00:00:50", "00:01:30"
            ]
        );
    }

    #[test]
    fn a_folder_that_is_not_ready_is_waited_for() {
        let folders = Folders::new("unready");
        let mut follower = folders.follower();
        for about in [&b""[..], b"{\"format\":1,"] {
            folders.put("about.json", about);
            assert_eq!(look(&mut follower), Look::Going);
        }
        fs::remove_file(folders.raw.join("about.json")).unwrap();
        assert_eq!(look(&mut follower), Look::Going);
        assert!(!folders.log().exists());
    }

    #[test]
    fn what_is_not_a_run_of_this_folder_is_refused() {
        let folders = Folders::over("renamed", STREAM);
        folders.put("about.json", &about("another").to_json().unwrap());
        folders.follower().look(&mut OsDisk, at(100)).unwrap_err();
        assert!(!folders.logs.join("another").exists());

        let folders = Folders::over("codex", STREAM);
        let mut other = about("run");
        other.stream = "codex".to_owned();
        folders.put("about.json", &other.to_json().unwrap());
        folders.follower().look(&mut OsDisk, at(100)).unwrap_err();
        assert!(folders.raw.join("stream.jsonl").exists());

        let folders = Folders::over("linked", STREAM);
        let elsewhere = folders.raw.with_file_name("elsewhere");
        fs::rename(&folders.raw, &elsewhere).unwrap();
        symlink(&elsewhere, &folders.raw).unwrap();
        folders.follower().look(&mut OsDisk, at(100)).unwrap_err();
        assert!(elsewhere.join("stream.jsonl").exists());
    }

    /// Text of the main agent and of a subagent that has not ended when the run
    /// does.
    const SPEAKING: &str = concat!(
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Testing."}]}}"#,
        "\n",
        r#"{"type":"assistant","agent_id":"s1","parent_tool_use_id":"c1","message":{"content":[{"type":"text","text":"Looking."}]}}"#,
        "\n",
    );

    /// Stops the writer of this run at every byte, and checks that the next one
    /// comes to the same log.
    fn stopped_anywhere(stream: &str, max: u64, ids: &[String], cut: u64) {
        for stop in 0.. {
            let folders = Folders::over(&format!("anywhere-{max}"), stream);
            let mut follower = folders.follower().max_log(max);
            if follower.look(&mut Full::after(stop), at(100)).is_ok() {
                return;
            }
            let mut follower = folders.follower().max_log(max);
            assert_eq!(look(&mut follower), Look::Ended, "{stop}");
            assert_eq!(self::ids(&folders.log()), ids, "{stop}");
            assert_eq!(own(&folders.log(), "cut"), cut, "{stop}");
        }
    }

    #[test]
    fn a_limit_at_the_end_of_a_subagent_is_counted_in_the_end() {
        let folders = Folders::over("ends-whole", SPEAKING);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        let whole = ids(&folders.log());
        let ends = whole.len() - 2;
        assert_eq!(whole[ends..], ["run/s1 end", "run end"]);
        let written = fs::read_to_string(folders.log()).unwrap();
        // The meta line, and then one line for each event.
        let through: usize = written
            .split_inclusive('\n')
            .take(ends + 2)
            .map(str::len)
            .sum();
        let fits = through as u64 + KEPT;
        for (name, max, cut) in [
            ("end-at", fits, 0),
            ("end-over", fits + 1, 0),
            ("end-under", fits - 1, 1),
        ] {
            let folders = Folders::over(name, SPEAKING);
            assert_eq!(look(&mut folders.follower().max_log(max)), Look::Ended);
            let mut expected = whole.clone();
            if cut == 1 {
                expected[ends] = "run cut".to_owned();
            }
            assert_eq!(ids(&folders.log()), expected, "{name}");
            assert_eq!(own(&folders.log(), "cut"), cut, "{name}");
            stopped_anywhere(SPEAKING, max, &expected, cut);
        }
    }

    #[test]
    fn the_ends_of_two_subagents_are_told_apart() {
        let stream = format!(
            "{SPEAKING}{}\n",
            r#"{"type":"assistant","agent_id":"s2","parent_tool_use_id":"c2","message":{"content":[{"type":"text","text":"Reading."}]}}"#
        );
        let folders = Folders::over("two-whole", &stream);
        assert_eq!(look(&mut folders.follower()), Look::Ended);
        let whole = ids(&folders.log());
        assert_eq!(
            whole[whole.len() - 3..],
            ["run/s1 end", "run/s2 end", "run end"]
        );
        stopped_anywhere(&stream, 32 << 20, &whole, 0);
    }

    #[test]
    fn a_log_that_was_left_alone_is_not_touched() {
        let folders = Folders::new("untouched");
        folders.print(STREAM.as_bytes());
        assert_eq!(look(&mut folders.follower()), Look::Going);
        let written = fs::read(folders.log()).unwrap();
        let log = File::options().write(true).open(folders.log()).unwrap();
        log.set_modified(at(1000)).unwrap();
        folders.put("stream.jsonl", b"{\"type\":\"made-up\"}\n");
        folders.end(Outcome::Completed, false);
        assert_eq!(look(&mut folders.follower()), Look::LeftAlone);
        assert_eq!(fs::read(folders.log()).unwrap(), written);
        // `clean` counts its two days from this.
        let changed = fs::metadata(folders.log()).unwrap().modified().unwrap();
        assert_eq!(changed, at(1000));
    }

    #[test]
    fn a_follower_that_left_a_log_alone_does_not_look_again() {
        let folders = Folders::new("stays");
        folders.print(STREAM.as_bytes());
        assert_eq!(look(&mut folders.follower()), Look::Going);
        folders.put("stream.jsonl", b"{\"type\":\"made-up\"}\n");
        folders.end(Outcome::Completed, false);
        let mut follower = folders.follower();
        assert_eq!(look(&mut follower), Look::LeftAlone);
        folders.put("stream.jsonl", STREAM.as_bytes());
        assert_eq!(look(&mut follower), Look::LeftAlone);
        assert!(folders.raw.join("stream.jsonl").exists());
    }

    #[test]
    fn times_do_not_go_back_after_a_log_that_was_full() {
        let folders = Folders::over("full-times", SPEAKING);
        let mut follower = folders.follower().max_log(KEPT);
        follower.look(&mut OsDisk, at(90)).unwrap();
        let written = fs::read_to_string(folders.log()).unwrap();
        let end = written.lines().last().unwrap();
        // As after a kill between `cut` and `end`, by a clock that was set back.
        let folders = Folders::over("full-times-again", SPEAKING);
        fs::create_dir(folders.logs.join("run")).unwrap();
        fs::set_permissions(folders.logs.join("run"), Permissions::from_mode(0o700)).unwrap();
        fs::write(folders.log(), &written[..written.len() - end.len() - 1]).unwrap();
        let mut follower = folders.follower().max_log(KEPT);
        assert_eq!(follower.look(&mut OsDisk, at(40)).unwrap(), Look::Ended);
        assert_eq!(ids(&folders.log()), ["run cut", "run end"]);
        for (_, event) in events(&folders.log()) {
            assert_eq!(event.timestamp.unwrap()[11..19], *"00:01:30");
        }
    }

    /// Removes so many files and then fails.
    struct Stuck(usize);

    impl Disk for Stuck {
        fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            OsDisk.write(file, bytes)
        }

        fn sync(&mut self, file: &File) -> io::Result<()> {
            OsDisk.sync(file)
        }

        fn remove(&mut self, file: &Path) -> io::Result<()> {
            self.0 = self.0.checked_sub(1).ok_or(ErrorKind::PermissionDenied)?;
            OsDisk.remove(file)
        }
    }

    #[test]
    fn about_is_the_last_file_of_a_run_to_be_removed() {
        for removals in 0..4 {
            let folders = Folders::over("stuck", STREAM);
            folders.put("end.json.new", b"{");
            assert_eq!(look(&mut folders.follower()), Look::Ended);
            let error = remove_run(&mut Stuck(removals), &folders.raw);
            assert_eq!(error.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert!(folders.raw.join("about.json").exists(), "{removals}");
            // The stream goes first.
            let stream = folders.raw.join("stream.jsonl").exists();
            assert_eq!(stream, removals == 0, "{removals}");
            assert_eq!(look(&mut folders.follower()), Look::Ended, "{removals}");
            remove_run(&mut OsDisk, &folders.raw).unwrap();
            assert!(!folders.raw.exists(), "{removals}");
        }
    }
}
