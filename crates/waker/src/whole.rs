//! The pings when they are too long for one answer. The answer to `backup` has every note on
//! a line of its own (ADR 0063), so it can be read however long it is, and of a ping only
//! what [`Heard`] has is kept.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use harbormaster_client::Note;
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::board::{Failure, MOST_BYTES};
use crate::config::Config;
use crate::ping::pinged;
use crate::rules::Heard;
use crate::shown;

pub(crate) struct Whole {
    pub(crate) pings: Vec<Heard>,
    /// How many pings each task has, by anybody and for anybody.
    on_task: BTreeMap<String, usize>,
}

impl Whole {
    pub(crate) fn pings_on(&self, task: &str) -> usize {
        self.on_task.get(task).copied().unwrap_or(0)
    }
}

/// A line of the answer, of which only notes and the end matter here.
#[derive(Deserialize)]
struct Line {
    note: Option<Note>,
    end: Option<End>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct End {
    notes: usize,
    #[serde(rename = "checksum")]
    _checksum: IgnoredAny,
}

/// Asks the server for its backup and reads the pings from it. Nothing is written to disk.
pub(crate) async fn read(server: SocketAddr, config: &Config) -> Result<Whole, Failure> {
    let failed = |e: std::io::Error| shown(&e.to_string());
    let mut stream = TcpStream::connect(server).await.map_err(failed)?;
    let ask = b"{\"op\":\"backup\"}\n";
    stream.write_all(ask).await.map_err(failed)?;
    collect(BufReader::new(stream), config, MOST_BYTES).await
}

/// Reads up to the `end` line. `most` is the longest line that is read, and the most memory
/// that what is kept may take, both in bytes.
async fn collect(
    mut input: impl AsyncBufRead + Unpin,
    config: &Config,
    most: usize,
) -> Result<Whole, Failure> {
    let mut whole = Whole {
        pings: Vec::new(),
        on_task: BTreeMap::new(),
    };
    let (mut line, mut notes, mut kept) = (Vec::new(), 0, 0);
    loop {
        line.clear();
        // One byte past the limit, for the newline of a line exactly at it.
        let mut part = (&mut input).take(most as u64 + 1);
        let read = part.read_until(b'\n', &mut line).await;
        read.map_err(|e| shown(&e.to_string()))?;
        if !line.ends_with(b"\n") {
            return Err(if line.len() > most {
                format!("a line of the backup is over the limit of {most} bytes")
            } else {
                "the backup stopped before its end".into()
            });
        }
        let parsed: Line = serde_json::from_slice(&line)
            .map_err(|e| format!("a line of the backup: {}", shown(&e.to_string())))?;
        if let Some(error) = parsed.error {
            return Err(shown(&error));
        }
        if let Some(end) = parsed.end {
            if end.notes != notes {
                return Err(format!(
                    "the backup has {notes} notes and should have {}",
                    end.notes
                ));
            }
            return Ok(whole);
        }
        let Some(note) = parsed.note else { continue };
        notes += 1;
        if pinged(&note.body).is_none() {
            continue;
        }
        if let Some(ping) = Heard::of(config, &note) {
            kept += ping.bytes();
            whole.pings.push(ping);
        }
        if let Some(task) = note.task {
            let bytes = size_of::<(String, usize)>() + task.len();
            let count = whole.on_task.entry(task).or_insert_with(|| {
                kept += bytes;
                0
            });
            *count += 1;
        }
        if kept > most {
            return Err(format!(
                "keeping them takes more than {most} bytes; no note is ever removed, see \
                 Known limits in docs/WAKER.md"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: &str = r#"{"end":{"tasks":0,"notes":2,"checksum":"0"}}"#;

    fn config() -> Config {
        Config::parse("[pc/alice]\nprogram = /bin/true\n").unwrap()
    }

    fn note(id: &str, body: &str) -> String {
        format!(
            r#"{{"note":{{"id":"{id}","ts":1,"author":"pc/eve","kind":"k","body":"{body}","task":"t","received_at":5}}}}"#
        )
    }

    fn backup(lines: &[&str]) -> String {
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn two_pings() -> [String; 2] {
        [note("a", "@pc/alice look"), note("b", "@qq/x look")]
    }

    async fn read(text: &str, most: usize) -> Result<Whole, Failure> {
        collect(text.as_bytes(), &config(), most).await
    }

    #[tokio::test]
    async fn the_pings_for_listed_sessions_are_kept_and_all_pings_are_counted() {
        let [a, b] = two_pings();
        let header = r#"{"backup":{"format":1}}"#;
        let task = r#"{"task":{"id":"t"}}"#;
        let text = backup(&[header, task, &a, &b, END]);
        let whole = read(&text, MOST_BYTES).await.unwrap();
        let heard = crate::rules::heard(
            &config(),
            &[serde_json::from_str::<Line>(&a).unwrap().note.unwrap()],
        );
        assert_eq!(whole.pings, heard);
        assert_eq!(whole.pings_on("t"), 2);
        assert_eq!(whole.pings_on("other"), 0);
    }

    #[tokio::test]
    async fn a_backup_that_is_not_whole_is_not_used() {
        let [a, b] = two_pings();
        for (text, says) in [
            (backup(&[&a, &b]), "stopped before its end"),
            (format!("{a}\n{b}\n{END}"), "stopped before its end"),
            (backup(&[&a, END]), "has 1 notes and should have 2"),
            (backup(&[r#"{"error":"no such thing"}"#]), "no such thing"),
            (backup(&["not json"]), "a line of the backup"),
        ] {
            let failure = read(&text, MOST_BYTES).await.err().unwrap();
            assert!(failure.contains(says), "{failure}");
        }
    }

    #[tokio::test]
    async fn what_is_kept_may_take_the_limit_and_not_a_byte_more() {
        let [a, b] = two_pings();
        let text = backup(&[&a, &b, END]);
        let whole = read(&text, MOST_BYTES).await.unwrap();
        let kept = whole.pings[0].bytes() + size_of::<(String, usize)>() + "t".len();
        assert!(kept > a.len(), "the limit must not be met by a line first");
        assert!(read(&text, kept).await.is_ok());
        let failure = read(&text, kept - 1).await.err().unwrap();
        assert!(
            failure.starts_with("keeping them takes more than"),
            "{failure}"
        );
    }

    #[tokio::test]
    async fn a_line_may_be_as_long_as_the_limit_and_not_a_byte_longer() {
        let long = note("a", &"x".repeat(1000));
        let end = r#"{"end":{"notes":1,"checksum":"0"}}"#;
        let text = backup(&[&long, end]);
        assert!(read(&text, long.len()).await.is_ok());
        let failure = read(&text, long.len() - 1).await.err().unwrap();
        assert!(
            failure.starts_with("a line of the backup is over"),
            "{failure}"
        );
    }
}
