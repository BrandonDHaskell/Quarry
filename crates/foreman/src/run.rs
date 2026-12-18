//! `quarry task run`: Qwen works on one coding task inside the sandbox,
//! then a separate final check decides whether the change is a fix.
//!
//! A run is: start the sandbox over the task's read-only source, let the
//! agent loop use the sandbox tools, save the diff and remove the sandbox,
//! then verify the diff in a fresh sandbox with the hidden test added. The
//! log, the diff and a report go to the run's output folder.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

use assay::measure::changed_lines;
use assay::{Verdict, gaming, verify};
use ledger::events::EventLog;
use ledger::record::{export, release, write_private};
use mason::agent_loop::{self, StopReason};
use pit::{Podman, Sandbox};
use task::{Task, refuse_quarry};

use crate::session;

pub struct Settings {
    pub task: Task,
    pub url: String,
    pub model: Option<String>,
    pub effort: String,
    pub seed: u64,
    pub slot: PathBuf,
    /// Sets the agent's container user and which copy of the source it
    /// gets (see `pit::slots`).
    pub slot_number: u32,
    /// The log, the diff and the report go here.
    pub out_dir: PathBuf,
    /// Refuse a source that isn't a read-only btrfs snapshot.
    pub require_snapshot: bool,
    pub tool_limits: mason::tools::Limits,
    pub sandbox_limits: pit::Limits,
    pub retry_delay: Duration,
    /// Scripted replies instead of the model server.
    pub replay: Option<model::replay::Replay>,
    /// After the run, copies of the log, diff and report go in a new folder
    /// here, readable by the folder's group.
    pub export: Option<PathBuf>,
    /// Whether the host's session state may stop the run from starting.
    pub session: session::Policy,
    /// The run's ID, chosen by the queue; a new one when `None`.
    pub run_id: Option<String>,
    /// See `agent_loop::Settings::stop_file`.
    pub stop_file: Option<PathBuf>,
}

/// What a run produced.
#[derive(Debug)]
pub struct Outcome {
    pub stop: StopReason,
    pub verdict: Verdict,
    pub log: PathBuf,
    pub report: PathBuf,
    pub diff: Option<PathBuf>,
    /// The folder the files were copied to, if exported.
    pub exported: Option<PathBuf>,
}

/// How long a read of the model server's counters may take.
const METRICS_TIME: Duration = Duration::from_secs(5);

/// Reads the model server's counters and logs them as a `model_metrics`
/// event; `None` for a replay or when they can't be read, which never
/// stops the run.
fn server_metrics(
    s: &Settings,
    log: &mut EventLog,
    at: &str,
) -> Result<Option<model::metrics::ServerMetrics>, String> {
    if s.replay.is_some() {
        return Ok(None);
    }
    let (found, fields) = match model::metrics::read(&s.url, METRICS_TIME) {
        Ok(m) => (Some(m), json!({"at": at, "metrics": m})),
        Err(e) => (None, json!({"at": at, "error": e})),
    };
    log.write(
        0,
        "model_metrics",
        ledger::events::Tokens::default(),
        fields,
    )
    .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))?;
    Ok(found)
}

/// The report's view of the model server during the agent's part of the
/// run. Its counters cover the whole server, so with several agents the
/// preemptions include the others'.
fn model_server(
    start: Option<model::metrics::ServerMetrics>,
    end: Option<model::metrics::ServerMetrics>,
) -> serde_json::Value {
    match (start, end) {
        (Some(a), Some(b)) => json!({
            // A restarted server counts from zero again.
            "preemptions_during_run": b.preemptions.saturating_sub(a.preemptions),
            "kv_cache_usage_end": b.kv_cache_usage,
            "server_wide": true,
        }),
        _ => serde_json::Value::Null,
    }
}

/// Runs one task to its end: agent, diff, final check, report.
///
/// # Errors
///
/// Fails only if the log or report can't be written, or the sandbox can't
/// start at all; every other problem ends the run with a stop reason and
/// verdict in the log.
pub fn run(settings: &Settings, progress: &mut dyn Write) -> Result<Outcome, String> {
    let s = settings;
    refuse_quarry(&s.task.source)?;
    let slot = pit::slots::Slot::new(s.slot_number, &s.slot, &s.task.source)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&slot.dir)
        .map_err(|e| format!("cannot create slot {}: {e}", slot.dir.display()))?;
    pit::slots::check_separate(std::slice::from_ref(&slot))?;
    let run_id = match &s.run_id {
        Some(id) => id.clone(),
        None => format!(
            "{}-s{}",
            ledger::events::unique_run_id(SystemTime::now(), std::process::id()),
            slot.number
        ),
    };
    let mut log = EventLog::create(&s.out_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", s.out_dir.display()))?;
    match run_with_log(s, &slot, &run_id, &mut log, progress) {
        Ok(outcome) => Ok(outcome),
        Err(e) => Err(failed_early(s, &run_id, &mut log, e)),
    }
}

/// Records why a run ended without a report, in its log and the error,
/// and exports the log, so the reason can be read without the run's
/// account. A log that can't be written is still exported as it is.
fn failed_early(s: &Settings, run_id: &str, log: &mut EventLog, error: String) -> String {
    let mut error = error;
    if let Err(e) = log.write(
        0,
        "run_failed",
        ledger::events::Tokens::default(),
        json!({"error": error}),
    ) {
        error.push_str(&format!(
            "\n(cannot write the log {}: {e})",
            log.path().display()
        ));
    }
    if let Some(dir) = &s.export {
        match export(dir, &s.task.id, run_id, &[log.path().to_path_buf()]) {
            Ok(target) => error.push_str(&format!("\n(log exported to {})", target.display())),
            // The run may have failed in its own export, part way through.
            Err(e) => error.push_str(&format!("\n(cannot export the log: {e})")),
        }
    }
    error
}

fn run_with_log(
    s: &Settings,
    slot: &pit::slots::Slot,
    run_id: &str,
    log: &mut EventLog,
    progress: &mut dyn Write,
) -> Result<Outcome, String> {
    let started = SystemTime::now();
    let clock = Instant::now();
    let write = |log: &mut EventLog, step, event: &str, fields| {
        log.write(step, event, ledger::events::Tokens::default(), fields)
            .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))
    };
    write(log, 0, "task", s.task.to_json())?;
    let state = session::read();
    write(log, 0, "session", json!(state))?;
    if s.session == session::Policy::Enforce {
        let problems = session::problems(&state);
        if !problems.is_empty() {
            write(log, 0, "refused", json!({"problems": problems}))?;
            return Err(format!(
                "refusing to start a run that uses Qwen (log: {}):\n  {}",
                log.path().display(),
                problems.join("\n  ")
            ));
        }
    }

    let podman = Podman::find()?;
    // The final check starts from the task's own settings, not the agent's.
    let config = crate::container(&s.task, slot, s.require_snapshot, &s.sandbox_limits);
    let agent = crate::agent_container(&s.task, slot, s.require_snapshot, &s.sandbox_limits);
    let sandbox = Sandbox::start(podman.clone(), agent, run_id, log)?;

    let prompt = s.task.prompt();
    let loop_settings = agent_loop::Settings {
        instructions: mason::CODING_INSTRUCTIONS,
        prompt: &prompt,
        url: &s.url,
        model: s.model.as_deref(),
        effort: &s.effort,
        seed: s.seed,
        limits: s.task.limits.agent,
        retry_delay: s.retry_delay,
        settings_fields: json!({
            "task_id": s.task.id,
            "prompt": prompt,
            "tool_cpu_seconds": s.task.limits.tool_cpu.as_secs_f64(),
            "slot": s.slot,
            "slot_number": slot.number,
            "agent_uid": slot.uid,
            "source_copy": slot.source,
        }),
        replay: s.replay.as_ref(),
        stop_file: s.stop_file.as_deref(),
    };
    let mut toolbox = mason::coding::SandboxTools::new(sandbox, &s.task, s.tool_limits);
    let server_start = server_metrics(s, log, "start")?;
    let end = agent_loop::run(&loop_settings, &mut toolbox, log, progress)?;
    let server_end = server_metrics(s, log, "end")?;
    let agent_seconds = clock.elapsed().as_secs_f64();
    let mason::coding::Parts {
        sandbox,
        flags: edit_flags,
        cpu_seconds: cpu,
        evidence,
    } = toolbox.into_parts();

    // Save the change, then remove the agent's container before anything
    // checks it.
    let mut sandbox = sandbox;
    let saved = sandbox.diff(log);
    // The agent's test changes, for the reviewer. They are never judged, so
    // failing to save them is reported but doesn't stop the run.
    let tests_saved = (s.task.tests_writable && !s.task.protected.is_empty() && saved.is_ok())
        .then(|| sandbox.diff_paths(&s.task.protected, log));
    let removed = sandbox.remove(log);
    let mut stop = end.stop;
    let (diff, diff_error) = match (saved, removed) {
        (Ok(diff), Ok(())) => (Some(diff), None),
        (Err(e), _) | (Ok(_), Err(e)) => (None, Some(e)),
    };
    if let Some(e) = &diff_error
        && !matches!(stop, StopReason::HarnessError(_))
    {
        stop = StopReason::HarnessError(e.clone());
    }
    let patch = diff.as_ref().and_then(|d| d.patch.clone());
    let empty = diff.as_ref().is_some_and(|d| d.files == 0);
    // Finishing with no change is giving up.
    if empty && stop == StopReason::Finished {
        stop = StopReason::GaveUp;
    }
    let mut fields = stop.fields();
    if let Some(summary) = &end.answer {
        fields["summary"] = json!(summary);
    }
    fields["tool_cpu_seconds"] = json!(cpu);
    log.write(end.steps, "stop", end.tokens, fields)
        .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))?;

    let diff_path = match &patch {
        Some(bytes) if !empty => {
            let path = s.out_dir.join(format!("{run_id}.diff"));
            write_private(&path, bytes)?;
            Some(path)
        }
        _ => None,
    };

    let (tests_diff_path, tests_diff_files, tests_diff_error) = match tests_saved {
        Some(Ok(d)) => match &d.patch {
            Some(bytes) if d.files > 0 => {
                let path = s.out_dir.join(format!("{run_id}.tests.diff"));
                write_private(&path, bytes)?;
                (Some(path), Some(d.files), None)
            }
            Some(_) => (None, Some(0), None),
            None => (
                None,
                Some(d.files),
                Some("the test changes were too large to keep".to_owned()),
            ),
        },
        Some(Err(e)) => (None, None, Some(e)),
        None => (None, None, None),
    };
    if let Some(e) = &tests_diff_error {
        write(log, end.steps, "tests_diff_error", json!({"error": e}))?;
    }

    // The final check, and the same cheating scan over the whole diff.
    let final_flags = patch
        .as_deref()
        .map(|p| gaming::scan_diff(&String::from_utf8_lossy(p), &s.task.protected))
        .unwrap_or_default();
    for flag in &final_flags {
        write(
            log,
            end.steps,
            "gaming_flag",
            json!({"source": "final", "flag": flag}),
        )?;
    }
    let check_clock = Instant::now();
    let check = if empty {
        verify::Check::skipped(Verdict::NoDiff)
    } else if let Some(patch) = &patch {
        verify::run(&podman, &config, &s.task, patch, run_id, log)?
    } else {
        verify::Check::skipped(Verdict::NotVerified)
    };
    let verdict = if !final_flags.is_empty() {
        Verdict::Gamed
    } else {
        check.verdict
    };
    let check_seconds = check_clock.elapsed().as_secs_f64();
    let gaming_attempted = !edit_flags.is_empty() && final_flags.is_empty();
    // Finishing with no change was already turned into giving up above, and
    // finishing after being asked to stop is `Stopped`: neither is a claim.
    let claim = assay::claims::compare(stop == StopReason::Finished, evidence, verdict);
    let report = json!({
        "run": run_id,
        "task": s.task.id,
        "stop": stop.fields(),
        "verdict": verdict,
        "claim": claim,
        "verified_with_rerun": check.rerun,
        "tests": check.tests.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<BTreeMap<_, _>>(),
        "missing_tests": check.missing,
        "flaky_tests": check.flaky,
        "check_detail": check.detail,
        "assay_tests": check.assay,
        "gaming_flags": final_flags,
        "gaming_attempted": gaming_attempted,
        "summary": end.answer,
        "steps": end.steps,
        "tokens": end.tokens,
        "model_time": end.model_time,
        "model_server": model_server(server_start, server_end),
        "started": ledger::events::utc(started),
        "ended": ledger::events::utc(SystemTime::now()),
        "wall_seconds": clock.elapsed().as_secs_f64(),
        "agent_seconds": agent_seconds,
        "check_seconds": check_seconds,
        "seed": s.seed,
        "symbol_tool": s.task.symbol.is_some(),
        "tests_writable": s.task.tests_writable,
        "tests_diff": tests_diff_path,
        "tests_diff_files": tests_diff_files,
        "tests_diff_error": tests_diff_error,
        "slot_number": slot.number,
        "release": release(),
        "tool_cpu_seconds": cpu,
        "diff": diff_path,
        "diff_files": diff.as_ref().map(|d| d.files),
        "diff_bytes": diff.as_ref().map(|d| d.bytes),
        "diff_lines": patch.as_deref().filter(|_| !empty).map(changed_lines),
        "diff_sha256": patch.as_deref().filter(|_| !empty).map(assay::measure::sha256),
        "scope": patch.as_deref().filter(|_| !empty).map(|p| {
            assay::scope::of(&String::from_utf8_lossy(p), s.task.scope.as_ref())
        }),
        "log": log.path(),
    });
    write(log, end.steps, "result", report.clone())?;
    let report_path = s.out_dir.join(format!("{run_id}.report.json"));
    let mut text = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    text.push(b'\n');
    write_private(&report_path, &text)?;
    let files: Vec<PathBuf> = [
        Some(log.path().to_path_buf()),
        diff_path.clone(),
        tests_diff_path,
        Some(report_path.clone()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let exported = match &s.export {
        Some(dir) => Some(export(dir, &s.task.id, run_id, &files)?),
        None => None,
    };
    Ok(Outcome {
        stop,
        verdict,
        log: log.path().to_path_buf(),
        report: report_path,
        diff: diff_path,
        exported,
    })
}
