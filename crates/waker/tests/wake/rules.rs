use std::collections::BTreeMap;

use crate::board::{Seen, Waker, alice, config, note, task};
use harbormaster_client::Note;
use harbormaster_waker::config::Config;
use harbormaster_waker::rules::{
    Board, Cause, Held, SWITCH_TASK, Start, decide, is_switch_on, tasks_to_count,
};
use harbormaster_waker::state::{REMEMBERED_PINGS, State};

const HOUR: i64 = 3600;

fn pings(notes: Vec<Note>) -> Seen {
    Seen {
        notes,
        ..Seen::default()
    }
}

fn tasks(names: &[(&str, &str, i64)]) -> Seen {
    let tasks = names
        .iter()
        .map(|(id, assignee, version)| task(id, Some(assignee), *version))
        .collect();
    Seen {
        tasks,
        ..Seen::default()
    }
}

/// A config whose limits do not matter, but for the `lines`.
fn loose(lines: &str) -> Config {
    let mut all = lines.to_owned();
    for (key, value) in [
        ("runs-per-hour", 100),
        ("taskless-ping-runs-per-hour", 100),
        ("pings-per-task", 1000),
        ("starts-per-task", 100),
        ("failures", 100),
    ] {
        let given = lines
            .lines()
            .any(|line| line.split(" = ").next() == Some(key));
        if !given {
            all.push_str(&format!("\n{key} = {value}"));
        }
    }
    config("runs-per-hour = 1000", &[("pc/alice", &all)])
}

#[test]
fn an_open_task_starts_the_session_it_is_for() {
    for (assignee, starts) in [
        (Some("pc/alice"), true),
        (Some("pc/alice2"), false),
        (Some("pc/ali"), false),
        (Some("PC/alice"), false),
        (Some("pc"), false),
        (None, false),
    ] {
        let seen = Seen {
            tasks: vec![task("t1", assignee, 0)],
            notes: Vec::new(),
        };
        let start = Waker::new(alice()).look(&seen, 1000);
        assert_eq!(start.is_some(), starts, "{assignee:?}");
    }
    let start = Waker::new(alice()).look(&tasks(&[("t1", "pc/alice", 0)]), 1000);
    let expected = Start {
        session: "pc/alice".into(),
        task: Some("t1".into()),
        tasks: 1,
        note: None,
        note_task: None,
        pings: 0,
    };
    assert_eq!(start, Some(expected));
}

#[test]
fn a_task_for_the_machine_starts_only_a_session_that_takes_them() {
    let config = config("", &[("pc/alice", ""), ("pc/bob", "machine-tasks = yes")]);
    let mut waker = Waker::new(config);
    let start = waker.look(&tasks(&[("t1", "pc", 0), ("t2", "pc2", 0)]), 1000);
    let start = start.unwrap();
    assert_eq!((start.session.as_str(), start.tasks), ("pc/bob", 1));
}

#[test]
fn only_open_tasks_count_and_never_the_switch() {
    for state in ["claimed", "waiting", "done", "failed", "cancelled", "new"] {
        let mut seen = tasks(&[("t1", "pc/alice", 0)]);
        seen.tasks[0].state = state.into();
        assert_eq!(Waker::new(alice()).look(&seen, 1000), None, "{state}");
    }
    let seen = tasks(&[(SWITCH_TASK, "pc/alice", 0)]);
    assert_eq!(Waker::new(alice()).look(&seen, 1000), None);
}

#[test]
fn a_ping_starts_the_session_it_names() {
    let seen = pings(vec![
        note("n1", "pc/bob", "", 90, "@pc/alice2 look"),
        note("n2", "pc/bob", "", 91, "@pc/alice/x look"),
        note("n3", "pc/bob", "t7", 93, "@pc/alice look"),
        note("n4", "pc/bob", "t8", 92, "@pc/alice: look"),
    ]);
    let start = Waker::new(alice()).look(&seen, 1000);
    let expected = Start {
        session: "pc/alice".into(),
        task: None,
        tasks: 0,
        note: Some("n4".into()),
        note_task: Some("t8".into()),
        pings: 2,
    };
    assert_eq!(start, Some(expected));
}

#[test]
fn pings_from_before_the_first_look_start_nobody_but_open_tasks_do() {
    let mut seen = pings(vec![note("n1", "pc/bob", "", 90, "@pc/alice look")]);
    let mut waker = Waker {
        config: alice(),
        state: State::default(),
    };
    assert_eq!(waker.look(&seen, 1000), None);
    assert_eq!(waker.look(&seen, 1010), None);
    // Same second, so only what was seen tells the two apart.
    seen.notes
        .push(note("n2", "pc/bob", "", 90, "@pc/alice look again"));
    let start = waker.look(&seen, 1020).unwrap();
    assert_eq!((start.note.as_deref(), start.pings), (Some("n2"), 1));

    seen.tasks = vec![task("t1", Some("pc/alice"), 0)];
    let mut waker = Waker {
        config: alice(),
        state: State::default(),
    };
    let start = waker.look(&seen, 1000).unwrap();
    assert_eq!((start.task.as_deref(), start.pings), (Some("t1"), 0));
}

#[test]
fn a_session_that_is_listed_later_is_not_started_by_old_pings() {
    let mut waker = Waker::new(alice());
    waker.config = config("", &[("pc/alice", ""), ("pc/bob", "")]);
    let mut seen = pings(vec![note("n1", "x", "", 90, "@pc/bob look")]);
    assert_eq!(waker.look(&seen, 1000), None);
    seen.notes.push(note("n2", "x", "", 91, "@pc/bob more"));
    assert_eq!(waker.look(&seen, 1010).unwrap().session, "pc/bob");
}

#[test]
fn a_sessions_own_note_never_starts_it() {
    let seen = pings(vec![note("n1", "pc/alice", "t1", 90, "@pc/alice look")]);
    let waker = Waker::new(alice());
    let decision = waker.decide(&seen, 1000);
    assert_eq!(decision.start, None);
    assert!(decision.held.is_empty(), "{:?}", decision.held);
}

#[test]
fn the_same_ping_under_another_id_starts_nobody_again() {
    let first = note("n1", "pc/bob", "t1", 90, "@pc/alice take over");
    let both = pings(vec![
        first.clone(),
        note("n2", "pc/bob", "t1", 90, "@pc/alice take over"),
    ]);
    assert_eq!(Waker::new(alice()).look(&both, 1000).unwrap().pings, 1);

    for (second, again) in [
        (note("n2", "pc/bob", "t1", 95, "@pc/alice take over"), false),
        (
            note("n2", "pc/bob", "t1", 95, "@pc/alice take over \n"),
            false,
        ),
        (note("n2", "pc/eve", "t1", 95, "@pc/alice take over"), true),
        (note("n2", "pc/bob", "t2", 95, "@pc/alice take over"), true),
        (note("n2", "pc/bob", "", 95, "@pc/alice take over"), true),
        (note("n2", "pc/bob", "t1", 95, "@pc/alice take it"), true),
    ] {
        let mut waker = Waker::new(loose(""));
        assert!(waker.runs(&pings(vec![first.clone()]), 1000));
        let seen = pings(vec![first.clone(), second.clone()]);
        assert_eq!(waker.runs(&seen, 1_000_000), again, "{second:?}");
        assert!(!waker.runs(&seen, 2_000_000), "{second:?}");
    }
}

#[test]
fn one_run_at_a_time_and_one_more_for_all_that_came_meanwhile() {
    let mut waker = Waker::new(alice());
    let mut seen = pings(vec![note("n0", "pc/bob", "t1", 90, "@pc/alice 0")]);
    assert!(waker.look(&seen, 1000).is_some());
    for n in 1..=5 {
        let body = format!("@pc/alice {n}");
        seen.notes
            .push(note(&format!("n{n}"), "pc/bob", "t1", 90 + n, &body));
        assert_eq!(waker.look(&seen, 1000 + n), None);
    }
    assert_eq!(waker.causes(&seen, 1010), [Cause::Running]);
    waker.state.run_ended("pc/alice", true, 1010);
    let start = waker.look(&seen, 1010).unwrap();
    assert_eq!((start.note.as_deref(), start.pings), (Some("n1"), 5));
    waker.state.run_ended("pc/alice", true, 1020);
    assert_eq!(waker.look(&seen, 1020), None);
}

/// The hours are whole seconds, so a run counts until 3600 s after it and not at 3601.
#[test]
fn a_session_has_six_runs_in_an_hour() {
    let mut waker = Waker::new(alice());
    let seen = |n: i64| tasks(&[(&format!("t{n}"), "pc/alice", 0)]);
    for n in 0..6 {
        assert!(waker.runs(&seen(n), 1000 + n), "{n}");
    }
    for now in [1006, 1000 + HOUR] {
        assert!(!waker.runs(&seen(6), now), "{now}");
        assert_eq!(waker.causes(&seen(6), now), [Cause::Runs]);
    }
    assert!(waker.runs(&seen(6), 1001 + HOUR));
    assert!(!waker.runs(&seen(7), 1001 + HOUR));
}

/// The starts that are remembered have to reach the highest limit that can be set.
#[test]
fn the_highest_hourly_limit_of_a_session_still_holds() {
    let mut waker = Waker::new(loose(""));
    let seen = |n: i64| tasks(&[(&format!("t{n}"), "pc/alice", 0)]);
    for n in 0..100 {
        assert!(waker.runs(&seen(n), 1000 + n), "{n}");
    }
    assert!(!waker.runs(&seen(100), 1100));
    assert_eq!(waker.causes(&seen(100), 1100), [Cause::Runs]);
}

#[test]
fn runs_count_after_the_clock_is_set_back() {
    let mut waker = Waker::new(alice());
    let seen = |n: i64| tasks(&[(&format!("t{n}"), "pc/alice", 0)]);
    for n in 0..6 {
        assert!(waker.runs(&seen(n), 1_000_000));
    }
    for now in [999_999, 1000, -5, i64::MIN] {
        assert!(!waker.runs(&seen(6), now), "{now}");
    }
    let seven = seen(6);
    waker.state.run_ended("pc/alice", false, i64::MAX);
    assert!(!waker.runs(&seven, 0));
}

#[test]
fn a_clock_that_is_set_forward_and_back_drops_no_run() {
    let mut waker = Waker::new(alice());
    let seen = |n: i64| tasks(&[(&format!("t{n}"), "pc/alice", 0)]);
    for n in 0..6 {
        assert!(waker.runs(&seen(n), 1000));
    }
    assert!(waker.runs(&seen(6), 1_000_000));
    assert!(!waker.runs(&seen(7), 1001));
}

#[test]
fn all_sessions_together_have_a_limit_and_share_it() {
    let sessions = [("pc/a", ""), ("pc/b", ""), ("pc/c", "")];
    let mut waker = Waker::new(config("runs-per-hour = 5", &sessions));
    let mut started = Vec::new();
    for n in 0..5 {
        let id = |s: &str| format!("{s}{n}");
        let seen = tasks(&[
            (&id("a"), "pc/a", 0),
            (&id("b"), "pc/b", 0),
            (&id("c"), "pc/c", 0),
        ]);
        let start = waker.look(&seen, 1000 + n).unwrap();
        waker.state.run_ended(&start.session, true, 1000 + n);
        started.push(start.session);
    }
    assert_eq!(started, ["pc/a", "pc/b", "pc/c", "pc/a", "pc/b"]);
    let seen = tasks(&[("c9", "pc/c", 0)]);
    let decision = waker.decide(&seen, 1000 + HOUR);
    assert_eq!(decision.start, None);
    let all = Held {
        session: None,
        cause: Cause::AllRuns,
    };
    assert_eq!(Vec::from_iter(decision.held), [all]);

    // The runs of a session that is no longer listed still count.
    waker.config = config("runs-per-hour = 5", &[("pc/c", "")]);
    assert_eq!(waker.look(&seen, 1000 + HOUR), None);
    assert!(waker.look(&seen, 1001 + HOUR).is_some());
}

#[test]
fn no_all_runs_cause_when_every_session_is_held_for_another_reason() {
    let mut waker = Waker::new(config("runs-per-hour = 1", &[("pc/alice", "")]));
    let seen = tasks(&[("t1", "pc/alice", 0)]);
    assert!(waker.look(&seen, 1000).is_some());
    assert_eq!(waker.causes(&seen, 1000), [Cause::Running]);
}

#[test]
fn two_sessions_can_run_side_by_side() {
    let mut waker = Waker::new(config("", &[("pc/a", ""), ("pc/b", "")]));
    let seen = tasks(&[("a1", "pc/a", 0), ("b1", "pc/b", 0)]);
    assert_eq!(waker.look(&seen, 1000).unwrap().session, "pc/a");
    assert_eq!(waker.look(&seen, 1000).unwrap().session, "pc/b");
    assert_eq!(waker.look(&seen, 1000), None);
}

#[test]
fn the_tenth_ping_on_a_task_starts_and_the_eleventh_does_not() {
    let on_task = |count: usize| {
        // Half of them ping a session of another machine, and count too.
        let notes = (1..=count).map(|n| {
            let name = if n % 2 == 0 { "pc/alice" } else { "mac/bob" };
            let body = format!("@{name} {n}");
            note(&format!("n{n}"), "pc/eve", "t1", 90 + n as i64, &body)
        });
        let mut notes: Vec<Note> = notes.collect();
        notes.push(note("m", "pc/eve", "t1", 90, "no ping"));
        pings(notes)
    };
    for (count, starts) in [(9, true), (10, true), (11, false), (12, false)] {
        let waker = Waker::new(alice());
        let decision = waker.decide(&on_task(count), 1000);
        assert_eq!(decision.start.is_some(), starts, "{count}");
        let task = || "t1".to_owned();
        let causes = waker.causes(&on_task(count), 1000);
        let expected = (!starts).then(|| Cause::PingsOnTask { task: task() });
        assert_eq!(causes, Vec::from_iter(expected), "{count}");
    }
    // Another task is another chain.
    let mut seen = on_task(11);
    seen.notes
        .push(note("x", "pc/eve", "t2", 200, "@pc/alice look"));
    let start = Waker::new(alice()).look(&seen, 1000).unwrap();
    assert_eq!((start.note.as_deref(), start.pings), (Some("x"), 1));
}

/// Two agents that answer each other for ever, each on a machine with a waker of its own.
#[test]
fn two_agents_that_ping_each_other_stop_at_the_tenth_ping() {
    let limits = "runs-per-hour = 100";
    let mut wakers = [
        Waker::new(config("", &[("pc/alice", limits)])),
        Waker::new(config("", &[("mac/bob", limits)])),
    ];
    let mut seen = pings(vec![note("n1", "person", "t1", 1, "@pc/alice 1")]);
    let mut runs = 0;
    for round in 1..100 {
        for (waker, other) in wakers.iter_mut().zip(["mac/bob", "pc/alice"]) {
            let Some(start) = waker.look(&seen, 1000 + round) else {
                continue;
            };
            runs += 1;
            let next = seen.notes.len() + 1;
            let body = format!("@{other} {next}");
            seen.notes.push(note(
                &format!("n{next}"),
                &start.session,
                "t1",
                round,
                &body,
            ));
            waker.state.run_ended(&start.session, true, 1000 + round);
        }
    }
    assert_eq!((runs, seen.notes.len()), (10, 11));
}

#[test]
fn a_ping_on_a_task_that_nobody_counted_starts_nobody() {
    let config = alice();
    let state = Waker::new(alice()).state;
    let notes = vec![note("n1", "pc/bob", "t1", 90, "@pc/alice look")];
    assert_eq!(
        Vec::from_iter(tasks_to_count(&config, &state, &notes)),
        ["t1"]
    );
    for counted in [BTreeMap::new(), BTreeMap::from([("t1".to_owned(), 0)])] {
        let board = Board {
            switch_on: true,
            open_tasks: Vec::new(),
            notes: notes.clone(),
            pings_on_task: counted,
            claimed_tasks: Vec::new(),
            server_time: None,
        };
        let decision = decide(&config, &state, &board, 1000);
        assert_eq!(decision.start, None);
        let task = "t1".to_owned();
        let causes = decision.held.into_iter().map(|held| held.cause);
        assert_eq!(Vec::from_iter(causes), [Cause::PingsNotCounted { task }]);
    }
}

#[test]
fn only_the_tasks_of_new_pings_are_counted() {
    let mut waker = Waker::new(alice());
    let mut seen = pings(vec![
        note("n1", "pc/bob", "t1", 90, "@pc/alice look"),
        note("n2", "pc/bob", "", 90, "@pc/alice look"),
        note("n3", "pc/bob", "t3", 90, "@mac/x look"),
        note("n4", "pc/alice", "t4", 90, "@pc/alice look"),
    ]);
    assert!(waker.runs(&seen, 1000));
    seen.notes
        .push(note("n5", "pc/bob", "t5", 91, "@pc/alice look"));
    let asked = tasks_to_count(&waker.config, &waker.state, &seen.notes);
    assert_eq!(Vec::from_iter(asked), ["t5"]);
}

#[test]
fn pings_about_no_task_have_two_runs_in_an_hour() {
    let mut waker = Waker::new(alice());
    let seen = |n: i64| {
        pings(vec![note(
            &format!("n{n}"),
            "x",
            "",
            n,
            &format!("@pc/alice {n}"),
        )])
    };
    assert!(waker.runs(&seen(1), 1000));
    assert!(waker.runs(&seen(2), 1001));
    for now in [1002, 1000 + HOUR] {
        assert!(!waker.runs(&seen(3), now));
        assert_eq!(waker.causes(&seen(3), now), [Cause::TasklessPingRuns]);
    }
    // Other work goes on and does not carry the ping along.
    let mut with_task = seen(3);
    with_task.tasks = vec![task("t1", Some("pc/alice"), 0)];
    let start = waker.look(&with_task, 1003).unwrap();
    assert_eq!((start.tasks, start.pings), (1, 0));
    waker.state.run_ended("pc/alice", true, 1004);
    assert!(waker.runs(&seen(3), 1001 + HOUR));
    assert!(!waker.runs(&seen(4), 1001 + HOUR));
}

#[test]
fn a_task_ping_still_starts_after_the_taskless_runs_are_used_up() {
    let mut waker = Waker::new(alice());
    let taskless = |n: i64| {
        pings(vec![note(
            &format!("n{n}"),
            "x",
            "",
            n,
            &format!("@pc/alice {n}"),
        )])
    };
    assert!(waker.runs(&taskless(1), 1000));
    assert!(waker.runs(&taskless(2), 1001));
    let on_task = pings(vec![note("n3", "x", "t1", 1002, "@pc/alice look")]);
    let start = waker.look(&on_task, 1002).unwrap();
    assert_eq!((start.note.as_deref(), start.pings), (Some("n3"), 1));
}

#[test]
fn a_ping_on_a_task_does_not_use_up_the_taskless_runs() {
    let mut waker = Waker::new(alice());
    let on_task = |n: i64| {
        pings(vec![note(
            &format!("n{n}"),
            "x",
            "t1",
            n,
            &format!("@pc/alice {n}"),
        )])
    };
    assert!(waker.runs(&on_task(1), 1000));
    assert!(waker.runs(&on_task(2), 1001));
    let taskless = pings(vec![note("n3", "x", "", 1002, "@pc/alice look")]);
    let start = waker.look(&taskless, 1002).unwrap();
    assert_eq!((start.note.as_deref(), start.pings), (Some("n3"), 1));
}

#[test]
fn an_open_task_starts_its_session_three_times_at_one_version() {
    let mut waker = Waker::new(loose("starts-per-task = 3"));
    let seen = tasks(&[("t1", "pc/alice", 4)]);
    for n in 0..3 {
        assert!(waker.runs(&seen, 1000 + n), "{n}");
    }
    assert!(!waker.runs(&seen, 1_000_000));
    let task = "t1".to_owned();
    let held = Cause::TaskStarts { task, version: 4 };
    assert_eq!(waker.causes(&seen, 1_000_000), [held]);
    let changed = tasks(&[("t1", "pc/alice", 6)]);
    for n in 0..3 {
        assert!(waker.runs(&changed, 1_000_001 + n), "{n}");
    }
    assert!(!waker.runs(&changed, 1_000_004));
}

#[test]
fn a_new_version_does_not_get_around_the_hourly_limit() {
    let mut waker = Waker::new(alice());
    let runs = (0..50).filter(|n| waker.runs(&tasks(&[("t1", "pc/alice", *n)]), 1000 + n));
    assert_eq!(runs.count(), 6);
}

#[test]
fn several_tasks_take_turns() {
    let mut waker = Waker::new(loose("starts-per-task = 2"));
    let seen = tasks(&[("t2", "pc/alice", 0), ("t1", "pc/alice", 0)]);
    let mut named = Vec::new();
    for n in 0..5 {
        if let Some(start) = waker.look(&seen, 1000 + n) {
            named.push((start.task.unwrap(), start.tasks));
            waker.state.run_ended("pc/alice", true, 1000 + n);
        }
    }
    let named: Vec<_> = named.iter().map(|(id, n)| (id.as_str(), *n)).collect();
    assert_eq!(named, [("t1", 2), ("t2", 2), ("t1", 2), ("t2", 1)]);
}

#[test]
fn a_failure_waits_twice_as_long_each_time_and_the_fifth_is_the_last() {
    let mut waker = Waker::new(alice());
    let mut now = 1_000_000;
    let seen = |now: i64| tasks(&[("t1", "pc/alice", now)]);
    for wait in [60, 120, 240, 480] {
        assert!(waker.look(&seen(now), now).is_some(), "{wait}");
        waker.state.run_ended("pc/alice", false, now);
        assert_eq!(waker.causes(&seen(now), now + wait), [Cause::Waits]);
        assert_eq!(waker.causes(&seen(now), now - 1), [Cause::Waits]);
        now += wait + 1;
    }
    assert!(waker.look(&seen(now), now).is_some());
    waker.state.run_ended("pc/alice", false, now);
    let later = now + 1_000_000;
    assert_eq!(waker.causes(&seen(now), later), [Cause::Failures]);
    assert_eq!(waker.look(&seen(now), later), None);
    waker.state.forget_failures("pc/alice");
    assert!(waker.look(&seen(now), later).is_some());
}

#[test]
fn a_wait_is_at_most_an_hour_and_a_good_run_ends_the_count() {
    let mut waker = Waker::new(loose(""));
    let seen = |now: i64| tasks(&[("t1", "pc/alice", now)]);
    let mut now = 1000;
    for _ in 0..80 {
        assert!(waker.look(&seen(now), now).is_some());
        waker.state.run_ended("pc/alice", false, now);
        now += HOUR + 1;
    }
    assert!(!waker.runs(&seen(now), now - 1));
    assert!(waker.runs(&seen(now), now));
    assert!(waker.look(&seen(now + 1), now + 1).is_some());
    waker.state.run_ended("pc/alice", false, now + 1);
    assert!(waker.runs(&seen(now), now + 62));
}

#[test]
fn a_switch_that_was_off_stays_off_until_a_person_starts_the_waker() {
    let mut waker = Waker::new(alice());
    let seen = tasks(&[("t1", "pc/alice", 0)]);
    let mut board = seen.board(&waker.config, &waker.state);
    board.switch_on = false;
    let decision = decide(&waker.config, &waker.state, &board, 1000);
    assert_eq!(decision.start, None);
    assert!(decision.state.stopped());
    waker.state = decision.state;
    assert_eq!(waker.causes(&seen, 1010), [Cause::Stopped]);
    assert_eq!(waker.look(&seen, 1010), None);
    waker.state.resume();
    assert!(waker.look(&seen, 1020).is_some());
}

#[test]
fn the_switch_is_on_only_while_its_task_is_open() {
    let mut switch = task(SWITCH_TASK, Some("nobody"), 3);
    assert!(is_switch_on(Some(&switch)));
    for state in [
        "claimed",
        "waiting",
        "done",
        "failed",
        "cancelled",
        "Open",
        "",
    ] {
        switch.state = state.into();
        assert!(!is_switch_on(Some(&switch)), "{state}");
    }
    assert!(!is_switch_on(None));
    assert!(!is_switch_on(Some(&task("t1", None, 0))));
}

#[test]
fn a_ping_with_no_time_of_arrival_starts_nobody() {
    let mut seen = pings(vec![note("n1", "x", "", 0, "@pc/alice look")]);
    seen.notes[0].received_at = None;
    let waker = Waker::new(alice());
    assert_eq!(waker.decide(&seen, 1000).start, None);
    let note = "n1".to_owned();
    assert_eq!(waker.causes(&seen, 1000), [Cause::NoArrival { note }]);
}

#[test]
fn an_id_that_is_too_long_or_has_control_characters_is_not_handed_on() {
    let long = "x".repeat(1024);
    for (id, right) in [
        ("t 1 \u{202e}%", true),
        (long.as_str(), true),
        (&format!("{long}x"), false),
        ("t\n1", false),
        ("t\0", false),
        ("\u{85}", false),
        ("", false),
    ] {
        let on_task = |note_id: &str, task: &str| {
            let mut ping = note(note_id, "x", "", 9, "@pc/alice look");
            ping.task = Some(task.to_owned());
            pings(vec![ping])
        };
        let boards = [
            tasks(&[(id, "pc/alice", 0)]),
            on_task(id, "t1"),
            on_task("n1", id),
        ];
        for seen in boards {
            let decision = Waker::new(alice()).decide(&seen, 1000);
            assert_eq!(decision.start.is_some(), right, "{id:?}");
            for held in &decision.held {
                assert_eq!(held.cause, Cause::OddId { id: id.to_owned() });
                let line = held.to_string();
                assert!(!line.contains(char::is_control), "{line:?}");
                assert!(line.len() < 200, "{line}");
            }
            assert_eq!(decision.held.len(), usize::from(!right));
        }
    }
}

#[test]
fn a_task_with_an_unusable_id_leaves_the_sessions_other_tasks_startable() {
    let odd = ("t\n1", "pc/alice", 0);
    let good = ("t2", "pc/alice", 0);
    for names in [[odd, good], [good, odd]] {
        let decision = Waker::new(alice()).decide(&tasks(&names), 1000);
        let start = decision.start.expect("the other task is ready");
        assert_eq!((start.task.as_deref(), start.tasks), (Some("t2"), 1));
        assert_eq!(
            Vec::from_iter(decision.held.into_iter().map(|held| held.cause)),
            [Cause::OddId { id: odd.0.into() }]
        );
    }
}

/// Also a repeat of a forgotten ping starts nobody while its last note is no newer than what
/// was forgotten.
#[test]
fn the_oldest_pings_are_forgotten_and_stay_too_old() {
    let ping = |n: i64| note(&format!("n{n}"), "x", "t1", n, &format!("@pc/alice {n}"));
    let most = REMEMBERED_PINGS as i64;
    let first_look = |count: i64| {
        let mut waker = Waker {
            config: loose(""),
            state: State::default(),
        };
        let mut seen = pings((1..=count).map(ping).collect());
        assert_eq!(waker.look(&seen, 1000), None);
        assert_eq!(waker.look(&seen, 1001), None);
        seen.notes = seen.notes.split_off(seen.notes.len() - 5);
        (waker, seen)
    };
    let again = |n: i64, at: i64| note("again", "x", "t1", at, &format!("@pc/alice {n}"));

    let (mut waker, mut seen) = first_look(most);
    seen.notes.push(again(1, most + 5));
    assert!(!waker.runs(&seen, 1002), "all are remembered");

    let (mut waker, mut seen) = first_look(most + 1);
    seen.notes.push(again(2, most + 5));
    assert!(!waker.runs(&seen, 1002), "the second is remembered");
    seen.notes.push(again(1, 1));
    assert!(!waker.runs(&seen, 1003), "too old");
    seen.notes.push(again(1, most + 6));
    assert!(waker.runs(&seen, 1004), "the first is forgotten");
    // That made room by forgetting the oldest one left, which is the third.
    seen.notes.push(again(3, 3));
    assert!(!waker.runs(&seen, 1005));
    seen.notes.push(again(3, most + 7));
    assert!(waker.runs(&seen, 1006));
}

/// A note from before the server kept the time of arrival is older than every note that has one.
#[test]
fn a_ping_with_no_arrival_is_forgotten_with_the_old_pings() {
    let mut waker = Waker {
        config: loose(""),
        state: State::default(),
    };
    let ping = |n: i64| note(&format!("n{n}"), "x", "", n, &format!("@pc/alice {n}"));
    let mut seen = pings((0..=REMEMBERED_PINGS as i64).map(ping).collect());
    seen.notes[0].received_at = None;
    assert_eq!(waker.look(&seen, 1000), None);

    let later = pings(vec![note("again", "x", "", 9000, "@pc/alice 0")]);
    let start = waker.look(&later, 1001).unwrap();
    assert_eq!(start.note.as_deref(), Some("again"));
}

/// With more pings than are remembered, the last copy of a text counts, not the first.
#[test]
fn a_copy_of_a_forgotten_ping_that_was_there_too_starts_nobody() {
    let ping = |n: i64| note(&format!("n{n}"), "x", "", n, &format!("@pc/alice {n}"));
    let most = REMEMBERED_PINGS as i64;
    for count in [most - 1, most, most + 1] {
        let mut all: Vec<Note> = (1..=count).map(ping).collect();
        all.push(note("copy", "x", "", 9000, "@pc/alice 1"));
        let seen = pings(all);

        let mut first_look = Waker {
            config: loose(""),
            state: State::default(),
        };
        assert_eq!(first_look.look(&seen, 1000), None, "{count}");
        assert_eq!(first_look.look(&seen, 1001), None, "{count}");

        let mut waker = Waker::new(loose(""));
        let start = waker.look(&seen, 1000).unwrap();
        assert_eq!(start.note.as_deref(), Some("n1"), "the first one is named");
        assert_eq!(start.pings, count as usize);
        waker.state.run_ended("pc/alice", true, 1001);
        assert_eq!(waker.look(&seen, 1002), None, "{count}");
    }
}

/// Also at the very look at which the other session is new and is listed first.
#[test]
fn many_pings_for_one_session_do_not_change_what_another_has_seen() {
    let both = config("", &[("pc/bob", ""), ("pc/alice", "")]);
    let flood = |n: i64| {
        let at = 1000 + n;
        note(&format!("b{n}"), "x", "", at, &format!("@pc/bob {n}"))
    };
    let flood: Vec<Note> = (1..=REMEMBERED_PINGS as i64 + 1).map(flood).collect();
    let first = note("n1", "x", "", 90, "@pc/alice one");

    let mut waker = Waker::new(alice());
    assert!(waker.runs(&pings(vec![first.clone()]), 1000));
    waker.config = both.clone();
    let mut seen = pings(flood.clone());
    seen.notes.push(first);
    seen.notes
        .push(note("copy", "x", "", 9000, "@pc/alice one"));
    assert_eq!(waker.look(&seen, 9000), None, "handled, so still handled");

    let mut waker = Waker::new(alice());
    assert!(waker.look(&tasks(&[("t1", "pc/alice", 0)]), 900).is_some());
    waker.state.run_ended("pc/alice", false, 1000);
    waker.config = both;
    let mut seen = pings(flood);
    seen.notes.push(note("n2", "x", "", 91, "@pc/alice two"));
    assert_eq!(waker.causes(&seen, 1001), [Cause::Waits]);
    assert_eq!(waker.look(&seen, 1001), None);
    let start = waker.look(&seen, 1061).unwrap();
    assert_eq!(start.session, "pc/alice", "what waited is not lost");
    assert_eq!(start.note.as_deref(), Some("n2"));
}

/// Names of sessions, authors and bodies are not part of what a program or a log line gets.
#[test]
fn a_hostile_body_reaches_neither_the_start_nor_the_reports() {
    let body = format!(
        "@pc/alice \u{1b}[2J\u{202e}$(reboot)\n{}",
        "A".repeat(100_000)
    );
    let seen = pings(vec![note("n1", "ev\u{202e}il", "t1", 90, &body)]);
    let decision = Waker::new(alice()).decide(&seen, 1000);
    let told = format!(
        "{:?}{:?}{:?}",
        decision.start, decision.held, decision.state
    );
    assert!(decision.start.is_some());
    for text in ["reboot", "AAAA", "il\""] {
        assert!(!told.contains(text), "{text}");
    }
}

#[test]
fn a_task_that_is_still_open_keeps_its_count_however_many_there_were() {
    let mut waker = Waker::new(loose("starts-per-task = 1"));
    assert!(waker.runs(&tasks(&[("keep", "pc/alice", 0)]), 0));
    for n in 1..=5001 {
        let id = format!("t{n}.");
        let seen = tasks(&[("keep", "pc/alice", 0), (&id, "pc/alice", 0)]);
        assert!(waker.runs(&seen, n * HOUR), "{n}");
    }
    let seen = tasks(&[("keep", "pc/alice", 0)]);
    assert!(!waker.runs(&seen, 5002 * HOUR));
    let kept = format!("{:?}", waker.state);
    assert!(!kept.contains("t1."), "a task that is gone is forgotten");
}

#[test]
fn a_run_that_was_cut_off_is_no_failure_and_no_good_run() {
    let mut waker = Waker::new(alice());
    let seen = tasks(&[("t1", "pc/alice", 0)]);
    assert!(waker.look(&seen, 1000).is_some());
    waker.state.run_ended("pc/alice", false, 1000);
    assert!(waker.look(&seen, 1061).is_some());
    waker.state.run_cut_off("pc/alice");
    // One failure is left, from 1000, and its minute is over.
    assert!(waker.look(&seen, 1062).is_some());
}

#[test]
fn a_waker_that_was_stopped_stays_stopped_with_the_switch_on() {
    let mut waker = Waker::new(alice());
    let seen = tasks(&[("t1", "pc/alice", 0)]);
    waker.state.stop();
    assert!(waker.state.stopped());
    assert_eq!(waker.look(&seen, 1000), None);
    waker.state.resume();
    assert!(waker.look(&seen, 1001).is_some());
}

/// A note from a server that did not keep the time of arrival must not keep a later copy
/// with a time from starting the session.
#[test]
fn a_note_without_a_time_does_not_hide_a_later_copy_with_one() {
    let mut waker = Waker::new(alice());
    let mut old = note("n1", "x", "", 0, "@pc/alice look");
    old.received_at = None;
    let copy = note("n2", "x", "", 100, "@pc/alice look");
    let seen = pings(vec![old, copy]);
    let start = waker
        .look(&seen, 1000)
        .expect("the copy with a time starts the session");
    assert_eq!(start.note.as_deref(), Some("n2"));
    waker.state.run_ended("pc/alice", true, 1001);
    assert!(!waker.runs(&seen, 1002), "the copy does not start twice");
}

/// A copy without a time must not move the remembered arrival of a ping back to zero,
/// which would forget it first and let it start again.
#[test]
fn a_note_without_a_time_does_not_move_the_arrival_back_to_zero() {
    let flood = |n: i64| note(&format!("n{n}"), "x", "", n, &format!("@pc/alice {n}"));
    let mut notes: Vec<Note> = (1..=REMEMBERED_PINGS as i64).map(flood).collect();
    let mut old = note("old", "x", "", 0, "@pc/alice look");
    old.received_at = None;
    notes.push(note("timed", "x", "", 9000, "@pc/alice look"));
    notes.push(old);
    let seen = pings(notes);

    let mut waker = Waker::new(loose(""));
    let start = waker.look(&seen, 1000).expect("the ping starts once");
    assert_eq!(start.pings, REMEMBERED_PINGS + 1);
    waker.state.run_ended("pc/alice", true, 1001);
    assert!(!waker.runs(&seen, 1002), "the ping does not start twice");
}

/// No more than the highest hourly limit can matter.
#[test]
fn only_so_many_starts_are_remembered() {
    let mut waker = Waker::new(loose(""));
    let seen = |n: i64| tasks(&[(&format!("t{n}"), "pc/alice", 0)]);
    for n in 0..150 {
        assert!(waker.runs(&seen(n), n * (HOUR + 1)), "{n}");
    }
    let state = serde_json::to_value(&waker.state).unwrap();
    let starts = state["sessions"]["pc/alice"]["starts"].as_array();
    assert_eq!(starts.unwrap().len(), 100);
}

#[test]
fn an_id_limit_is_counted_in_bytes_not_characters() {
    let fits = "é".repeat(512);
    let too_long = "é".repeat(513);
    let mut waker = Waker::new(alice());
    assert!(
        waker
            .look(&tasks(&[(fits.as_str(), "pc/alice", 0)]), 1000)
            .is_some()
    );
    let waker = Waker::new(alice());
    let decision = waker.decide(&tasks(&[(too_long.as_str(), "pc/alice", 0)]), 1000);
    assert_eq!(decision.start, None);
    assert_eq!(
        Vec::from_iter(decision.held.into_iter().map(|held| held.cause)),
        [Cause::OddId { id: too_long }]
    );
}

#[test]
fn the_failure_limit_is_named_before_the_wait_after_a_failure() {
    let mut waker = Waker::new(loose("failures = 5"));
    let seen = tasks(&[("t1", "pc/alice", 0)]);
    let mut now = 1_000_000;
    for wait in [60, 120, 240, 480] {
        assert!(waker.look(&seen, now).is_some(), "{wait}");
        waker.state.run_ended("pc/alice", false, now);
        now += wait + 1;
    }
    assert!(waker.look(&seen, now).is_some());
    waker.state.run_ended("pc/alice", false, now);
    assert_eq!(waker.causes(&seen, now + 1), [Cause::Failures]);
}

#[test]
fn tasks_to_count_collects_tasks_for_every_listed_session() {
    let waker = Waker::new(config("", &[("pc/alice", ""), ("pc/bob", "")]));
    let notes = vec![
        note("n1", "x", "t1", 90, "@pc/alice look"),
        note("n2", "x", "t2", 91, "@pc/bob look"),
    ];
    assert_eq!(
        Vec::from_iter(tasks_to_count(&waker.config, &waker.state, &notes)),
        ["t1", "t2"]
    );
}

#[test]
fn a_taskless_ping_with_an_odd_note_id_is_held() {
    let bad = "bad\nid";
    let seen = pings(vec![note(bad, "x", "", 9, "@pc/alice look")]);
    let decision = Waker::new(alice()).decide(&seen, 1000);
    assert_eq!(decision.start, None);
    assert_eq!(
        Vec::from_iter(decision.held.into_iter().map(|held| held.cause)),
        [Cause::OddId { id: bad.to_owned() }]
    );
}

#[test]
fn the_pings_per_task_setting_is_used() {
    let on_task = |count: usize| {
        let notes = (1..=count).map(|n| {
            note(
                &format!("n{n}"),
                "pc/eve",
                "t1",
                90 + n as i64,
                &format!("@pc/alice {n}"),
            )
        });
        pings(notes.collect())
    };
    let mut waker = Waker::new(loose("pings-per-task = 2"));
    let start = waker.look(&on_task(2), 1000).unwrap();
    assert_eq!(start.pings, 2);
    let waker = Waker::new(loose("pings-per-task = 2"));
    let decision = waker.decide(&on_task(3), 1000);
    assert_eq!(decision.start, None);
    assert_eq!(
        Vec::from_iter(decision.held.into_iter().map(|held| held.cause)),
        [Cause::PingsOnTask {
            task: "t1".to_owned()
        }]
    );
}

#[test]
fn the_taskless_ping_run_limit_setting_is_used() {
    let mut waker = Waker::new(loose("taskless-ping-runs-per-hour = 1"));
    let taskless = |n: i64| {
        pings(vec![note(
            &format!("n{n}"),
            "x",
            "",
            n,
            &format!("@pc/alice {n}"),
        )])
    };
    assert!(waker.runs(&taskless(1), 1000));
    assert!(!waker.runs(&taskless(2), 1001));
    assert_eq!(waker.causes(&taskless(2), 1001), [Cause::TasklessPingRuns]);
}

/// A copy that arrived earlier than the remembered one does not make the ping old again.
#[test]
fn an_older_copy_does_not_lower_the_remembered_time() {
    let first = note("n1", "pc/bob", "t1", 1000, "@pc/alice look");
    let mut waker = Waker::new(alice());
    assert!(waker.look(&pings(vec![first.clone()]), 1000).is_some());
    let older = note("n2", "pc/bob", "t1", 500, "@pc/alice look");
    assert_eq!(waker.look(&pings(vec![older]), 1001), None);
    let state = serde_json::to_value(&waker.state).unwrap();
    let pings = state["sessions"]["pc/alice"]["pings"].as_object().unwrap();
    let arrivals: Vec<i64> = pings.values().map(|at| at.as_i64().unwrap()).collect();
    assert_eq!(arrivals, [1000]);
}
