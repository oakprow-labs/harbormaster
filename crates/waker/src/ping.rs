//! Pings: notes that start with `@` and the name of a session.

use harbormaster_client::Note;

/// The session that a note's body pings: the text after an `@` at the very start, up to the
/// first white space, `:`, `,` or the end. It has a `/` with text on both sides.
pub fn pinged(body: &str) -> Option<&str> {
    let name = body
        .strip_prefix('@')?
        .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
        .next()?;
    (name.contains('/') && !name.split('/').any(str::is_empty)).then_some(name)
}

/// How many of a task's notes ping any session, listed on this machine or not.
pub fn count(notes: &[Note]) -> usize {
    notes
        .iter()
        .filter(|note| pinged(&note.body).is_some())
        .count()
}

/// One `LIKE` pattern that finds every ping for any of `names`. It finds other notes too,
/// so whoever uses it still has to look at each with [`pinged`].
///
/// The search reads every note on the board. A request that lists only the notes from a
/// given moment on should take its place once the server has one.
pub fn search_pattern<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut names = names.into_iter();
    let mut common = names.next().unwrap_or_default();
    for name in names {
        let same = common
            .char_indices()
            .zip(name.chars())
            .find(|((_, a), b)| a != b)
            .map_or(common.len().min(name.len()), |((at, _), _)| at);
        common = &common[..same];
    }
    let mut pattern = String::from("@");
    for c in common.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}
