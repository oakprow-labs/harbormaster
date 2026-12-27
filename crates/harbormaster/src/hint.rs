//! The hint that the name of a repo may be misspelled (ADR 0066). The server gives it and so
//! does `set-repo-limit`: the library and the program each have this module for themselves,
//! so it is no part of the library's API.

/// How many of the other repos a hint shows.
const SHOWN: usize = 20;

/// Asks whether `repo` is spelled right if it is not among those that are `there`: the ones
/// that have a limit or an unfinished task. `lacks` says that it has neither.
pub fn about(repo: &str, lacks: &str, there: &[&str]) -> Option<String> {
    if there.is_empty() || there.contains(&repo) {
        return None;
    }
    let shown = there.iter().take(SHOWN).map(|r| word(r));
    let mut others = shown.collect::<Vec<_>>().join(", ");
    if there.len() > SHOWN {
        others += &format!(" and {} more", there.len() - SHOWN);
    }
    Some(format!(
        "is {} spelled right? It {lacks}. The repos that have either: {others}",
        word(repo)
    ))
}

/// `name` as one word on one line. It is quoted if it is empty or has a space, a double quote,
/// a backslash, a combining accent or a character that nobody would see. A backup that was
/// changed by hand can bring any name.
pub fn word(name: &str) -> String {
    let quoted = format!("{name:?}").replace(' ', "\\u{20}");
    if name.is_empty() || quoted.len() != name.len() + 2 {
        quoted
    } else {
        name.to_owned()
    }
}
