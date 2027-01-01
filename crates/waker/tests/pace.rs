use std::time::Duration;

use harbormaster_waker::pace::{LONGEST_RETRY, next_look};

const POLL: Duration = Duration::from_secs(10);
const MS: Duration = Duration::from_millis(1);

#[test]
fn a_slow_look_is_followed_by_a_wait_of_ten_times_as_long() {
    for (took, wait) in [
        (Duration::ZERO, POLL),
        (Duration::from_secs(1) - MS, POLL),
        (Duration::from_secs(1), POLL),
        (Duration::from_secs(1) + MS, POLL + 10 * MS),
        (Duration::from_secs(60), Duration::from_secs(600)),
        (Duration::MAX, Duration::MAX),
    ] {
        assert_eq!(next_look(POLL, took, 0), wait, "{took:?}");
    }
}

#[test]
fn each_failure_in_a_row_doubles_the_wait_up_to_a_limit() {
    let waits = [1, 2, 3, 4, 5, u32::MAX].map(|n| next_look(POLL, MS, n).as_secs());
    assert_eq!(waits, [20, 40, 80, 160, 300, 300]);
    // A look that failed late has cost the server as much as one that did not.
    assert_eq!(next_look(POLL, LONGEST_RETRY, 1), 10 * LONGEST_RETRY);
    let rare = Duration::from_secs(3600);
    assert_eq!(next_look(rare, MS, 1), rare);
}

#[test]
fn a_short_poll_keeps_doubling_past_five_failures() {
    let poll = Duration::from_secs(2);
    assert_eq!(next_look(poll, MS, 6), Duration::from_secs(128));
    assert_eq!(next_look(poll, MS, 7), Duration::from_secs(256));
    assert_eq!(next_look(poll, MS, 8), LONGEST_RETRY);
}

#[test]
fn a_failure_does_not_overflow_a_long_poll() {
    assert_eq!(next_look(Duration::MAX, MS, 1), Duration::MAX);
}
