use serde::Serialize;
use serde_json::{Map, Value, json};

/// The name under which harbormaster keeps its own fields in `extensions`.
pub const NAMESPACE: &str = "dev.oakprow.harbormaster";

/// What a reported cost includes.
pub const COST_COVERS: &str = "with subagents, and with earlier spend if the session was resumed";

/// Our own fields of a trajectory. A consolidated log keeps only the last
/// such object, so it is always written whole.
#[derive(Debug, Default, Serialize)]
pub struct OwnFields {
    pub run_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The task that woke the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The reported cost, which is written with [`COST_COVERS`].
    /// NaN and infinity are no cost.
    #[serde(skip_serializing_if = "not_finite")]
    pub cost_usd: Option<f64>,
    pub cut: u64,
    pub unreadable: u64,
    pub unknown: u64,
    pub replaced: u64,
}

impl OwnFields {
    /// The `extensions` of a trajectory, with these fields in it.
    pub fn extensions(&self) -> Map<String, Value> {
        let mut fields = json!(self);
        if !not_finite(&self.cost_usd) {
            fields["cost_covers"] = json!(COST_COVERS);
        }
        Map::from_iter([(NAMESPACE.to_owned(), fields)])
    }
}

fn not_finite(cost: &Option<f64>) -> bool {
    !cost.is_some_and(f64::is_finite)
}
