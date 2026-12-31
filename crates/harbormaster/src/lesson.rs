//! The command `harbormaster approve-lesson` (ADR 0194).

use harbormaster::lessons::Approval;
use serde_json::{Value, json};

use crate::client::{Server, accepted};
use crate::commands::{Failure, print, warn};
use crate::hint::word;

/// What a line has of a lesson. The reply has its state and counts too.
const FIELDS: [&str; 6] = ["id", "failure", "repo", "paths", "text", "test"];

/// Prints the line that approves the lesson `id`. It changes nothing: a person adds the
/// line to the file.
pub async fn approve(addr: &str, id: &str) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let reply = server.ask(&json!({"op": "get_lesson", "id": id})).await?;
    let mut reply = accepted(reply)?;
    let lesson = match reply.get_mut("lesson").map(Value::take) {
        Some(Value::Null) => return Err(format!("there is no lesson {}", word(id)).into()),
        lesson => lesson.and_then(|mut lesson| {
            let fields = lesson.as_object_mut()?;
            fields.retain(|field, _| FIELDS.contains(&field.as_str()));
            serde_json::from_value::<Approval>(lesson).ok()
        }),
    };
    let lesson = lesson.ok_or_else(|| server.is_another())?;
    print("the line", &format!("{}\n", lesson.line()))?;
    warn(
        "read that line: it approves the lesson once you add it to the file that \
         HARBORMASTER_LESSONS names where the server runs",
    );
    Ok(())
}
