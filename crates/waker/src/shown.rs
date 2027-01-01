//! How text from outside is shown. The dashboard takes this file too (ADR 0204).

/// Text from the board or the config as a log line may show it: in quotes, with everything
/// that does not show written as an escape, and at most 100 characters of it.
pub fn shown(text: &str) -> String {
    const MOST: usize = 100;
    let start: String = text.chars().take(MOST).collect();
    if start.len() == text.len() {
        format!("{start:?}")
    } else {
        format!("{start:?}... ({} bytes)", text.len())
    }
}
