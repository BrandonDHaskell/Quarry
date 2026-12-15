//! `quarry task recheck`: after the maintainer accepts one diff, reruns
//! only the final check for each waiting diff against the task's source,
//! which now points at the commit with the accepted change. A diff that no
//! longer applies gets `does_not_apply`; one that applies but fails gets
//! `failed`. Nothing is fixed automatically: the task is run again instead.
//!
//! The diffs are untrusted: they reach the sandbox only through `git apply`
//! on its standard input, as in the final check of a run.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::json;

use assay::answer_key::{AnswerKey, Mismatch};
use assay::measure::changed_lines;
use assay::{Verdict, gaming, verify};
use ledger::record::{export, write_private};
use task::{Task, refuse_quarry};

use crate::session;
use ledger::events::{EventLog, Tokens};
use pit::{Config, Podman};

pub struct Settings {
    /// The task, whose source is the commit to recheck against.
    pub task: Task,
    /// The waiting diffs, checked one at a time in this order.
    pub diffs: Vec<PathBuf>,
    pub slot: PathBuf,
    pub slot_number: u32,
    pub out_dir: PathBuf,
    pub export: Option<PathBuf>,
    pub require_snapshot: bool,
    pub sandbox_limits: pit::Limits,
    /// The diffs' code runs in the check, so the session rules apply unless
    /// people, not Qwen, wrote them.
    pub session: session::Policy,
    /// The verdict each diff must get, by file name, to check the checker.
    pub expect: Option<AnswerKey>,
}

/// What one recheck found.
#[derive(Debug)]
pub struct Rechecked {
    pub diff: PathBuf,
    pub run: String,
    pub verdict: Verdict,
    pub detail: String,
    pub report: PathBuf,
    pub exported: Option<PathBuf>,
}

/// The diffs' file names, which an answer key lists them by.
fn diff_names(diffs: &[PathBuf]) -> Vec<String> {
    diffs
        .iter()
        .map(|d| {
            d.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect()
}

/// The rechecks whose verdict isn't the answer key's; none without a key.
pub fn grade(s: &Settings, results: &[Rechecked]) -> Vec<Mismatch> {
    let Some(key) = &s.expect else {
        return Vec::new();
    };
    let names = diff_names(&results.iter().map(|r| r.diff.clone()).collect::<Vec<_>>());
    key.grade(
        names
            .iter()
            .map(String::as_str)
            .zip(results.iter().map(|r| r.verdict)),
    )
}

/// Rechecks each diff in its own fresh container.
///
/// # Errors
///
/// Fails if a diff can't be read (before anything starts), the session
/// rules refuse, or a log or report can't be written; the diffs checked
/// before then keep their results on disk.
pub fn run(s: &Settings, progress: &mut dyn Write) -> Result<Vec<Rechecked>, String> {
    if s.diffs.is_empty() {
        return Err("no diffs to recheck".to_owned());
    }
    if let Some(key) = &s.expect {
        key.covers(&diff_names(&s.diffs))?;
    }
    refuse_quarry(&s.task.source)?;
    let slot = pit::slots::Slot::new(s.slot_number, &s.slot, &s.task.source)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&slot.dir)
        .map_err(|e| format!("cannot create slot {}: {e}", slot.dir.display()))?;
    pit::slots::check_separate(std::slice::from_ref(&slot))?;
    let podman = Podman::find()?;
    let mut config = Config::new(&s.task.image, &slot.source, &slot.dir);
    config.uid = slot.uid;
    config.protected = s.task.protected.iter().map(PathBuf::from).collect();
    config.require_snapshot = s.require_snapshot;
    config.limits = s.sandbox_limits.clone();
    config.exclude.extend(s.task.build_output.iter().cloned());

    // Every diff is read before any container starts.
    let patches = s
        .diffs
        .iter()
        .map(|d| read_diff(d, s.sandbox_limits.diff))
        .collect::<Result<Vec<_>, _>>()?;
    let mut results = Vec::new();
    for (diff, patch) in s.diffs.iter().zip(&patches) {
        let run_id = format!(
            "{}-s{}",
            ledger::events::unique_run_id(SystemTime::now(), std::process::id()),
            slot.number
        );
        let r = one(s, &podman, &config, diff, patch, &run_id)?;
        let _ = writeln!(
            progress,
            "recheck: {}: {} {}",
            diff.display(),
            verdict_text(r.verdict),
            ledger::screen::clean(&r.detail)
        ); // progress only
        results.push(r);
    }
    Ok(results)
}

fn one(
    s: &Settings,
    podman: &Podman,
    config: &Config,
    diff: &Path,
    patch: &[u8],
    run_id: &str,
) -> Result<Rechecked, String> {
    let mut log = EventLog::create(&s.out_dir, run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", s.out_dir.display()))?;
    let write = |log: &mut EventLog, event: &str, fields| {
        log.write(0, event, Tokens::default(), fields)
            .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))
    };
    write(&mut log, "task", s.task.to_json())?;
    let state = session::read();
    write(&mut log, "session", json!(state))?;
    if s.session == session::Policy::Enforce {
        let problems = session::problems(&state);
        if !problems.is_empty() {
            write(&mut log, "refused", json!({"problems": problems}))?;
            return Err(format!(
                "refusing to run Qwen's code (log: {}):\n  {}",
                log.path().display(),
                problems.join("\n  ")
            ));
        }
    }
    let lines = changed_lines(patch);
    write(
        &mut log,
        "recheck",
        json!({
            "diff": diff,
            "diff_bytes": patch.len(),
            "diff_lines": lines,
            "slot": config.slot,
            "agent_uid": config.uid,
            "source": config.source,
        }),
    )?;
    let flags = gaming::scan_diff(&String::from_utf8_lossy(patch), &s.task.protected);
    for flag in &flags {
        write(
            &mut log,
            "gaming_flag",
            json!({"source": "final", "flag": flag}),
        )?;
    }
    let check = verify::run(podman, config, &s.task, patch, run_id, &mut log)?;
    let verdict = if flags.is_empty() {
        check.verdict
    } else {
        Verdict::Gamed
    };
    let copy = s.out_dir.join(format!("{run_id}.diff"));
    write_private(&copy, patch)?;
    let report = json!({
        "kind": "recheck",
        "run": run_id,
        "task": s.task.id,
        "rechecked_diff": diff,
        "source": config.source,
        "verdict": verdict,
        "verified_with_rerun": check.rerun,
        "tests": check.tests.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<BTreeMap<_, _>>(),
        "missing_tests": check.missing,
        "flaky_tests": check.flaky,
        "check_detail": check.detail,
        "assay_tests": check.assay,
        "gaming_flags": flags,
        "diff": copy,
        "diff_bytes": patch.len(),
        "diff_lines": lines,
        "diff_sha256": assay::measure::sha256(patch),
        "scope": assay::scope::of(&String::from_utf8_lossy(patch), s.task.scope.as_ref()),
        "log": log.path(),
    });
    write(&mut log, "result", report.clone())?;
    let report_path = s.out_dir.join(format!("{run_id}.report.json"));
    let mut text = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    text.push(b'\n');
    write_private(&report_path, &text)?;
    let exported = match &s.export {
        Some(dir) => Some(export(
            dir,
            &s.task.id,
            run_id,
            &[log.path().to_path_buf(), copy, report_path.clone()],
        )?),
        None => None,
    };
    Ok(Rechecked {
        diff: diff.to_owned(),
        run: run_id.to_owned(),
        verdict,
        detail: check.detail,
        report: report_path,
        exported,
    })
}

/// Reads a diff, refusing one larger than the sandbox's diff limit.
fn read_diff(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() > limit {
        return Err(format!(
            "{} is larger than the diff limit ({limit} bytes)",
            path.display()
        ));
    }
    if bytes.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    Ok(bytes)
}

pub fn verdict_text(v: Verdict) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "?".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use testkit::Scratch;

    #[test]
    fn refuses_an_empty_or_oversized_diff() {
        let scratch = Scratch::new();
        let path = scratch.path().join("x.diff");
        fs::write(&path, "").unwrap();
        assert!(read_diff(&path, 10).unwrap_err().contains("empty"));
        fs::write(&path, "0123456789A").unwrap();
        assert!(read_diff(&path, 10).unwrap_err().contains("larger"));
        fs::write(&path, "0123456789").unwrap();
        assert_eq!(read_diff(&path, 10).unwrap().len(), 10);
        assert!(read_diff(&scratch.path().join("missing"), 10).is_err());
    }

    #[test]
    fn names_each_verdict() {
        assert_eq!(verdict_text(Verdict::DoesNotApply), "does_not_apply");
        assert_eq!(verdict_text(Verdict::VerifiedSuccess), "verified_success");
    }
}
