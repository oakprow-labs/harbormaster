use harbormaster_dashboard::rules::{
    Badge, Ended, LastNote, NEWEST_ENDED, NEWEST_WITH_QUESTION, OLD_SECONDS, Placement,
    QUIET_SECONDS, Section, Task, all_ended, known_count, newest_done, newest_failed, place,
};

const NOW: i64 = 1_800_000_000;

fn open() -> Task<'static> {
    Task {
        id: "t",
        state: "open",
        version: 0,
        lease_until: None,
        changed_at: Some(NOW),
        last_note: LastNote::Missing,
        open_questions: Some(0),
    }
}

fn claimed() -> Task<'static> {
    Task {
        state: "claimed",
        version: 1,
        lease_until: Some(NOW + 900),
        ..open()
    }
}

fn in_state(state: &'static str) -> Task<'static> {
    Task { state, ..open() }
}

#[track_caller]
fn check(task: Task<'_>, section: Section, badges: &[Badge]) {
    assert_eq!(
        place(&task, NOW),
        Placement {
            section,
            badges: badges.to_vec()
        },
        "{task:?}"
    );
}

#[test]
fn each_state_has_its_section() {
    check(open(), Section::Open, &[]);
    check(claimed(), Section::Working, &[]);
    check(in_state("failed"), Section::Failed, &[]);
    check(in_state("done"), Section::Done, &[]);
    for state in ["cancelled", "", "Open", "done "] {
        check(in_state(state), Section::Other, &[]);
    }
}

#[test]
fn a_claim_has_ended_from_its_last_second_on() {
    let until = |lease_until| Task {
        lease_until: Some(lease_until),
        ..claimed()
    };
    check(until(NOW + 1), Section::Working, &[]);
    check(
        until(NOW),
        Section::Stuck,
        &[Badge::ClaimEnded { seconds: 0 }],
    );
    check(
        until(NOW - 1),
        Section::Stuck,
        &[Badge::ClaimEnded { seconds: 1 }],
    );
}

#[test]
fn a_claim_without_an_end_is_stuck() {
    check(
        Task {
            lease_until: None,
            ..claimed()
        },
        Section::Stuck,
        &[Badge::ClaimWithoutEnd],
    );
}

#[test]
fn a_claim_without_an_end_can_also_be_quiet() {
    check(
        Task {
            lease_until: None,
            changed_at: Some(NOW - QUIET_SECONDS),
            ..claimed()
        },
        Section::Stuck,
        &[
            Badge::ClaimWithoutEnd,
            Badge::Quiet {
                seconds: QUIET_SECONDS,
            },
        ],
    );
}

#[test]
fn a_holder_is_quiet_from_two_hours_on() {
    assert_eq!(QUIET_SECONDS, 7_200);
    let held_for = |seconds| Task {
        changed_at: Some(NOW - seconds),
        ..claimed()
    };
    check(held_for(7_199), Section::Working, &[]);
    for seconds in [7_200, 7_201] {
        check(
            held_for(seconds),
            Section::Stuck,
            &[Badge::Quiet { seconds }],
        );
    }
}

#[test]
fn quiet_counts_from_the_later_of_the_claim_and_the_last_note() {
    let times = |held: i64, note: i64| Task {
        changed_at: Some(NOW - held),
        last_note: LastNote::At(NOW - note),
        ..claimed()
    };
    check(times(90_000, 7_199), Section::Working, &[]);
    check(times(7_199, 90_000), Section::Working, &[]);
    for (held, note) in [(90_000, 7_200), (7_200, 90_000), (7_200, 7_200)] {
        check(
            times(held, note),
            Section::Stuck,
            &[Badge::Quiet { seconds: 7_200 }],
        );
    }
}

#[test]
fn an_ended_claim_is_not_also_quiet() {
    check(
        Task {
            changed_at: Some(NOW - 90_000),
            lease_until: Some(NOW - 5),
            ..claimed()
        },
        Section::Stuck,
        &[Badge::ClaimEnded { seconds: 5 }],
    );
}

#[test]
fn one_recent_time_rules_out_quiet_whatever_else_is_unknown() {
    check(
        Task {
            changed_at: None,
            last_note: LastNote::At(NOW - 7_199),
            ..claimed()
        },
        Section::Working,
        &[],
    );
    check(
        Task {
            changed_at: Some(NOW - 7_199),
            last_note: LastNote::Unknown,
            ..claimed()
        },
        Section::Working,
        &[],
    );
}

#[test]
fn quiet_is_unknown_when_a_time_that_could_rule_it_out_is_missing() {
    let long_ago = NOW - 7_200;
    for (changed_at, last_note) in [
        (None, LastNote::Unknown),
        (None, LastNote::Missing),
        (None, LastNote::At(long_ago)),
        (Some(long_ago), LastNote::Unknown),
    ] {
        check(
            Task {
                changed_at,
                last_note,
                ..claimed()
            },
            Section::Working,
            &[Badge::QuietUnknown],
        );
    }
}

#[test]
fn a_silent_holder_who_may_be_waiting_is_not_called_quiet() {
    check(
        Task {
            changed_at: Some(NOW - 7_200),
            open_questions: None,
            ..claimed()
        },
        Section::Working,
        &[Badge::QuietUnknown, Badge::QuestionsUnknown],
    );
}

#[test]
fn an_open_task_is_old_from_three_days_on() {
    assert_eq!(OLD_SECONDS, 259_200);
    let open_for = |seconds| Task {
        changed_at: Some(NOW - seconds),
        ..open()
    };
    check(open_for(259_199), Section::Open, &[]);
    for seconds in [259_200, 259_201] {
        check(open_for(seconds), Section::Stuck, &[Badge::Old { seconds }]);
    }
}

#[test]
fn a_note_does_not_make_an_open_task_younger() {
    check(
        Task {
            changed_at: Some(NOW - OLD_SECONDS),
            last_note: LastNote::At(NOW),
            ..open()
        },
        Section::Stuck,
        &[Badge::Old {
            seconds: OLD_SECONDS,
        }],
    );
}

#[test]
fn an_open_task_without_a_change_time_has_an_unknown_age() {
    check(
        Task {
            changed_at: None,
            ..open()
        },
        Section::Open,
        &[Badge::OldUnknown],
    );
}

#[test]
fn an_open_task_is_passed_around_from_version_10_on() {
    let version = |version| Task { version, ..open() };
    check(version(9), Section::Open, &[]);
    for times in [10, 11] {
        check(
            version(times),
            Section::Stuck,
            &[Badge::PassedAround { times }],
        );
    }
}

#[test]
fn passed_around_alone_does_not_move_a_live_claim_out_of_working() {
    let version = |version| Task {
        version,
        changed_at: Some(NOW - 90_000),
        last_note: LastNote::At(NOW - 60),
        ..claimed()
    };
    check(version(9), Section::Working, &[]);
    for times in [10, 11] {
        check(
            version(times),
            Section::Working,
            &[Badge::PassedAround { times }],
        );
    }
}

#[test]
fn passed_around_is_shown_beside_what_makes_a_task_stuck() {
    check(
        Task {
            version: 10,
            lease_until: Some(NOW),
            ..claimed()
        },
        Section::Stuck,
        &[
            Badge::ClaimEnded { seconds: 0 },
            Badge::PassedAround { times: 10 },
        ],
    );
    check(
        Task {
            version: 10,
            changed_at: Some(NOW - 7_200),
            ..claimed()
        },
        Section::Stuck,
        &[
            Badge::Quiet { seconds: 7_200 },
            Badge::PassedAround { times: 10 },
        ],
    );
}

/// A restore makes the version a time in milliseconds, which counts nothing (ADR 0063).
#[test]
fn a_version_from_10_to_the_12_on_is_no_count() {
    let version = |version, task| Task { version, ..task };
    let ended = || Task {
        lease_until: Some(NOW),
        ..claimed()
    };
    let highest = 999_999_999_999;
    let passed_around = Badge::PassedAround { times: highest };
    assert_eq!(known_count(highest), Some(highest));
    check(version(highest, open()), Section::Stuck, &[passed_around]);
    check(
        version(highest, claimed()),
        Section::Working,
        &[passed_around],
    );
    let claim_ended = Badge::ClaimEnded { seconds: 0 };
    check(
        version(highest, ended()),
        Section::Stuck,
        &[claim_ended, passed_around],
    );
    for restored in [1_000_000_000_000, 1_000_000_000_001, i64::MAX] {
        assert_eq!(known_count(restored), None);
        check(version(restored, open()), Section::Open, &[]);
        check(version(restored, claimed()), Section::Working, &[]);
        check(version(restored, ended()), Section::Stuck, &[claim_ended]);
    }
}

/// A version below zero cannot be how often a task changed.
#[test]
fn a_negative_version_is_no_count() {
    for version in [-1, -10, i64::MIN] {
        assert_eq!(known_count(version), None);
        check(Task { version, ..open() }, Section::Open, &[]);
        check(
            Task {
                version,
                ..claimed()
            },
            Section::Working,
            &[],
        );
    }
}

#[test]
fn an_ended_or_unknown_task_is_never_stuck() {
    for (state, section) in [
        ("failed", Section::Failed),
        ("done", Section::Done),
        ("cancelled", Section::Other),
    ] {
        check(
            Task {
                version: 11,
                lease_until: Some(NOW - 1),
                changed_at: None,
                last_note: LastNote::Unknown,
                ..in_state(state)
            },
            section,
            &[],
        );
    }
}

#[test]
fn a_question_moves_an_open_or_claimed_task_to_waiting() {
    for count in [1, 6] {
        for task in [open(), claimed()] {
            check(
                Task {
                    open_questions: Some(count),
                    ..task
                },
                Section::Waiting,
                &[],
            );
        }
    }
}

#[test]
fn a_waiting_task_is_not_quiet_but_keeps_its_other_badges() {
    let asks = |task: Task<'static>| Task {
        open_questions: Some(1),
        changed_at: Some(NOW - OLD_SECONDS),
        version: 10,
        ..task
    };
    let passed_around = Badge::PassedAround { times: 10 };
    check(asks(claimed()), Section::Waiting, &[passed_around]);
    check(
        asks(open()),
        Section::Waiting,
        &[
            Badge::Old {
                seconds: OLD_SECONDS,
            },
            passed_around,
        ],
    );
    check(
        Task {
            lease_until: Some(NOW),
            ..asks(claimed())
        },
        Section::Waiting,
        &[Badge::ClaimEnded { seconds: 0 }, passed_around],
    );
    check(
        Task {
            changed_at: None,
            last_note: LastNote::Unknown,
            version: 1,
            ..asks(claimed())
        },
        Section::Waiting,
        &[],
    );
}

#[test]
fn a_question_on_any_other_task_is_a_badge_only() {
    for (state, section, badge) in [
        ("failed", Section::Failed, Badge::EndedWithQuestion),
        ("done", Section::Done, Badge::EndedWithQuestion),
        ("cancelled", Section::Other, Badge::HasQuestion),
    ] {
        check(
            Task {
                open_questions: Some(1),
                ..in_state(state)
            },
            section,
            &[badge],
        );
    }
}

#[test]
fn unknown_questions_are_shown_in_every_section() {
    for (state, section) in [
        ("open", Section::Open),
        ("claimed", Section::Working),
        ("failed", Section::Failed),
        ("done", Section::Done),
        ("cancelled", Section::Other),
    ] {
        check(
            Task {
                state,
                open_questions: None,
                lease_until: Some(NOW + 900),
                ..open()
            },
            section,
            &[Badge::QuestionsUnknown],
        );
    }
}

#[test]
fn a_change_after_the_clock_was_read_counts_as_just_now() {
    for task in [open(), claimed()] {
        let section = place(&task, NOW).section;
        check(
            Task {
                changed_at: Some(NOW + 5),
                last_note: LastNote::At(NOW + 6),
                ..task
            },
            section,
            &[],
        );
    }
}

#[test]
fn extreme_times_do_not_overflow() {
    let long_ago = |task: Task<'static>| Task {
        changed_at: Some(i64::MIN),
        last_note: LastNote::At(i64::MIN),
        ..task
    };
    for (task, badges) in [
        (long_ago(open()), vec![Badge::Old { seconds: i64::MAX }]),
        (
            Task {
                lease_until: None,
                ..long_ago(claimed())
            },
            vec![Badge::ClaimWithoutEnd, Badge::Quiet { seconds: i64::MAX }],
        ),
        (
            Task {
                lease_until: Some(i64::MIN),
                ..long_ago(claimed())
            },
            vec![Badge::ClaimEnded { seconds: i64::MAX }],
        ),
    ] {
        assert_eq!(
            place(&task, i64::MAX),
            Placement {
                section: Section::Stuck,
                badges
            }
        );
    }
}

/// `count` tasks whose ids and change times both rise with their position.
fn ended<'a>(ids: &'a [String], state: &'a str) -> Vec<Task<'a>> {
    ids.iter()
        .zip(0..)
        .map(|(id, i)| Task {
            id,
            state,
            changed_at: Some(1_000 + i),
            ..Task::default()
        })
        .collect()
}

fn ids(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("t{i:04}")).collect()
}

type Limit = fn(&[Task<'_>]) -> Ended;

const LIMITED: [(&str, Limit); 2] = [("failed", newest_failed), ("done", newest_done)];

#[test]
fn the_newest_50_of_each_kind_are_shown() {
    assert_eq!(NEWEST_ENDED, 50);
    for (state, limit) in LIMITED {
        for count in [0, 49, 50, 51] {
            let ids = ids(count);
            assert_eq!(
                limit(&ended(&ids, state)),
                Ended {
                    with_question: vec![],
                    more_with_question: 0,
                    newest: (0..count).rev().take(50).collect(),
                    total: count,
                    order_known: true,
                },
                "{count} {state}"
            );
        }
    }
}

#[test]
fn only_tasks_in_that_state_count() {
    let ids = ids(6);
    let mut tasks = ended(&ids, "done");
    for (task, state) in
        tasks
            .iter_mut()
            .zip(["failed", "done", "open", "claimed", "cancelled", "failed"])
    {
        task.state = state;
    }
    assert_eq!(newest_failed(&tasks).newest, [5, 0]);
    assert_eq!(newest_failed(&tasks).total, 2);
    assert_eq!(newest_done(&tasks).newest, [1]);
}

#[test]
fn tasks_that_ended_in_the_same_second_are_in_descending_id_order() {
    let ids = ids(3);
    for (state, limit) in LIMITED {
        let mut tasks = ended(&ids, state);
        for task in &mut tasks {
            task.changed_at = Some(7);
        }
        tasks.swap(0, 2);
        assert_eq!(limit(&tasks).newest, [0, 1, 2]);
        assert!(limit(&tasks).order_known);
    }
}

#[test]
fn without_change_times_all_failed_tasks_are_shown_and_50_done_ones() {
    let ids = ids(51);
    for ((state, limit), shown) in LIMITED.into_iter().zip([51, 50]) {
        let mut tasks = ended(&ids, state);
        for task in &mut tasks {
            task.changed_at = None;
        }
        let ended = limit(&tasks);
        assert_eq!(ended.newest, (0..51).rev().take(shown).collect::<Vec<_>>());
        assert_eq!(ended.total, 51);
        assert!(!ended.order_known);
    }
}

#[test]
fn a_task_without_a_change_time_comes_after_all_that_have_one() {
    let ids = ids(3);
    for (state, limit) in LIMITED {
        let mut tasks = ended(&ids, state);
        tasks[2].changed_at = None;
        assert_eq!(limit(&tasks).newest, [1, 0, 2]);
        assert!(!limit(&tasks).order_known);
    }
}

#[test]
fn the_order_is_known_if_only_a_done_task_that_is_not_shown_has_no_change_time() {
    let ids = ids(51);
    let mut tasks = ended(&ids, "done");
    tasks[50].changed_at = None;
    let done = newest_done(&tasks);
    assert_eq!(done.newest, (0..50).rev().collect::<Vec<_>>());
    assert!(done.order_known);

    tasks[49].changed_at = None;
    assert!(!newest_done(&tasks).order_known);
}

#[test]
fn failed_tasks_are_cut_once_50_have_a_change_time() {
    let ids = ids(60);
    let with_times = |count: usize| {
        let mut tasks = ended(&ids, "failed");
        for task in &mut tasks[count..] {
            task.changed_at = None;
        }
        newest_failed(&tasks)
    };
    assert_eq!(with_times(49).newest.len(), 60);
    assert!(!with_times(49).order_known);
    for count in [50, 51] {
        let newest: Vec<usize> = (0..count).rev().take(50).collect();
        assert_eq!(with_times(count).newest, newest);
        assert!(with_times(count).order_known);
    }
}

#[test]
fn ended_tasks_with_a_question_are_shown_besides_the_newest_50() {
    assert_eq!(NEWEST_WITH_QUESTION, 100);
    for (state, limit) in LIMITED {
        for asking in [99_usize, 100, 101] {
            let ids = ids(asking + 51);
            let mut tasks = ended(&ids, state);
            for task in &mut tasks[..asking] {
                task.open_questions = Some(1);
            }
            assert_eq!(
                limit(&tasks),
                Ended {
                    with_question: (0..asking).rev().take(100).collect(),
                    more_with_question: asking.saturating_sub(100),
                    newest: (asking + 1..asking + 51).rev().collect(),
                    total: asking + 51,
                    order_known: true,
                },
                "{asking} {state}"
            );
        }
    }
}

#[test]
fn a_page_of_all_ended_tasks_leaves_none_out() {
    let ids = ids(201);
    for state in ["failed", "done"] {
        let mut tasks = ended(&ids, state);
        for task in &mut tasks[..150] {
            task.open_questions = Some(1);
        }
        tasks[7].changed_at = Some(NOW + 1);
        let mut newest: Vec<usize> = (0..201).rev().filter(|&i| i != 7).collect();
        newest.insert(0, 7);
        let mut expected = Ended {
            with_question: vec![],
            more_with_question: 0,
            newest,
            total: 201,
            order_known: true,
        };
        tasks.push(open());
        assert_eq!(all_ended(&tasks, state), expected);

        tasks[0].changed_at = None;
        expected.order_known = false;
        assert_eq!(all_ended(&tasks, state), expected);
    }
}
