//! The command `harbormaster reject-result` (ADR 0195).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crewlog::Failure as Record;
use serde_json::{Value, json};

use crate::client::{Server, accepted};
use crate::commands::{Failure, now, say};

/// Who the command records as the failure's author. The owner runs it; it asks for no name.
const AUTHOR: &str = "owner";
/// What the command records as the failure's kind.
const KIND: &str = "rejected";

static NEXT: AtomicU64 = AtomicU64::new(0);

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("rejected-{nanos:x}-{:x}-{n:x}", std::process::id())
}

/// Records a failure of kind `rejected` for `task`, with `summary`, on the server at `addr`.
pub async fn result(addr: &str, task: &str, summary: &str) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let id = new_id();
    let failure = Record::new(id.clone(), task, 0, KIND, AUTHOR, now(), summary);
    let request = json!({
        "op": "report_failure",
        "id": failure.id,
        "task": failure.task,
        "claim_version": failure.claim_version,
        "kind": failure.kind,
        "author": failure.author,
        "start_commit": failure.start_commit,
        "fingerprint": failure.fingerprint,
        "summary": failure.summary,
        "files": [],
        "parent": Value::Null,
    });
    let unsure = |e| format!("{e}; the failure may have been recorded; list_failures shows it");
    let reply = server.ask(&request).await.map_err(unsure)?;
    let reply = accepted(reply)?;
    if reply.get("ok") != Some(&Value::Bool(true)) {
        return Err(unsure("the server did not say ok".into()).into());
    }
    say(&format!("rejected {task}: failure {id}"));
    Ok(())
}
