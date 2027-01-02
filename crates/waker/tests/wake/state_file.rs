use std::fs;
use std::path::{Path, PathBuf};

use crate::board::{Seen, Waker, alice, note, task};
use harbormaster_waker::state::State;
use harbormaster_waker::state_file::{StateError, StateFile};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("harbormaster-waker-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn state(&self) -> PathBuf {
        self.0.join("state")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load(path: &Path) -> Result<State, StateError> {
    StateFile::open(path)?.load()
}

/// A saved state file. The one in the repository spells out the character that turns text
/// around, so that whoever reads it sees it.
fn saved(text: &str) -> String {
    assert_eq!(text.matches("<U+202E>").count(), 1);
    text.replace("\r\n", "\n").replace("<U+202E>", "\u{202e}")
}

/// A state with something in every part of it.
fn full() -> (Waker, Seen) {
    let mut waker = Waker::new(alice());
    let seen = Seen {
        tasks: vec![task("t \u{202e}1", Some("pc/alice"), 2)],
        notes: vec![note("n1", "pc/bob", "", 90, "@pc/alice look")],
    };
    assert!(waker.look(&seen, 1000).is_some());
    waker.state.run_ended("pc/alice", false, 1001);
    (waker, seen)
}

#[test]
fn a_state_comes_back_as_it_was_written() {
    let folder = Folder::new("round-trip");
    let file = StateFile::open(&folder.state()).unwrap();
    assert_eq!(file.load().unwrap(), State::default());
    let (waker, _) = full();
    file.save(&waker.state).unwrap();
    assert_eq!(file.load().unwrap(), waker.state);
    file.save(&State::default()).unwrap();
    assert_eq!(file.load().unwrap(), State::default());
    let mut names: Vec<_> = fs::read_dir(&folder.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["state", "state.lock"]);
}

/// The write comes before the start, so a waker that dies right after it does not start the
/// same thing again, whether the program was started or not.
#[test]
fn a_restart_after_the_write_starts_nothing_twice() {
    let folder = Folder::new("restart");
    let mut waker = Waker::new(alice());
    let seen = Seen {
        tasks: Vec::new(),
        notes: vec![note("n1", "pc/bob", "", 90, "@pc/alice look")],
    };
    let decision = waker.decide(&seen, 1000);
    assert!(decision.start.is_some());
    StateFile::open(&folder.state())
        .unwrap()
        .save(&decision.state)
        .unwrap();

    waker.state = load(&folder.state()).unwrap();
    assert_eq!(waker.look(&seen, 1001), None);
    waker.state.run_ended("pc/alice", true, 1002);
    assert_eq!(waker.look(&seen, 1003), None);
}

/// A file that some earlier version wrote. If this test fails, the format has changed and
/// needs another number.
#[test]
fn the_format_stays_the_same() {
    let folder = Folder::new("format");
    let text = saved(include_str!("state-1.txt"));
    fs::write(folder.state(), &text).unwrap();
    let file = StateFile::open(&folder.state()).unwrap();
    let state = file.load().unwrap();
    assert_eq!(state, full().0.state);
    file.save(&state).unwrap();
    assert_eq!(fs::read_to_string(folder.state()).unwrap(), text);
}

/// A run that is going on has its process group in the file, and one that is over has none.
#[test]
fn the_group_of_a_run_is_kept_until_the_run_is_over() {
    let folder = Folder::new("group");
    let text = saved(include_str!("state-1-running.txt"));
    fs::write(folder.state(), &text).unwrap();
    let file = StateFile::open(&folder.state()).unwrap();

    let (mut waker, seen) = full();
    waker.state.run_ended("pc/alice", true, 1002);
    assert!(waker.look(&seen, 1003).is_some());
    waker.state.run_in_group("pc/alice", 4321);
    assert_eq!(file.load().unwrap(), waker.state);
    file.save(&waker.state).unwrap();
    assert_eq!(fs::read_to_string(folder.state()).unwrap(), text);

    waker.state.run_cut_off("pc/alice");
    file.save(&waker.state).unwrap();
    let written = fs::read_to_string(folder.state()).unwrap();
    assert!(!written.contains("group"), "{written}");
}

#[test]
fn a_damaged_file_is_never_an_empty_state() {
    let folder = Folder::new("damaged");
    let path = folder.state();
    StateFile::open(&path)
        .unwrap()
        .save(&full().0.state)
        .unwrap();
    let whole = fs::read(&path).unwrap();
    for length in 0..whole.len() {
        fs::write(&path, &whole[..length]).unwrap();
        assert!(load(&path).is_err(), "cut to {length} bytes");
    }
    for at in 0..whole.len() {
        let mut changed = whole.clone();
        changed[at] ^= 1;
        fs::write(&path, &changed).unwrap();
        assert!(load(&path).is_err(), "byte {at} changed");
    }
    fs::write(&path, vec![0; whole.len()]).unwrap();
    assert!(matches!(load(&path), Err(StateError::Damaged)));
    fs::write(&path, &whole).unwrap();
    assert!(load(&path).is_ok());
}

#[test]
fn another_format_is_refused_and_left_alone() {
    let folder = Folder::new("newer");
    let text = "harbormaster-waker state 2\nsomething else\n";
    fs::write(folder.state(), text).unwrap();
    assert!(matches!(
        load(&folder.state()),
        Err(StateError::OtherFormat)
    ));
    assert_eq!(fs::read_to_string(folder.state()).unwrap(), text);
}

/// The limit is 64 MiB. Both files have holes where the file system allows it.
#[test]
fn a_file_over_the_size_limit_is_damaged_and_one_at_the_limit_is_read() {
    const LIMIT: u64 = 64 * 1024 * 1024;
    let folder = Folder::new("size");
    let path = folder.state();
    fs::write(&path, "harbormaster-waker state 2\n").unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();

    file.set_len(LIMIT).unwrap();
    let read = load(&path);
    assert!(matches!(read, Err(StateError::OtherFormat)), "{read:?}");

    file.set_len(LIMIT + 1).unwrap();
    let read = load(&path);
    assert!(matches!(read, Err(StateError::Damaged)), "{read:?}");
}

#[test]
fn a_second_waker_is_refused_until_the_first_is_gone() {
    let folder = Folder::new("lock");
    fs::create_dir(folder.0.join("sub")).unwrap();
    let first = StateFile::open(&folder.state()).unwrap();
    // The lock holds through writes, and for another way to the same file.
    first.save(&State::default()).unwrap();
    let detour = folder.0.join("sub").join("..").join("state");
    for path in [folder.state(), detour] {
        let second = StateFile::open(&path);
        assert!(matches!(second, Err(StateError::InUse)), "{second:?}");
    }
    assert!(StateFile::open(&folder.0.join("other")).is_ok());
    drop(first);
    assert!(StateFile::open(&folder.state()).is_ok());
}

/// The id of a waker that died may be that of any program by now.
#[cfg(unix)]
#[test]
fn the_lock_file_names_only_the_waker_that_has_it() {
    let folder = Folder::new("sign");
    let path = folder.0.join("state");
    let lock = folder.0.join("state.lock");
    fs::write(&lock, "4321\n").unwrap();
    let file = StateFile::open(&path).unwrap();
    assert_eq!(fs::read_to_string(&lock).unwrap(), "");
    file.sign().unwrap();
    let id = format!("{}\n", std::process::id());
    assert_eq!(fs::read_to_string(&lock).unwrap(), id);
}

#[test]
fn a_write_that_fails_is_an_error_and_keeps_the_last_state() {
    let folder = Folder::new("failed-write");
    let file = StateFile::open(&folder.state()).unwrap();
    file.save(&State::default()).unwrap();
    // A folder in the way of the new file.
    fs::create_dir(folder.0.join("state.new")).unwrap();
    assert!(matches!(file.save(&full().0.state), Err(StateError::Io(_))));
    assert_eq!(file.load().unwrap(), State::default());

    let missing = folder.0.join("missing").join("state");
    assert!(matches!(StateFile::open(&missing), Err(StateError::Io(_))));
}

#[test]
fn a_file_left_by_a_crash_is_replaced() {
    let folder = Folder::new("left-over");
    fs::write(folder.0.join("state.new"), "half a sta").unwrap();
    let file = StateFile::open(&folder.state()).unwrap();
    assert_eq!(file.load().unwrap(), State::default());
    file.save(&full().0.state).unwrap();
    assert_eq!(file.load().unwrap(), full().0.state);
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_and_a_new_file_is_private() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let folder = Folder::new("link");
    let file = StateFile::open(&folder.state()).unwrap();
    symlink(folder.0.join("nowhere"), folder.state()).unwrap();
    assert!(matches!(file.load(), Err(StateError::Io(_))));
    fs::remove_file(folder.state()).unwrap();

    let elsewhere = folder.0.join("elsewhere");
    fs::write(&elsewhere, "mine").unwrap();
    symlink(&elsewhere, folder.0.join("state.new")).unwrap();
    file.save(&State::default()).unwrap();
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "mine");
    let mode = fs::metadata(folder.state()).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

/// A run can be over before its group is noted.
#[test]
fn the_group_of_a_session_that_is_not_running_is_not_kept() {
    let folder = Folder::new("group-not-running");
    let file = StateFile::open(&folder.state()).unwrap();
    let (mut waker, _) = full();
    waker.state.run_in_group("pc/alice", 4321);
    file.save(&waker.state).unwrap();
    let written = fs::read_to_string(folder.state()).unwrap();
    assert!(!written.contains("group"), "{written}");
}

/// A link to a state that is there is not read: only a plain file is the state.
#[cfg(unix)]
#[test]
fn a_link_to_a_state_is_refused() {
    use std::os::unix::fs::symlink;

    let folder = Folder::new("link-to-state");
    let file = StateFile::open(&folder.state()).unwrap();
    file.save(&full().0.state).unwrap();
    let real = folder.0.join("real");
    fs::rename(folder.state(), &real).unwrap();
    symlink(&real, folder.state()).unwrap();
    assert!(matches!(file.load(), Err(StateError::Io(_))));
}

/// A changed body is damaged, not a state from another version.
#[test]
fn a_changed_body_is_damaged() {
    let folder = Folder::new("changed-body");
    let file = StateFile::open(&folder.state()).unwrap();
    file.save(&full().0.state).unwrap();
    let text = fs::read_to_string(folder.state()).unwrap();
    let changed = text.replacen("\"failed_at\":1001", "\"failed_at\":1002", 1);
    assert_ne!(changed, text);
    fs::write(folder.state(), changed).unwrap();
    assert!(matches!(file.load(), Err(StateError::Damaged)));
}

#[test]
fn a_file_that_is_not_a_state_file_is_damaged() {
    let folder = Folder::new("not-state");
    fs::write(folder.state(), "not a state file\nbody\n").unwrap();
    assert!(matches!(load(&folder.state()), Err(StateError::Damaged)));
}
