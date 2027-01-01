#[cfg(unix)]
mod unix {
    use std::fs::{self, File, Permissions};
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use harbormaster_atif::{About, End, Entry, Outcome, Reader};
    use harbormaster_atif_writer::{Disk, MAX_LOG_AGE, MAX_LOG_BYTES, OsDisk, Watch};

    const LATEST_END: u64 = 4_000_000_000;
    const LINE: &str = concat!(
        r#"{"type":"assistant","message":{"id":"a","content":[{"type":"text","text":"Testing."}]}}"#,
        "\n",
    );
    const WRITER: &str = env!("CARGO_BIN_EXE_harbormaster-atif-writer");

    fn private(path: &Path) {
        fs::create_dir_all(path).unwrap();
        mode(path, 0o700);
    }

    fn mode(path: &Path, bits: u32) {
        fs::set_permissions(path, Permissions::from_mode(bits)).unwrap();
    }

    struct Folders {
        streams: PathBuf,
        logs: PathBuf,
    }

    impl Folders {
        fn new(name: &str) -> Self {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("watch-{name}"));
            let _ = fs::remove_dir_all(&root);
            let folders = Self {
                streams: root.join("streams"),
                logs: root.join("logs"),
            };
            private(&folders.streams);
            private(&folders.logs);
            folders
        }

        /// A run that has started and printed these lines.
        fn start(&self, run: &str, lines: usize) {
            let raw = self.streams.join(run);
            private(&raw);
            fs::write(raw.join("stream.jsonl"), LINE.repeat(lines)).unwrap();
            let about = About {
                run_id: run.to_owned(),
                session: "pc/alice".to_owned(),
                stream: "claude".to_owned(),
                work_folder: "/work".into(),
                started: 1,
                latest_end: LATEST_END,
                task: None,
                note: None,
            };
            fs::write(raw.join("about.json"), about.to_json().unwrap()).unwrap();
        }

        fn end(&self, run: &str) {
            let end = End {
                outcome: Outcome::Completed,
                cut: false,
            };
            let file = self.streams.join(run).join("end.json");
            fs::write(file, end.to_json().unwrap()).unwrap();
        }

        fn over(&self, run: &str) {
            self.start(run, 1);
            self.end(run);
        }

        fn raw(&self, run: &str) -> bool {
            self.streams.join(run).exists()
        }

        fn log(&self, run: &str) -> PathBuf {
            self.logs.join(run).join("log.atif-e.jsonl")
        }

        /// Whether the log has its last line, the end of the run.
        fn ended(&self, run: &str) -> bool {
            fs::read_to_string(self.log(run))
                .is_ok_and(|log| log.ends_with('\n') && log.contains(r#""event_id":"end""#))
        }

        /// Gives the log this file time.
        fn changed(&self, run: &str, time: SystemTime) {
            let file = File::options().write(true).open(self.log(run)).unwrap();
            file.set_modified(time).unwrap();
        }

        fn log_time(&self, run: &str) -> SystemTime {
            fs::metadata(self.log(run)).unwrap().modified().unwrap()
        }

        /// The writer that follows these folders after another one.
        fn restart(&self, watch: Watch) -> Watch {
            drop(watch);
            let mut next = None;
            // A program that another test is starting holds the lock for a moment.
            wait_for("the lock", || {
                next = Watch::open(&self.streams, &self.logs).ok();
                next.is_some()
            });
            next.unwrap()
        }

        fn watch(&self) -> Watch {
            Watch::open(&self.streams, &self.logs).unwrap()
        }

        /// After a writer is dropped: a program that another test is starting
        /// holds its lock for a moment.
        fn watch_again(&self) -> Watch {
            let mut watch = None;
            wait_for("the lock", || {
                watch = Watch::open(&self.streams, &self.logs).ok();
                watch.is_some()
            });
            watch.unwrap()
        }

        fn refused(&self) -> String {
            match Watch::open(&self.streams, &self.logs) {
                Ok(_) => panic!("not refused"),
                Err(error) => error.to_string(),
            }
        }
    }

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn look(watch: &mut Watch, seconds: u64) -> Vec<String> {
        watch.look(&mut OsDisk, at(seconds))
    }

    fn ids(log: &Path) -> Vec<String> {
        let mut reader = Reader::new(File::open(log).unwrap());
        let mut ids = Vec::new();
        while let Some(entry) = reader.next_entry().unwrap() {
            if let Entry::Event { event, .. } = entry {
                ids.push(event.event_id.unwrap());
            }
        }
        ids
    }

    fn expected(lines: usize) -> Vec<String> {
        let middle = (0..lines).map(|line| format!("b{}", line * LINE.len()));
        std::iter::once("begin".to_owned())
            .chain(middle)
            .chain(std::iter::once("end".to_owned()))
            .collect()
    }

    #[test]
    fn a_broken_run_is_said_once_and_does_not_stop_the_others() {
        let folders = Folders::new("broken");
        for run in ["a", "b", "c"] {
            folders.over(run);
        }
        private(&folders.logs.join("b"));
        mode(&folders.logs.join("b"), 0o777);
        let mut watch = folders.watch();

        let said = look(&mut watch, 100);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("\"b\""), "{said:?}");
        for run in ["a", "c"] {
            assert_eq!(ids(&folders.log(run)), expected(1));
            assert!(folders.raw(run));
        }
        assert!(folders.raw("b"));
        assert!(!folders.log("b").exists());
        assert!(look(&mut watch, 110).is_empty());

        mode(&folders.logs.join("b"), 0o700);
        assert!(look(&mut watch, 119).is_empty());
        assert!(folders.raw("b"));
        assert!(!folders.log("b").exists(), "tried again too soon");
        assert!(look(&mut watch, 120).is_empty());
        assert_eq!(ids(&folders.log("b")), expected(1));
        assert!(folders.raw("b"));
    }

    #[test]
    fn a_clock_that_went_back_does_not_put_off_the_next_try() {
        let folders = Folders::new("clock");
        folders.over("a");
        private(&folders.logs.join("a"));
        mode(&folders.logs.join("a"), 0o777);
        let mut watch = folders.watch();
        assert_eq!(look(&mut watch, 100).len(), 1);
        mode(&folders.logs.join("a"), 0o700);
        look(&mut watch, 50);
        assert_eq!(ids(&folders.log("a")), expected(1));
        assert!(folders.raw("a"));
    }

    struct NoSpace;

    impl Disk for NoSpace {
        fn write(&mut self, _: &mut File, _: &[u8]) -> io::Result<()> {
            Err(ErrorKind::StorageFull.into())
        }

        fn sync(&mut self, _: &File) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_disk_without_space_is_said_once_for_each_run() {
        let folders = Folders::new("space");
        folders.over("a");
        folders.over("b");
        let mut watch = folders.watch();
        assert_eq!(watch.look(&mut NoSpace, at(100)).len(), 2);
        assert!(watch.look(&mut NoSpace, at(110)).is_empty());
        assert!(folders.raw("a") && folders.raw("b"));
        assert!(look(&mut watch, 120).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
        assert_eq!(ids(&folders.log("b")), expected(1));
    }

    #[test]
    fn a_folder_is_followed_once_it_has_about_json() {
        let folders = Folders::new("later");
        private(&folders.streams.join("a"));
        fs::write(folders.streams.join("file"), "").unwrap();
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        assert!(!folders.logs.join("a").exists());
        folders.over("a");
        assert!(look(&mut watch, 101).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
    }

    #[test]
    fn a_run_whose_folder_vanishes_gets_an_end() {
        let folders = Folders::new("vanish");
        folders.start("a", 1);
        folders.start("b", 1);
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        fs::remove_dir_all(folders.streams.join("a")).unwrap();
        assert!(look(&mut watch, 101).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
        folders.end("b");
        assert!(look(&mut watch, 102).is_empty());
        assert_eq!(ids(&folders.log("b")), expected(1));
    }

    #[test]
    fn a_broken_run_that_vanishes_is_forgotten() {
        let folders = Folders::new("forgotten");
        folders.over("a");
        private(&folders.logs.join("a"));
        mode(&folders.logs.join("a"), 0o777);
        let mut watch = folders.watch();
        assert_eq!(look(&mut watch, 100).len(), 1);
        fs::remove_dir_all(folders.streams.join("a")).unwrap();
        assert!(look(&mut watch, 110).is_empty());
        mode(&folders.logs.join("a"), 0o700);
        // Not waited for: it is a run that was never seen.
        folders.over("a");
        look(&mut watch, 111);
        assert_eq!(ids(&folders.log("a")), expected(1));
        assert!(folders.raw("a"));
    }

    #[test]
    fn a_log_left_alone_is_said_once_and_forgotten_with_its_folder() {
        let folders = Folders::new("alone");
        folders.over("a");
        private(&folders.logs.join("a"));
        fs::write(folders.log("a"), "not a record\n").unwrap();
        let mut watch = folders.watch();
        let said = look(&mut watch, 100);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(look(&mut watch, 200).is_empty());
        assert!(folders.raw("a"));

        fs::remove_dir_all(folders.streams.join("a")).unwrap();
        assert!(look(&mut watch, 201).is_empty());
        fs::remove_file(folders.log("a")).unwrap();
        folders.over("a");
        assert!(look(&mut watch, 202).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
    }

    #[test]
    fn a_second_writer_is_refused_while_the_first_is_there() {
        let folders = Folders::new("second");
        let first = folders.watch();
        assert!(folders.refused().contains("another writer"));
        drop(first);
        // A program that another test is starting holds the lock for a moment.
        wait_for("the lock", || {
            Watch::open(&folders.streams, &folders.logs).is_ok()
        });
        let lock = fs::metadata(folders.logs.join("follow.lock")).unwrap();
        assert_eq!(lock.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn folders_are_refused_as_by_clean() {
        let folders = Folders::new("refused");
        for folder in [&folders.streams, &folders.logs] {
            mode(folder, 0o770);
            folders.refused();
            mode(folder, 0o700);
        }
        let link = folders.logs.with_file_name("link");
        symlink(&folders.logs, &link).unwrap();
        assert!(Watch::open(&folders.streams, &link).is_err());
        assert!(Watch::open(&link, &folders.logs).is_err());
        assert!(Watch::open(&folders.streams, &folders.streams).is_err());
        let inside = folders.streams.join("inside");
        private(&inside);
        assert!(Watch::open(&folders.streams, &inside).is_err());
        assert!(Watch::open(&inside, &folders.streams).is_err());
        symlink(
            folders.logs.with_file_name("elsewhere"),
            folders.logs.join("follow.lock"),
        )
        .unwrap();
        folders.refused();
        assert!(!folders.logs.with_file_name("elsewhere").exists());
    }

    #[test]
    fn a_folder_that_others_can_write_to_later_stops_the_work_until_it_is_private() {
        let folders = Folders::new("opened");
        let mut watch = folders.watch();
        folders.over("a");
        for (folder, seconds) in [(&folders.streams, 100), (&folders.logs, 200)] {
            mode(folder, 0o770);
            assert_eq!(look(&mut watch, seconds).len(), 1);
            assert!(look(&mut watch, seconds + 1).is_empty());
            assert!(folders.raw("a"));
            assert!(!folders.log("a").exists());
            mode(folder, 0o700);
        }
        assert!(look(&mut watch, 300).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
        assert!(folders.raw("a"));
    }

    #[test]
    fn old_logs_are_removed_once_an_hour() {
        let folders = Folders::new("hourly");
        let now = 100 * 24 * 60 * 60;
        let old = |run: &str| {
            private(&folders.logs.join(run));
            fs::write(folders.log(run), "{}\n").unwrap();
            let file = File::options().write(true).open(folders.log(run)).unwrap();
            file.set_modified(at(now - 20 * 24 * 60 * 60)).unwrap();
        };
        let mut watch = folders.watch();
        old("first");
        assert!(look(&mut watch, now).is_empty());
        assert!(!folders.log("first").exists());
        old("second");
        look(&mut watch, now + 3599);
        assert!(folders.log("second").exists());
        look(&mut watch, now + 3600);
        assert!(!folders.log("second").exists());
    }

    #[test]
    fn an_ended_run_is_not_read_again_while_its_folder_is_there() {
        let folders = Folders::new("kept");
        folders.over("a");
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        folders.changed("a", at(50));
        // A look at the run would now fail on any of these.
        fs::write(folders.streams.join("a/about.json"), "no run").unwrap();
        fs::remove_file(folders.streams.join("a/stream.jsonl")).unwrap();
        private(&folders.streams.join("a/stream.jsonl"));
        mode(&folders.log("a"), 0o000);
        for seconds in [101, 120] {
            assert!(look(&mut watch, seconds).is_empty());
        }
        assert_eq!(folders.log_time("a"), at(50));
    }

    #[test]
    fn a_removed_log_is_not_written_anew_and_its_raw_output_goes() {
        let folders = Folders::new("removed");
        folders.over("a");
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        fs::remove_file(folders.log("a")).unwrap();
        assert!(look(&mut watch, 101).is_empty());
        assert!(look(&mut watch, 3699).is_empty());
        assert!(!folders.log("a").exists());
        assert!(folders.raw("a"));
        assert!(look(&mut watch, 3700).is_empty());
        assert!(!folders.raw("a"));
        assert!(!folders.log("a").exists());
        // The name was forgotten with its folder.
        assert!(look(&mut watch, 3701).is_empty());
        folders.over("a");
        assert!(look(&mut watch, 3702).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
    }

    const NOW: u64 = 100 * 24 * 60 * 60;

    #[test]
    fn raw_output_goes_with_a_log_older_than_the_log_age() {
        let folders = Folders::new("age");
        let second = Duration::from_secs(1);
        let changed = [
            ("under", at(NOW) - (MAX_LOG_AGE - second)),
            ("at", at(NOW) - MAX_LOG_AGE),
            ("over", at(NOW) - (MAX_LOG_AGE + second)),
            ("future", at(NOW) + MAX_LOG_AGE + MAX_LOG_AGE),
        ];
        for (run, _) in changed {
            folders.over(run);
        }
        let mut watch = folders.watch();
        assert!(look(&mut watch, NOW - 3600).is_empty());
        for (run, time) in changed {
            folders.changed(run, time);
        }
        assert!(look(&mut watch, NOW).is_empty());
        for (run, _) in changed {
            let kept = run != "over";
            assert_eq!(folders.raw(run), kept, "{run}");
            assert_eq!(folders.log(run).exists(), kept, "{run}");
        }
    }

    #[test]
    fn after_a_restart_an_old_run_is_removed_and_its_log_not_made_anew() {
        let folders = Folders::new("restart");
        folders.over("a");
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        folders.changed("a", at(NOW) - MAX_LOG_AGE - MAX_LOG_AGE);
        let mut watch = folders.restart(watch);
        assert!(look(&mut watch, NOW).is_empty());
        assert!(!folders.raw("a"));
        assert!(!folders.log("a").exists());
        assert!(look(&mut watch, NOW + 1).is_empty());
        assert!(!folders.log("a").exists());
    }

    #[test]
    fn raw_output_goes_at_once_with_a_log_removed_by_size() {
        let folders = Folders::new("size");
        folders.over("a");
        let mut watch = folders.watch();
        assert!(look(&mut watch, NOW - 3600).is_empty());
        let log = File::options().write(true).open(folders.log("a")).unwrap();
        log.set_len(2 << 30).unwrap();
        // Quiet for long enough to count as ended without being read.
        folders.changed("a", at(NOW - 3 * 24 * 60 * 60));
        assert!(look(&mut watch, NOW).is_empty());
        assert!(!folders.log("a").exists());
        assert!(!folders.raw("a"));
    }

    /// Cannot remove the files of the run `a`, and sees that the log of a run is
    /// still there while its files are removed by age.
    struct Stuck<'a>(&'a Folders);

    impl Disk for Stuck<'_> {
        fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            OsDisk.write(file, bytes)
        }

        fn sync(&mut self, file: &File) -> io::Result<()> {
            OsDisk.sync(file)
        }

        fn remove(&mut self, file: &Path) -> io::Result<()> {
            let run = file.parent().and_then(Path::file_name).unwrap();
            let run = run.to_str().unwrap();
            assert!(self.0.log(run).exists(), "the log of {run} went first");
            if run == "a" {
                return Err(ErrorKind::PermissionDenied.into());
            }
            OsDisk.remove(file)
        }
    }

    #[test]
    fn a_raw_removal_that_fails_keeps_the_log_and_is_said_once() {
        let folders = Folders::new("stuck");
        folders.over("a");
        folders.over("b");
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        for run in ["a", "b"] {
            folders.changed(run, at(NOW) - MAX_LOG_AGE - MAX_LOG_AGE);
        }
        let said = watch.look(&mut Stuck(&folders), at(NOW));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("\"a\""), "{said:?}");
        assert!(folders.raw("a") && folders.log("a").exists());
        assert!(!folders.raw("b") && !folders.log("b").exists());

        let said = watch.look(&mut Stuck(&folders), at(NOW + 3600));
        assert!(said.is_empty(), "{said:?}");
        assert!(folders.raw("a") && folders.log("a").exists());

        assert!(look(&mut watch, NOW + 7200).is_empty());
        assert!(!folders.raw("a") && !folders.log("a").exists());
    }

    struct NoRemoval;

    impl Disk for NoRemoval {
        fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            OsDisk.write(file, bytes)
        }

        fn sync(&mut self, file: &File) -> io::Result<()> {
            OsDisk.sync(file)
        }

        fn remove(&mut self, _: &Path) -> io::Result<()> {
            Err(ErrorKind::PermissionDenied.into())
        }
    }

    #[test]
    fn a_log_kept_for_its_raw_output_still_goes_by_size() {
        let folders = Folders::new("held");
        folders.over("a");
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        let log = File::options().write(true).open(folders.log("a")).unwrap();
        log.set_len(2 << 30).unwrap();
        folders.changed("a", at(NOW) - MAX_LOG_AGE - MAX_LOG_AGE);
        assert_eq!(watch.look(&mut NoRemoval, at(NOW)).len(), 1);
        assert!(!folders.log("a").exists());
        assert!(folders.raw("a"));
    }

    #[test]
    fn a_run_that_is_not_ended_keeps_its_raw_output() {
        let folders = Folders::new("open");
        folders.start("going", 1);
        folders.over("alone");
        private(&folders.logs.join("alone"));
        fs::write(folders.log("alone"), "not a record\n").unwrap();
        folders.over("broken");
        private(&folders.logs.join("broken"));
        fs::write(folders.log("broken"), "").unwrap();
        mode(&folders.logs.join("broken"), 0o777);
        let mut watch = folders.watch();
        assert_eq!(look(&mut watch, NOW - 3600).len(), 2);
        for run in ["going", "alone", "broken"] {
            folders.changed(run, at(NOW) - MAX_LOG_AGE - MAX_LOG_AGE);
        }
        look(&mut watch, NOW);
        for run in ["going", "alone"] {
            assert!(folders.log(run).exists(), "{run}");
            fs::remove_file(folders.log(run)).unwrap();
        }
        look(&mut watch, NOW + 3600);
        for run in ["going", "alone", "broken"] {
            assert!(
                folders.streams.join(run).join("stream.jsonl").exists(),
                "{run}"
            );
            assert!(
                folders.streams.join(run).join("about.json").exists(),
                "{run}"
            );
        }
    }

    const DAY: u64 = 24 * 60 * 60;

    fn dated(path: &Path, seconds: u64) {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(at(seconds)).unwrap();
    }

    #[test]
    fn the_first_and_the_hourly_clean_keep_the_log_of_a_followed_run() {
        let folders = Folders::new("followed");
        folders.start("a", 1);
        assert!(look(&mut folders.watch(), NOW).is_empty());
        dated(&folders.log("a"), NOW - 20 * DAY);

        let mut watch = folders.watch_again();
        assert!(look(&mut watch, NOW).is_empty());
        assert!(folders.log("a").exists(), "gone at the first clean");

        dated(&folders.log("a"), NOW - 20 * DAY);
        assert!(look(&mut watch, NOW + 3600).is_empty());
        assert!(folders.log("a").exists(), "gone at the hourly clean");

        folders.end("a");
        assert!(look(&mut watch, NOW + 3601).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
    }

    #[test]
    fn the_log_of_a_followed_run_does_not_count_towards_the_size_limit() {
        let folders = Folders::new("full");
        folders.start("a", 1);
        assert!(look(&mut folders.watch(), NOW).is_empty());
        dated(&folders.log("a"), NOW - 4 * DAY);
        private(&folders.logs.join("other"));
        // Sparse: it takes no room on the disk.
        let other = File::create(folders.log("other")).unwrap();
        other.set_len(MAX_LOG_BYTES).unwrap();
        dated(&folders.log("other"), NOW - 3 * DAY);

        let mut watch = folders.watch_again();
        assert!(look(&mut watch, NOW).is_empty());
        assert!(folders.log("a").exists());
        assert!(folders.log("other").exists());

        other.set_len(MAX_LOG_BYTES + 1).unwrap();
        dated(&folders.log("other"), NOW - 3 * DAY);
        assert!(look(&mut watch, NOW + 3600).is_empty());
        assert!(folders.log("a").exists());
        assert!(!folders.log("other").exists());
    }

    #[test]
    fn the_log_of_a_broken_run_is_kept() {
        let folders = Folders::new("broken-kept");
        folders.over("a");
        let mut watch = folders.watch();
        assert_eq!(watch.look(&mut NoSpace, at(NOW - 3600)).len(), 1);
        dated(&folders.log("a"), NOW - 20 * DAY);
        assert!(watch.look(&mut NoSpace, at(NOW)).is_empty());
        assert!(folders.log("a").exists());
    }

    #[test]
    fn the_log_of_a_run_left_alone_is_kept() {
        let folders = Folders::new("alone-kept");
        folders.over("a");
        private(&folders.logs.join("a"));
        fs::write(folders.log("a"), "not a record\n").unwrap();
        let mut watch = folders.watch();
        assert_eq!(look(&mut watch, NOW - 3600).len(), 1);
        dated(&folders.log("a"), NOW - 20 * DAY);
        assert!(look(&mut watch, NOW).is_empty());
        assert!(folders.log("a").exists());
    }

    #[test]
    fn a_look_that_cannot_list_the_runs_does_not_clean() {
        let folders = Folders::new("unlisted");
        folders.start("a", 1);
        assert!(look(&mut folders.watch(), NOW).is_empty());
        dated(&folders.log("a"), NOW - 20 * DAY);
        let mut watch = folders.watch_again();
        // Its folders can be reached, but not listed.
        mode(&folders.streams, 0o300);
        let said = look(&mut watch, NOW);
        let kept = folders.log("a").exists();
        mode(&folders.streams, 0o700);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("cannot list the runs: "), "{said:?}");
        assert!(kept);

        private(&folders.logs.join("other"));
        fs::write(folders.log("other"), "{}\n").unwrap();
        dated(&folders.log("other"), NOW - 20 * DAY);
        assert!(look(&mut watch, NOW + 1).is_empty());
        assert!(!folders.log("other").exists(), "not cleaned");
        assert!(folders.log("a").exists());
    }

    #[test]
    fn a_removal_of_raw_files_that_stopped_is_finished_once_the_run_is_over() {
        let folders = Folders::new("half");
        folders.start("a", 1);
        fs::remove_file(folders.streams.join("a/stream.jsonl")).unwrap();
        let mut watch = folders.watch();
        assert!(look(&mut watch, LATEST_END + 299).is_empty());
        assert!(folders.raw("a"));
        let said = watch.look(&mut NoRemoval, at(LATEST_END + 300));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("\"a\""), "{said:?}");
        assert!(folders.raw("a"));
        assert!(look(&mut watch, LATEST_END + 310).is_empty());
        assert!(!folders.raw("a"));
    }

    #[test]
    fn a_removal_of_raw_files_is_not_finished_while_the_runs_cannot_be_listed() {
        let folders = Folders::new("half-unlisted");
        folders.start("a", 1);
        fs::remove_file(folders.streams.join("a/stream.jsonl")).unwrap();
        let mut watch = folders.watch();
        assert!(look(&mut watch, LATEST_END).is_empty());
        mode(&folders.streams, 0o300);
        let said = look(&mut watch, LATEST_END + 300);
        let kept = folders.raw("a");
        mode(&folders.streams, 0o700);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("cannot list the runs: "), "{said:?}");
        assert!(kept);
        assert!(look(&mut watch, LATEST_END + 301).is_empty());
        assert!(!folders.raw("a"));
    }

    #[test]
    fn a_run_that_was_seen_is_followed_while_the_runs_cannot_be_listed() {
        let folders = Folders::new("seen-unlisted");
        folders.start("a", 1);
        let mut watch = folders.watch();
        assert!(look(&mut watch, 100).is_empty());
        folders.start("a", 2);
        mode(&folders.streams, 0o300);
        let said = look(&mut watch, 101);
        mode(&folders.streams, 0o700);
        assert_eq!(said.len(), 1, "{said:?}");
        let mut so_far = expected(2);
        so_far.pop();
        assert_eq!(ids(&folders.log("a")), so_far);
    }

    #[test]
    fn a_removal_that_failed_is_not_finished_once_the_stream_is_there_again() {
        let folders = Folders::new("left-over-reset");
        folders.start("a", 1);
        fs::remove_file(folders.streams.join("a/stream.jsonl")).unwrap();
        let mut watch = folders.watch();
        // The run looks left over, but finishing the removal fails.
        let said = watch.look(&mut NoRemoval, at(LATEST_END + 300));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(folders.raw("a"));

        // The stream is there again before the next try, so the run is followed.
        folders.start("a", 1);
        folders.end("a");
        assert!(look(&mut watch, LATEST_END + 310).is_empty());
        assert!(folders.raw("a"));
        assert_eq!(ids(&folders.log("a")), expected(1));
    }

    #[test]
    fn a_run_with_a_log_and_no_stream_is_waited_for() {
        let folders = Folders::new("half-logged");
        folders.start("a", 1);
        assert!(look(&mut folders.watch(), NOW).is_empty());
        fs::remove_file(folders.streams.join("a/stream.jsonl")).unwrap();
        let mut watch = folders.watch_again();
        assert!(look(&mut watch, LATEST_END + 300).is_empty());
        assert!(folders.streams.join("a/about.json").exists());
    }

    /// Fails every write, each time with another message.
    #[derive(Default)]
    struct Faults(u32);

    impl Disk for Faults {
        fn write(&mut self, _: &mut File, _: &[u8]) -> io::Result<()> {
            self.0 += 1;
            Err(io::Error::other(format!("fault {}", self.0)))
        }

        fn sync(&mut self, _: &File) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn at_most_8_different_messages_are_said_for_one_run() {
        let folders = Folders::new("messages");
        folders.over("a");
        let mut watch = folders.watch();
        let mut disk = Faults::default();
        let mut said = |seconds| watch.look(&mut disk, at(seconds));
        for fault in 1..=8 {
            let messages = said(100 + 10 * fault);
            assert_eq!(messages.len(), 1, "{messages:?}");
            assert!(
                messages[0].contains(&format!("fault {fault};")),
                "{messages:?}"
            );
        }
        assert!(said(190).is_empty());
        assert_eq!(disk.0, 9, "the ninth message was not one of its own");
    }

    #[test]
    fn a_broken_run_that_vanishes_is_dropped_before_it_is_tried_again() {
        let folders = Folders::new("dropped");
        folders.over("a");
        let mut watch = folders.watch();
        assert_eq!(watch.look(&mut NoSpace, at(100)).len(), 1);
        fs::remove_dir_all(folders.streams.join("a")).unwrap();
        assert!(look(&mut watch, 101).is_empty());
        folders.over("a");
        assert!(look(&mut watch, 102).is_empty());
        assert_eq!(ids(&folders.log("a")), expected(1));
        assert!(folders.raw("a"));
    }

    // A run that is still followed keeps its log, so a clean shows which runs
    // are. The one in the look that ends a run is the only one that can.
    #[test]
    fn a_run_that_ended_is_followed_no_more() {
        let folders = Folders::new("ended");
        folders.over("a");
        // Long after the log is written, by the clock that the clean is given.
        assert!(look(&mut folders.watch(), 3_000_000_000).is_empty());
        assert!(!folders.raw("a"));
        assert!(!folders.log("a").exists());
    }

    // A run that is still followed keeps its log, so the hourly clean shows
    // which runs are.
    #[test]
    fn a_run_that_is_gone_is_followed_no_more() {
        let folders = Folders::new("gone");
        folders.over("a");
        let mut watch = folders.watch();
        assert_eq!(watch.look(&mut NoSpace, at(NOW)).len(), 1);
        fs::remove_dir_all(folders.streams.join("a")).unwrap();
        assert!(look(&mut watch, NOW + 1).is_empty());
        dated(&folders.log("a"), NOW - 20 * DAY);
        assert!(look(&mut watch, NOW + 3600).is_empty());
        assert!(!folders.log("a").exists());
    }

    #[test]
    fn a_log_that_cannot_be_cleaned_is_said() {
        let folders = Folders::new("uncleanable");
        let stuck = folders.logs.join("a");
        private(&stuck);
        fs::write(folders.log("a"), "{}\n").unwrap();
        dated(&folders.log("a"), NOW - 20 * DAY);
        mode(&stuck, 0o500);
        let mut watch = folders.watch();
        let first = look(&mut watch, NOW);
        let second = look(&mut watch, NOW + 3600);
        mode(&stuck, 0o700);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].starts_with("cannot clean: "), "{first:?}");
        assert!(second.is_empty(), "{second:?}");
    }

    /// The real program, killed when dropped.
    struct Running(Child);

    impl Running {
        fn start(folders: &Folders) -> Self {
            let child = Command::new(WRITER)
                .arg("follow")
                .args([&folders.streams, &folders.logs])
                .stderr(Stdio::piped())
                .spawn();
            Self(child.unwrap())
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(30), "{what}");
            thread::sleep(Duration::from_micros(200));
        }
    }

    #[test]
    fn a_second_program_is_refused() {
        let folders = Folders::new("programs");
        let _first = Running::start(&folders);
        wait_for("the lock", || folders.logs.join("follow.lock").exists());
        folders.over("a");
        wait_for("the first", || folders.ended("a"));
        assert!(folders.raw("a"));
        let mut second = Running::start(&folders);
        wait_for("the second", || second.0.try_wait().unwrap().is_some());
        assert_eq!(second.0.wait().unwrap().code(), Some(2));
        let mut said = String::new();
        let stderr = second.0.stderr.as_mut().unwrap();
        stderr.read_to_string(&mut said).unwrap();
        assert!(said.contains("another writer"), "{said}");
    }

    #[test]
    fn a_program_killed_at_any_moment_neither_doubles_nor_loses_an_event() {
        const PART: usize = 5000;
        const PARTS: usize = 8;
        let folders = Folders::new("killed");
        folders.start("a", 0);
        let stream = folders.streams.join("a/stream.jsonl");
        let written = || fs::metadata(folders.log("a")).map_or(0, |log| log.len());
        for part in 0..PARTS {
            let mut file = File::options().append(true).open(&stream).unwrap();
            file.write_all(LINE.repeat(PART).as_bytes()).unwrap();
            let before = written();
            let running = Running::start(&folders);
            wait_for("more of the log", || written() > before);
            thread::sleep(Duration::from_millis(part as u64));
            drop(running);
            assert!(folders.raw("a"));
        }
        folders.end("a");
        let _running = Running::start(&folders);
        wait_for("the end", || folders.ended("a"));
        assert!(folders.raw("a"));
        assert_eq!(ids(&folders.log("a")), expected(PART * PARTS));
    }
}
