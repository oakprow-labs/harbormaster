//! The line in which the server says which board it serves.

use crate::commands::may_hold_password;

/// How far tasks and notes are counted, so that a large board does not delay the start.
pub const COUNT_TO: i64 = 100_000;

/// `found` is what [`Db::count_board`](crewlog::Db::count_board) gave for `COUNT_TO + 1`
/// before the start changed the database, and `place` is where the board is.
pub fn board(place: &str, found: Option<(i64, i64)>) -> String {
    let (did, (tasks, notes)) = match found {
        Some(counts) => ("opened the board", counts),
        None => ("made a new, empty board", (0, 0)),
    };
    let (tasks, notes) = (number(tasks), number(notes));
    let version = env!("CARGO_PKG_VERSION");
    format!("harbormaster {version}: {did} {place} (tasks: {tasks}, notes: {notes})")
}

fn number(count: i64) -> String {
    if count > COUNT_TO {
        format!("over {COUNT_TO}")
    } else {
        count.to_string()
    }
}

/// Where the Turso database of `url` is, by its absolute path.
pub fn turso_place(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = rest.rsplit_once('?').map_or(rest, |(path, _)| path);
    if path == ":memory:" {
        return "in memory".into();
    }
    if may_hold_password(path) {
        return "in a file whose name looks like a database URL".into();
    }
    match std::path::absolute(path) {
        Ok(path) => format!("in {}", path.display()),
        Err(_) => format!("in {path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_is_exact_up_to_the_bound_and_no_further() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            board("in memory", Some((COUNT_TO, COUNT_TO + 1))),
            format!(
                "harbormaster {version}: opened the board in memory \
                 (tasks: 100000, notes: over 100000)"
            )
        );
    }

    #[test]
    fn a_turso_place_shows_no_path_that_looks_like_a_url() {
        for url in [
            "turso://postgres://u:MADEUP@h/db",
            "turso:///u:MADEUP@h",
            "turso://u:MADEUP@h?mvcc",
            "sqlite://u:MADEUP@h/db",
            "sqlite://sqlite://u:MADEUP@h",
        ] {
            assert_eq!(
                turso_place(url),
                "in a file whose name looks like a database URL",
                "{url}"
            );
        }
    }

    #[test]
    fn a_turso_place_shows_an_ordinary_path() {
        for path in ["crew.db", "me@work/crew.db", r"C:\boards\crew.db"] {
            let absolute = std::path::absolute(path).unwrap();
            for url in [format!("turso://{path}"), format!("sqlite://{path}?mvcc")] {
                assert_eq!(turso_place(&url), format!("in {}", absolute.display()));
            }
        }
    }
}
