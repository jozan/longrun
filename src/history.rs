//! The history file (plan 4.8): the last 10 runs of each kind.

use serde::{Deserialize, Serialize};

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// It ended by itself. `code` holds its exit code when known.
    Exit,
    /// The wrapper cut it off at its limit. `secs` is the limit.
    CutOff,
    /// It was stopped from outside (task stopped, Ctrl-C).
    Stopped,
    /// Claude moved it to the background at the Bash timeout.
    TimeoutPassed,
}

/// One run of a kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start: String,
    pub secs: u64,
    pub end: End,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
}
