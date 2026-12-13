//! `harness task run`: options and the summary printed at the end.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use super::{Settings, Task, Verdict};
use crate::screen;

pub const USAGE: &str = "\
task options:
  harness task run --task FILE [options]
    --out DIR         folder for the log, diff and report
                      (default: $XDG_STATE_HOME/quarry/tasks)
    --slot DIR        folder for the run's lock and writable layer
                      (default: $XDG_STATE_HOME/quarry/slots/N)
    --slot-number N   0 to 3 (default 0): the agent runs as container user
                      10001 + N, on the source copy SOURCE-u<user> when N > 0
    --plain-source    allow a source that isn't a read-only btrfs snapshot
    --export DIR      also copy the log, diff and report to DIR/TASK/RUN,
                      readable by DIR's group
    --replay FILE     scripted replies instead of a model (checks only)
    --run-id ID       the run's ID (default: a new one); letters, digits, -_.
    --stop-file FILE  when FILE appears, ask the agent to stop and report
    --max-minutes N   the agent's time limit, replacing the task's
  A run that uses the model refuses to start while graphical.target is
  active or an account other than the harness's own has lingering on.
    --url URL, --model ID, --effort LEVEL, --seed N   as for agent
  Prints one line per tool call, then the stop reason, verdict and report.
  Exits with 0 when the run completed, whatever the verdict.";

/// Reads `harness task` options. Returns `None` when help was requested.
///
/// # Errors
///
/// Returns a message for a bad option or task file.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Settings>, String> {
    match args.next().as_deref() {
        Some("run") => {}
        Some("-h" | "--help") | None => return Ok(None),
        Some(other) => return Err(format!("unknown task command: {other}\n\n{USAGE}")),
    }
    let mut task = None;
    let mut out = None;
    let mut slot = None;
    let mut slot_number = 0;
    let mut plain = false;
    let mut url =
        std::env::var("QUARRY_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_owned());
    let mut model = None;
    let mut effort = "high".to_owned();
    let mut seed = None;
    let mut export = None;
    let mut replay = None;
    let mut run_id = None;
    let mut stop_file = None;
    let mut max_minutes: Option<u64> = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--task" => task = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--slot-number" => {
                let text = value()?;
                slot_number = text
                    .parse()
                    .map_err(|_| format!("--slot-number needs 0 to 3, not {text:?}"))?;
                crate::sandbox::slots::uid(slot_number)?;
            }
            "--plain-source" => plain = true,
            "--export" => export = Some(PathBuf::from(value()?)),
            "--replay" => replay = Some(crate::replay::Replay::load(&PathBuf::from(value()?))?),
            "--run-id" => {
                let id = value()?;
                if id.is_empty()
                    || id.len() > 100
                    || !id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    || id.starts_with(['-', '.'])
                {
                    return Err(format!("bad --run-id: {id:?}"));
                }
                run_id = Some(id);
            }
            "--stop-file" => stop_file = Some(PathBuf::from(value()?)),
            "--max-minutes" => {
                let text = value()?;
                max_minutes = Some(
                    text.parse()
                        .ok()
                        .filter(|n| (1..=24 * 60).contains(n))
                        .ok_or(format!("--max-minutes needs 1 to 1440, not {text:?}"))?,
                );
            }
            "--url" => url = value()?,
            "--model" => model = Some(value()?),
            "--effort" => effort = crate::chat::parse_effort(&value()?)?,
            "--seed" => {
                let text = value()?;
                seed = Some(
                    text.parse()
                        .map_err(|_| format!("--seed needs a whole number, not {text:?}"))?,
                );
            }
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let mut task = Task::load(&task.ok_or("--task FILE is required")?)?;
    if let Some(minutes) = max_minutes {
        task.limits.agent.max_time = Duration::from_secs(minutes * 60);
    }
    let state = crate::sandbox::cli::state_dir()?;
    Ok(Some(Settings {
        task,
        url,
        model,
        effort,
        seed: seed.unwrap_or_else(default_seed),
        slot: slot.unwrap_or_else(|| state.join(format!("slots/{slot_number}"))),
        slot_number,
        out_dir: out.unwrap_or_else(|| state.join("tasks")),
        require_snapshot: !plain,
        tool_limits: crate::tools::Limits::default(),
        sandbox_limits: crate::sandbox::Limits::default(),
        retry_delay: Duration::from_secs(1),
        // Scripted replies are fixed, so only a run that uses Qwen is held
        // to the session rules.
        session: if replay.is_some() {
            super::session::Policy::RecordOnly
        } else {
            super::session::Policy::Enforce
        },
        replay,
        export,
        run_id,
        stop_file,
    }))
}

fn default_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (u64::from(nanos) << 20) ^ u64::from(std::process::id())
}

pub fn run(settings: &Settings) -> ExitCode {
    let outcome = match super::run(settings, &mut std::io::stderr()) {
        Ok(outcome) => outcome,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let stop = outcome.stop.fields();
    eprintln!("stop: {}", screen::clean(&stop.to_string()));
    eprintln!(
        "verdict: {}",
        serde_json::to_value(outcome.verdict).map_or_else(|_| "?".to_owned(), |v| v.to_string())
    );
    if let Some(diff) = &outcome.diff {
        eprintln!("diff: {}", diff.display());
    }
    eprintln!("report: {}", outcome.report.display());
    eprintln!("log: {}", outcome.log.display());
    if let Some(dir) = &outcome.exported {
        eprintln!("exported: {}", dir.display());
    }
    if outcome.verdict == Verdict::VerifiedSuccess {
        eprintln!("The diff passed the final check. Read it before using it anywhere.");
    }
    ExitCode::SUCCESS
}
