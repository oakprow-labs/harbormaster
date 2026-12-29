//! The JSON that the database stores for the files of a failure and the paths of a lesson.
//! Only what `encode_files` and `encode_paths` write has to be read back, and any other
//! spelling of the same arrays.

use crate::FailureFile;

/// A JSON array of `{name, hash, size}` objects.
pub(crate) fn encode_files(files: &[FailureFile]) -> String {
    array(files, |out, file| {
        out.push_str("{\"name\":");
        push_string(out, &file.name);
        out.push_str(",\"hash\":");
        push_string(out, &file.hash);
        out.push_str(",\"size\":");
        out.push_str(&file.size.to_string());
        out.push('}');
    })
}

/// A JSON array of strings.
pub(crate) fn encode_paths(paths: &[String]) -> String {
    array(paths, |out, path| push_string(out, path))
}

pub(crate) fn decode_files(text: &str) -> Result<Vec<FailureFile>, String> {
    Parser::new(text).whole_array(Parser::file)
}

pub(crate) fn decode_paths(text: &str) -> Result<Vec<String>, String> {
    Parser::new(text).whole_array(Parser::string)
}

fn array<T>(items: &[T], write: impl Fn(&mut String, &T)) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write(&mut out, item);
    }
    out.push(']');
    out
}

fn push_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    /// Takes `wanted` if it comes next, after any space.
    fn eat(&mut self, wanted: char) -> bool {
        self.ws();
        let there = self.peek() == Some(wanted);
        if there {
            self.bump();
        }
        there
    }

    fn expect(&mut self, wanted: char) -> Result<(), String> {
        match self.bump() {
            Some(c) if c == wanted => Ok(()),
            other => Err(format!("expected {wanted:?}, got {other:?}")),
        }
    }

    fn need(&mut self, wanted: char) -> Result<(), String> {
        self.ws();
        self.expect(wanted)
    }

    /// An array of what `item` reads, and nothing after it.
    fn whole_array<T>(
        mut self,
        item: fn(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        self.need('[')?;
        let mut items = Vec::new();
        if !self.eat(']') {
            loop {
                self.ws();
                items.push(item(&mut self)?);
                if !self.eat(',') {
                    self.need(']')?;
                    break;
                }
            }
        }
        self.ws();
        if self.peek().is_some() {
            return Err("text after the array".into());
        }
        Ok(items)
    }

    fn file(&mut self) -> Result<FailureFile, String> {
        self.expect('{')?;
        let (mut name, mut hash, mut size) = (None, None, None);
        if !self.eat('}') {
            loop {
                self.ws();
                let key = self.string()?;
                self.need(':')?;
                self.ws();
                match key.as_str() {
                    "name" => name = Some(self.string()?),
                    "hash" => hash = Some(self.string()?),
                    "size" => size = Some(self.integer()?),
                    other => return Err(format!("unknown file field {other:?}")),
                }
                if !self.eat(',') {
                    self.need('}')?;
                    break;
                }
            }
        }
        Ok(FailureFile {
            name: name.ok_or("a file has no name")?,
            hash: hash.ok_or("a file has no hash")?,
            size: size.ok_or("a file has no size")?,
        })
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => out.push(self.escape()?),
                Some(c) if (c as u32) < 0x20 => {
                    return Err("control character in a JSON string".into());
                }
                Some(c) => out.push(c),
                None => return Err("a JSON string is not closed".into()),
            }
        }
    }

    /// The character after a `\`.
    fn escape(&mut self) -> Result<char, String> {
        Ok(match self.bump() {
            Some(c @ ('"' | '\\' | '/')) => c,
            Some('b') => '\u{08}',
            Some('f') => '\u{0c}',
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('u') => {
                let mut code = self.hex4()?;
                if (0xD800..=0xDBFF).contains(&code) {
                    self.expect('\\')?;
                    self.expect('u')?;
                    let low = self.hex4()?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err("bad surrogate pair".into());
                    }
                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                }
                char::from_u32(code).ok_or_else(|| format!("bad character code {code:#x}"))?
            }
            other => return Err(format!("bad escape {other:?}")),
        })
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut n = 0;
        for _ in 0..4 {
            let c = self.bump().ok_or("short \\u escape")?;
            let d = c.to_digit(16).ok_or("bad \\u escape")?;
            n = (n << 4) | d;
        }
        Ok(n)
    }

    fn integer(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.bump();
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err("expected an integer".into());
        }
        self.text[start..self.pos]
            .parse()
            .map_err(|_| "expected an integer in range".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_below_128_and_a_few_above_come_back() {
        let mut text: String = (0..128u8).map(char::from).collect();
        text.push_str("é\u{2028}\u{ffff}\u{10000}\u{10ffff}");
        let paths = vec![text.clone(), String::new()];
        assert_eq!(decode_paths(&encode_paths(&paths)), Ok(paths));
        let files = vec![
            FailureFile::new(text.clone(), text, i64::MAX),
            FailureFile::new("", "", i64::MIN),
        ];
        assert_eq!(decode_files(&encode_files(&files)), Ok(files));
    }

    #[test]
    fn the_stored_text_is_compact_json() {
        assert_eq!(encode_paths(&[]), "[]");
        assert_eq!(encode_files(&[]), "[]");
        assert_eq!(encode_paths(&["a\"\u{1}".into()]), r#"["a\"\u0001"]"#);
        let file = FailureFile::new("a", "h", 7);
        assert_eq!(
            encode_files(&[file]),
            r#"[{"name":"a","hash":"h","size":7}]"#
        );
    }

    #[test]
    fn other_spellings_of_the_same_arrays_are_read() {
        assert_eq!(decode_paths(" [ ] "), Ok(vec![]));
        assert_eq!(
            decode_paths(r#"[ "\/\u00e9\ud800\udc00" , "b" ]"#),
            Ok(vec!["/é\u{10000}".into(), "b".into()])
        );
        assert_eq!(
            decode_files(r#"[ { "size" : -1 , "hash" : "h" , "name" : "a" } ]"#),
            Ok(vec![FailureFile::new("a", "h", -1)])
        );
    }

    #[test]
    fn what_is_not_such_an_array_is_refused() {
        for text in [
            "",
            "[",
            "{}",
            r#"["a""#,
            r#"["a",]"#,
            r#"["a"]x"#,
            r#"["\x"]"#,
            r#"["\ud800"]"#,
            r#"["\ud800A"]"#,
            r#"["\udc00"]"#,
            r#"["\u12"]"#,
            "[\"a\nb\"]",
            "[1]",
        ] {
            assert!(decode_paths(text).is_err(), "{text:?}");
        }
        for text in [
            "[{}]",
            r#"["a"]"#,
            r#"[{"name":"a","hash":"h"}]"#,
            r#"[{"name":"a","size":1}]"#,
            r#"[{"hash":"h","size":1}]"#,
            r#"[{"name":"a","hash":"h","size":1.5}]"#,
            r#"[{"name":"a","hash":"h","size":1e3}]"#,
            r#"[{"name":"a","hash":"h","size":-}]"#,
            r#"[{"name":"a","hash":"h","size":9223372036854775808}]"#,
            r#"[{"name":"a","hash":"h","size":1,"more":1}]"#,
            r#"[{"name":"a","hash":"h","size":1,}]"#,
        ] {
            assert!(decode_files(text).is_err(), "{text:?}");
        }
    }
}
