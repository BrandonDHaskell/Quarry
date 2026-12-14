//! The record: the event log every run writes, the files exported for the
//! maintainer, the build's commit and release, and the cleaning that makes
//! untrusted text safe to print.

#![forbid(unsafe_code)]

pub mod events;
pub mod record;
pub mod screen;
