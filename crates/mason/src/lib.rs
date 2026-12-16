//! The agent: the loop that asks the model, runs the tools it calls and
//! stops at a limit; the read-only tools of `quarry agent`; the coding tools
//! of a task run, which act only inside the sandbox; and the prompts.

#![forbid(unsafe_code)]

pub mod agent;
pub mod agent_loop;
pub mod coding;
mod edit;
pub mod lsp;
mod stuck;
pub mod symbol;
pub mod tools;

/// The instructions to Qwen for a coding task.
pub const CODING_INSTRUCTIONS: &str = include_str!("../prompts/coding-agent.md");
