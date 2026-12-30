//! Agent runs as [ATIF 2](https://github.com/harbor-framework/atif) events logs.

mod lines;
mod read;
mod record;

pub use lines::{Line, Lines};
pub use read::{Entry, MAX_LINE_BYTES, MAX_LINE_VALUES, ReadError, Reader};
pub use record::{
    Action, Agent, Canonical, Environment, Event, FileMove, FilePath, FinalMetrics, Mcp, Meta,
    Model, Multi, Part, ShellCommand, Step, ToolError, Trajectory,
};
