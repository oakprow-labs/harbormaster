//! The command `harbormaster reject-result` (ADR 9009).

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::client::{Server, accepted};
use crate::commands::{Failure, say};
use crate::hint::word;

/// Records that a person rejects the result of `task`, with `summary` as the reason. The
/// task stays as it is.
pub async fn result(addr: &str, task: &str, summary: &str) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let reply = server.ask(&json!({"op": "get_task", "id": task})).await?;
    let reply = accepted(reply)?;
    let version = match reply.get("task") {
        Some(Value::Null) => return Err(format!("there is no task {}", word(task)).into()),
        found => found.and_then(|task| task.get("version")?.as_i64()),
    };
    // A task that is done keeps the version of the claim that finished it.
    let version = version.ok_or_else(|| server.is_another())?;
    let id = new_id();
    let request = json!({"op": "report_failure", "id": id, "task": task,
        "claim_version": version, "kind": "rejected", "author": "person",
        "start_commit": "", "fingerprint": "", "summary": summary, "files": [],
        "parent": null});
    let unsure = |e| format!("{e}; the failure may have been recorded; list_failures shows it");
    let reply = accepted(server.ask(&request).await.map_err(unsure)?)?;
    if reply.get("ok") != Some(&Value::Bool(true)) {
        return Err(unsure("the server did not say ok".into()).into());
    }
    say(&format!("rejected {}: failure {id}", word(task)));
    Ok(())
}

fn new_id() -> String {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let nanos = since.map_or(0, |since| since.as_nanos());
    format!("rejected-{nanos:x}-{:x}", std::process::id())
}
