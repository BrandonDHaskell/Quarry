//! Running work: one task, a recheck of waiting diffs, or the queue of
//! tasks across slots. The foreman starts the sandbox, hands it to the
//! agent, calls the final check and writes the report. It decides what
//! runs and enforces the rules; it never writes code or judges a result.

#![forbid(unsafe_code)]

pub mod admit;
mod fix;
pub mod index;
pub mod queue;
pub mod recheck;
pub mod run;
#[cfg(test)]
mod scripted;
pub mod session;
pub mod task_cli;

pub use run::{Outcome, Settings, run};

/// The agent's container for `task` in `slot`.
fn container(
    task: &task::Task,
    slot: &pit::slots::Slot,
    require_snapshot: bool,
    limits: &pit::Limits,
) -> pit::Config {
    let mut config = pit::Config::new(&task.image, &slot.source, &slot.dir);
    config.uid = slot.uid;
    config.protected = task
        .protected
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    config.require_snapshot = require_snapshot;
    config.limits = limits.clone();
    // Leaving out every `build` folder suits CMake. LibreOffice has source
    // in folders of that name, where a change must not go unseen.
    if matches!(task.tests, task::Tests::Gbuild { .. }) {
        config.exclude.clear();
    }
    config.exclude.extend(task.build_output.iter().cloned());
    config
}

/// The agent's container for a run. When the task lets the agent write its
/// tests, the protected paths are writable and left out of the diff that is
/// judged; [`pit::Sandbox::diff_paths`] saves them apart.
fn agent_container(
    task: &task::Task,
    slot: &pit::slots::Slot,
    require_snapshot: bool,
    limits: &pit::Limits,
) -> pit::Config {
    let mut config = container(task, slot, require_snapshot, limits);
    if task.tests_writable {
        config.protected.clear();
        for path in &task.protected {
            config.exclude.push(path.clone());
            config.exclude.push(format!("{path}/**"));
        }
    }
    config
}

/// The sandbox's limits, with what the task asks for in their place.
fn sandbox_limits(wanted: &task::Resources) -> pit::Limits {
    let defaults = pit::Limits::default();
    pit::Limits {
        memory: wanted.memory.unwrap_or(defaults.memory),
        cpus: wanted.cpus.unwrap_or(defaults.cpus),
        build_time: wanted.build_time.unwrap_or(defaults.build_time),
        ..defaults
    }
}
