//! Judging a diff. The final check applies it to a fresh copy of the task's
//! source, adds the hidden test, builds from scratch and runs every test;
//! the cheating scan reads it for weakened or skipped tests. Nothing here
//! depends on the agent that wrote the diff.

#![forbid(unsafe_code)]

pub mod admission;
pub mod answer_key;
pub mod claims;
pub mod gaming;
pub mod measure;
pub mod results;
pub mod scope;
pub mod testing;
pub mod verify;

pub use verify::Verdict;
