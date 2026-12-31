//! The command `harbormaster approve-lesson` (ADR 0194).

use harbormaster::lessons::Approval;
use serde_json::{Value, json};

use crate::client::{Server, accepted};
use crate::commands::{Failure, print, warn};
use crate::hint::word;

/// Prints the line that approves the lesson `id`. It changes nothing: a person adds the
/// line to the file.
pub async fn approve(addr: &str, id: &str) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let reply = server.ask(&json!({"op": "get_lesson", "id": id})).await?;
    let mut reply = accepted(reply)?;
    let lesson = match reply.get_mut("lesson").map(Value::take) {
        Some(Value::Null) => return Err(format!("there is no lesson {}", word(id)).into()),
        lesson => lesson.and_then(|lesson| serde_json::from_value::<Approval>(lesson).ok()),
    };
    let lesson = lesson.ok_or_else(|| server.is_another())?;
    print("the line", &format!("{}\n", lesson.line()))?;
    warn(
        "read that line: it approves the lesson once you add it to the file that \
         HARBORMASTER_LESSONS names where the server runs",
    );
    Ok(())
}
