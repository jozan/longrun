//! longrun learns which commands run long. It runs them in the background,
//! with a learned time limit and keep-awake. See `README.md`.

pub mod battery;
pub mod history;
pub mod hook;
pub mod key;
pub mod list;
pub mod note;
pub mod project;
pub mod rules;
mod shell;
mod sys;
#[cfg(test)]
mod testdir;
pub mod time;
pub mod wrapper;
