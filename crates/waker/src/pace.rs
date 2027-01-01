//! How long to wait between two looks at the board.

use std::time::Duration;

/// The longest wait because of failures alone.
pub const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);

/// The wait after a look that took `took`: at least `poll`, and ten times as long as the
/// look took, because it reads the whole board. After `failures` looks in a row that failed,
/// `poll` is doubled as many times, up to [`LONGEST_RETRY`].
pub fn next_look(poll: Duration, took: Duration, failures: u32) -> Duration {
    let retry = match failures {
        0 => Duration::ZERO,
        _ => poll.saturating_mul(1 << failures.min(16)),
    };
    poll.max(took.saturating_mul(10))
        .max(retry.min(LONGEST_RETRY))
}
