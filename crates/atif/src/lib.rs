//! Agent runs as [ATIF 2](https://github.com/harbor-framework/atif) events logs.

mod cut;
mod files;
mod lines;
mod mask;
mod own;
mod read;
mod record;
mod run;
mod time;
mod write;

pub use cut::{Kept, left_out, mask_and_cut};
#[cfg(unix)]
pub use files::check_folder;
pub use files::{FLAGS_FILE, LOG_FILE, create_file, create_folder, open_plain};
pub use lines::{Line, Lines};
pub use mask::names_a_secret;
pub use own::{COST_COVERS, NAMESPACE, OwnFields};
pub use read::{
    Entry, MAX_LINE_BYTES, MAX_LINE_VALUES, MAX_MULTI_DEPTH, ReadError, Reader, has_more_values,
};
pub use record::{
    Action, Agent, Canonical, Environment, Event, FileMove, FilePath, FinalMetrics, Mcp, Meta,
    Model, Multi, Part, ShellCommand, Step, ToolError, Trajectory,
};
pub use run::{About, End, Outcome};
pub use time::{canonical_time, time_from_millis};
pub use write::Writer;
