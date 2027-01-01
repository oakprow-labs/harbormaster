//! The two files that describe a run, beside its stream. Each starts with a
//! format number, and a file with another number is refused.

use std::io::{self, ErrorKind};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FORMAT: u64 = 1;

/// `about.json`: what is known of a run when it starts.
#[derive(Debug, PartialEq, Deserialize, Serialize)]
pub struct About {
    pub run_id: String,
    pub session: String,
    /// The kind of the stream, such as `claude`.
    pub stream: String,
    pub work_folder: PathBuf,
    /// Unix seconds.
    pub started: u64,
    /// Unix seconds by which the run has ended.
    pub latest_end: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The note that woke the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `end.json`: how a run ended.
#[derive(Debug, PartialEq, Deserialize, Serialize)]
pub struct End {
    pub outcome: Outcome,
    /// Whether the stream lacks a part of what was printed.
    pub cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Completed,
    Failed,
    Cancelled,
    /// Nothing saw the end.
    Lost,
}

impl About {
    pub fn to_json(&self) -> io::Result<Vec<u8>> {
        numbered(self)
    }

    pub fn from_json(bytes: &[u8]) -> io::Result<Self> {
        read(bytes)
    }
}

impl End {
    pub fn to_json(&self) -> io::Result<Vec<u8>> {
        numbered(self)
    }

    pub fn from_json(bytes: &[u8]) -> io::Result<Self> {
        read(bytes)
    }
}

fn numbered<T: Serialize>(rest: &T) -> io::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Numbered<'a, T> {
        format: u64,
        #[serde(flatten)]
        rest: &'a T,
    }
    Ok(serde_json::to_vec(&Numbered {
        format: FORMAT,
        rest,
    })?)
}

fn read<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    let value: Value = serde_json::from_slice(bytes)?;
    if value.get("format").and_then(Value::as_u64) != Some(FORMAT) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("the format number is not {FORMAT}"),
        ));
    }
    Ok(serde_json::from_value(value)?)
}
