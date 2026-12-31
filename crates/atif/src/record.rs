//! The fields of a record that harbormaster uses. A field that is missing or
//! has the wrong type reads as `None` or empty, and such a field is not written.

use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// A struct is read from an object only; serde would also take a list.
pub(crate) fn object_of<T: DeserializeOwned>(value: Value) -> Option<T> {
    value.is_object().then(|| T::deserialize(value).ok())?
}

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).unwrap_or_default())
}

fn object<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    Ok(object_of(Value::deserialize(d)?))
}

fn list<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => items.into_iter().filter_map(object_of).collect(),
        _ => Vec::new(),
    })
}

fn integer<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + FromStr,
{
    Ok(match Value::deserialize(d)? {
        Value::String(text) => text.parse().ok(),
        value => T::deserialize(value).ok(),
    })
}

/// Whether nothing is known of a field, so that it is not written.
fn unknown<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

macro_rules! records {
    ($($(#[$doc:meta])* $name:ident {
        $($field:ident: $type:ty = $read:literal,)*
    })*) => {$(
        $(#[$doc])*
        #[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
        #[serde(default)]
        pub struct $name {
            $(
                #[serde(deserialize_with = $read, skip_serializing_if = "unknown")]
                pub $field: $type,
            )*
        }
    )*};
}

records! {
    Meta {
        schema_version: Option<String> = "lenient",
        document_type: Option<String> = "lenient",
    }
    /// The envelope of an event, with its one payload.
    Event {
        event_id: Option<String> = "lenient",
        timestamp: Option<String> = "lenient",
        response_id: Option<String> = "lenient",
        trajectory: Option<Trajectory> = "object",
        step: Option<Step> = "object",
        action: Option<Action> = "object",
        extensions: Map<String, Value> = "lenient",
    }
    /// A change to what is known of a trajectory.
    Trajectory {
        parent_trajectory_id: Option<String> = "lenient",
        parent_event_id: Option<String> = "lenient",
        parent_action_id: Option<String> = "lenient",
        parent_reason: Option<String> = "lenient",
        status: Option<String> = "lenient",
        agent: Option<Agent> = "object",
        environments: Vec<Environment> = "list",
        final_metrics: Option<FinalMetrics> = "object",
        extensions: Map<String, Value> = "lenient",
    }
    Agent {
        name: Option<String> = "lenient",
        version: Option<String> = "lenient",
        model: Option<Model> = "object",
    }
    Model {
        name: Option<String> = "lenient",
    }
    Environment {
        cwd: Option<String> = "lenient",
    }
    FinalMetrics {
        total_input_tokens: Option<u64> = "integer",
        total_output_tokens: Option<u64> = "integer",
        total_cache_read_tokens: Option<u64> = "integer",
        total_cache_write_tokens: Option<u64> = "integer",
    }
    Step {
        source: Option<String> = "lenient",
        content: Vec<Part> = "list",
        actions: Vec<Action> = "list",
    }
    /// A part of a step's content or of an action's output.
    Part {
        text: Option<String> = "lenient",
        modified_fields: Map<String, Value> = "lenient",
    }
    Action {
        action_id: Option<String> = "lenient",
        name: Option<String> = "lenient",
        arguments: Option<Map<String, Value>> = "lenient",
        errored: Option<bool> = "lenient",
        error: Option<ToolError> = "object",
        task_id: Option<String> = "lenient",
        task_detached: Option<bool> = "lenient",
        output: Vec<Part> = "list",
        canonical: Option<Canonical> = "object",
        modified_fields: Map<String, Value> = "lenient",
        extensions: Map<String, Value> = "lenient",
    }
    ToolError {
        code: Option<String> = "lenient",
        message: Option<String> = "lenient",
    }
    /// What an action means, whatever the tool is called.
    Canonical {
        shell_command: Option<ShellCommand> = "object",
        file_write: Option<FilePath> = "object",
        file_move: Option<FileMove> = "object",
        file_delete: Option<FilePath> = "object",
        mcp: Option<Mcp> = "object",
        multi: Option<Multi> = "object",
    }
    ShellCommand {
        command: Option<String> = "lenient",
        exit_code: Option<i64> = "integer",
    }
    FilePath {
        path: Option<String> = "lenient",
        operation: Option<String> = "lenient",
    }
    FileMove {
        source: Option<String> = "lenient",
        destination: Option<String> = "lenient",
    }
    Mcp {
        server_name: Option<String> = "lenient",
        tool_name: Option<String> = "lenient",
    }
    Multi {
        actions: Vec<Canonical> = "list",
    }
}
