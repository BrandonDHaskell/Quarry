//! Running work: one task, a recheck of waiting diffs, or the queue of
//! tasks across slots. The foreman starts the sandbox, hands it to the
//! agent, calls the final check and writes the report. It decides what
//! runs and enforces the rules; it never writes code or judges a result.

#![forbid(unsafe_code)]

pub mod queue;
pub mod recheck;
pub mod run;
#[cfg(test)]
mod scripted;
pub mod session;
pub mod task_cli;

pub use run::{Outcome, Settings, run};
