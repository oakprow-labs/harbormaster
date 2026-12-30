const MAX_SHOWN: usize = 100;

/// Text from a log in a form that is safe to print: printable ASCII only,
/// everything else escaped, and at most 100 characters.
pub fn shown(text: &str) -> String {
    let mut safe = String::new();
    for c in text.chars().take(MAX_SHOWN) {
        match c {
            ' '..='~' => safe.push(c),
            _ => safe.extend(c.escape_unicode()),
        }
    }
    safe.truncate(MAX_SHOWN);
    // Many of these are held, and the escapes make far more than is kept.
    safe.shrink_to_fit();
    safe
}
