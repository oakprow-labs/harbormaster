//! HTML in which text from agents cannot act as markup.

/// What follows a text that was cut.
pub const CUT: &str = "… (cut)";

/// A piece of a page. There are two ways in: [`fixed`](Self::fixed) for markup that is
/// written in the source, and [`text`](Self::text) for everything else.
///
/// Markup from the source is accepted:
///
/// ```
/// harbormaster_dashboard::html::Html::new().fixed("<b>title</b>");
/// ```
///
/// Text that was made at run time cannot be passed as markup:
///
/// ```compile_fail
/// let title = String::from("<b>title</b>");
/// harbormaster_dashboard::html::Html::new().fixed(&title);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Html(String);

impl Html {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds markup as it is.
    pub fn fixed(&mut self, markup: &'static str) -> &mut Self {
        self.0.push_str(markup);
        self
    }

    /// Adds at most `limit` characters of `text`, then [`CUT`] if there were more.
    ///
    /// Markup characters are escaped, line breaks and tabs become spaces, and other
    /// control characters, those that change the direction of text and those that show and
    /// shape nothing become U+FFFD. The text sits in its own `<bdi>`, so it cannot reorder
    /// what is around it. Call this only between tags, never inside one.
    pub fn text(&mut self, text: &str, limit: usize) -> &mut Self {
        let mut chars = text.chars();
        self.0.push_str("<bdi>");
        for c in chars.by_ref().take(limit) {
            match clean(c) {
                '&' => self.0.push_str("&amp;"),
                '<' => self.0.push_str("&lt;"),
                '>' => self.0.push_str("&gt;"),
                '"' => self.0.push_str("&quot;"),
                '\'' => self.0.push_str("&#39;"),
                c => self.0.push(c),
            }
        }
        self.0.push_str("</bdi>");
        if chars.next().is_some() {
            self.0.push_str(CUT);
        }
        self
    }

    /// Adds a piece that was built on its own.
    pub fn append(&mut self, piece: &Html) -> &mut Self {
        self.0.push_str(&piece.0);
        self
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

fn clean(c: char) -> char {
    match c {
        '\t' | '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => ' ',
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            char::REPLACEMENT_CHARACTER
        }
        c if c.is_control() || shows_nothing(c) => char::REPLACEMENT_CHARACTER,
        c => c,
    }
}

/// Invisible or blank characters that can make a title look empty or two ids look the same.
/// Some ordinary text has them and gets marks too: Khmer words may be separated by U+200B,
/// and U+2800 is the blank cell of braille. Characters that shape the text around them
/// stay, such as joiners, variation selectors and the soft hyphen.
fn shows_nothing(c: char) -> bool {
    matches!(
        c,
        '\u{115f}'..='\u{1160}'
            | '\u{200b}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{e0000}'..='\u{e007f}'
    )
}
