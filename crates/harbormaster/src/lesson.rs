//! The command `harbormaster approve-lesson` (ADR 0194).

use std::io::{self, ErrorKind, Write};

use crewlog::{Store, connect};
use harbormaster::lessons::{approval_line, hash_text};
use serde_json::Value;

use crate::client::Server;
use crate::commands::Failure;

/// Prints the line to add to the file named by `HARBORMASTER_LESSONS` for lesson `id`.
/// It does not edit the file: a person on the server host adds or removes the line.
pub async fn approve(target: &str, id: &str) -> Result<(), Failure> {
    let (lesson_id, text) = if target.contains("://") {
        let db = connect(target).await?;
        let Some(lesson) = db.get_lesson(id).await? else {
            return Err(format!("there is no lesson {id:?}").into());
        };
        (lesson.id, lesson.text)
    } else {
        let mut server = Server::reach(target).await?;
        let reply = server
            .ask(&serde_json::json!({"op":"get_lesson","id":id}))
            .await?;
        if let Some(error) = reply.get("error").and_then(Value::as_str) {
            if error.starts_with("bad request: unknown variant") {
                return Err("the server is too old for approve-lesson; upgrade it".into());
            }
            return Err(format!("the server refused: {error}").into());
        }
        let Some(lesson) = reply.get("lesson").filter(|lesson| !lesson.is_null()) else {
            return Err(format!("there is no lesson {id:?}").into());
        };
        let lesson_id = lesson
            .get("id")
            .and_then(Value::as_str)
            .ok_or("the server's reply has no lesson id")?
            .to_owned();
        let text = lesson
            .get("text")
            .and_then(Value::as_str)
            .ok_or("the server's reply has no lesson text")?
            .to_owned();
        (lesson_id, text)
    };
    let line = approval_line(&lesson_id, &hash_text(&text));
    let mut out = io::stdout();
    let result = out
        .write_all(line.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("cannot write the line: {e}").into()),
    }
}
