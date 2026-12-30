use std::io::{self, BufRead, BufReader, ErrorKind, Read};

const KEPT_BYTES: usize = 64 << 10;

/// One line, and the byte position at which it starts.
#[derive(Debug)]
pub enum Line<'a> {
    Whole { at: u64, bytes: &'a [u8] },
    TooLong { at: u64 },
}

/// Gives the lines that have ended. A last line without its line end is held
/// back, so the same value can be asked again when the input has grown.
pub struct Lines<R> {
    input: BufReader<R>,
    limit: usize,
    line: Vec<u8>,
    at: u64,
    length: u64,
    ended: bool,
}

impl<R: Read> Lines<R> {
    /// `limit` is the most bytes a line may have, without its line end.
    pub fn new(input: R, limit: usize) -> Self {
        Self {
            input: BufReader::new(input),
            limit,
            line: Vec::new(),
            at: 0,
            length: 0,
            ended: false,
        }
    }

    pub fn get_mut(&mut self) -> &mut R {
        self.input.get_mut()
    }

    /// The last line, if it has not ended, as far as [`Lines::next_line`] has
    /// read it.
    pub fn unfinished(&self) -> Option<Line<'_>> {
        (!self.ended && self.length > 0).then(|| self.current())
    }

    fn current(&self) -> Line<'_> {
        let at = self.at;
        if self.length > self.limit as u64 {
            Line::TooLong { at }
        } else {
            Line::Whole {
                at,
                bytes: &self.line,
            }
        }
    }

    /// `None` means that no further line has ended yet.
    pub fn next_line(&mut self) -> io::Result<Option<Line<'_>>> {
        if self.ended {
            self.at += self.length + 1;
            self.length = 0;
            self.line.clear();
            // One long line must not stay taken for as long as this lives.
            self.line.shrink_to(KEPT_BYTES);
            self.ended = false;
        }
        while !self.ended {
            let chunk = match self.input.fill_buf() {
                Ok([]) => return Ok(None),
                Ok(chunk) => chunk,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let end = chunk.iter().position(|&byte| byte == b'\n');
            let part = &chunk[..end.unwrap_or(chunk.len())];
            self.length += part.len() as u64;
            if self.length > self.limit as u64 {
                self.line = Vec::new();
            } else {
                self.line.extend_from_slice(part);
            }
            let used = part.len() + usize::from(end.is_some());
            self.ended = end.is_some();
            self.input.consume(used);
        }
        Ok(Some(self.current()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_over_the_limit_is_not_held() {
        for input in [&[b'a'; 100_000][..], b"aaaaaaaaaaaaaaaaaaaa\n"] {
            let mut lines = Lines::new(input, 10);
            let _ = lines.next_line().unwrap();
            assert_eq!(lines.line.capacity(), 0);
        }
    }

    #[test]
    fn a_long_line_does_not_stay_taken() {
        let mut input = vec![b'a'; 1 << 20];
        input.push(b'\n');
        let mut lines = Lines::new(&input[..], 2 << 20);
        let _ = lines.next_line().unwrap();
        assert!(lines.next_line().unwrap().is_none());
        assert!(lines.line.capacity() <= KEPT_BYTES);
    }
}
