//! longrun learns which commands run long. It runs them in the background,
//! with a learned time limit and keep-awake. See `README.md`.

pub mod key;
pub mod project;
mod shell;
#[cfg(test)]
mod testdir;
