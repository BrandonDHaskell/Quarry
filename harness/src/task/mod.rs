//! `harness task`: Qwen works on one coding task inside the sandbox, then a
//! separate final check decides whether the change is a fix.
//!
//! A run is: start the sandbox over the task's read-only source, let the
//! agent loop use the sandbox tools, save the diff and remove the sandbox,
//! then verify the diff in a fresh sandbox with the hidden test added. The
//! log, the diff and a report go to the run's output folder.

pub mod cli;
mod edit;
mod gaming;
pub mod recheck;
mod results;
#[cfg(test)]
mod scripted;
pub mod session;
mod stuck;
mod tools;
mod verify;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent_loop::{self, StopReason};
use crate::events::EventLog;
use crate::sandbox::{self, Config, Podman, Sandbox};

pub use verify::Verdict;

/// The instructions to Qwen for a coding task.
pub const INSTRUCTIONS: &str = include_str!("../../prompts/coding-agent.md");

/// Largest hidden test file accepted, and most files.
const MAX_HIDDEN_FILE: u64 = 1024 * 1024;
const MAX_HIDDEN_FILES: usize = 100;

/// A task file, as written. [`Task::load`] checks it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFile {
    id: String,
    source: PathBuf,
    image: String,
    statement: String,
    build: Vec<Vec<String>>,
    test_dir: String,
    expected_tests: Vec<String>,
    #[serde(default)]
    protected: Vec<String>,
    #[serde(default)]
    limits: LimitOverrides,
    hidden: Option<HiddenFile>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitOverrides {
    max_requests: Option<u32>,
    max_tokens: Option<u64>,
    max_minutes: Option<u64>,
    cpu_minutes: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HiddenFile {
    dir: PathBuf,
    install_at: String,
    register: Option<Register>,
    tests: Vec<String>,
}

/// A line appended to a file to make the build see the hidden test.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub file: String,
    pub line: String,
}

/// A checked task. Qwen sees only the statement and the visible parts.
#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub source: PathBuf,
    pub image: String,
    pub statement: String,
    pub build: Vec<Vec<String>>,
    pub test_dir: String,
    pub expected_tests: Vec<String>,
    pub protected: Vec<String>,
    pub limits: Limits,
    pub hidden: Option<Hidden>,
}

#[derive(Debug, Clone)]
pub struct Hidden {
    /// Where the files came from, for the log.
    pub dir: PathBuf,
    /// The files, read when the task was loaded: name and contents.
    pub files: Vec<(String, Vec<u8>)>,
    pub install_at: String,
    pub register: Option<Register>,
    pub tests: Vec<String>,
}

/// A run's limits, on top of the sandbox's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub agent: agent_loop::Limits,
    /// CPU time all the agent's commands together may use.
    pub tool_cpu: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            agent: agent_loop::Limits {
                max_requests: 100,
                max_tokens: 2_000_000,
                max_time: Duration::from_secs(60 * 60),
                ..agent_loop::Limits::default()
            },
            tool_cpu: Duration::from_secs(80 * 60),
        }
    }
}

impl Task {
    /// Reads and checks a task file, and reads its hidden test files.
    ///
    /// # Errors
    ///
    /// Returns a message for anything missing, unsafe or malformed.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read task file {}: {e}", path.display()))?;
        let file: TaskFile = serde_json::from_str(&text)
            .map_err(|e| format!("task file {}: {e}", path.display()))?;
        Self::check(file)
    }

    fn check(f: TaskFile) -> Result<Self, String> {
        if f.id.is_empty()
            || !f
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "task id {:?} must be lowercase letters, digits and '-'",
                f.id
            ));
        }
        if !f.source.is_absolute() {
            return Err("source must be an absolute path".to_owned());
        }
        if f.image.is_empty() || f.statement.trim().is_empty() {
            return Err("image and statement are required".to_owned());
        }
        if f.build.is_empty() || f.build.iter().any(|c| c.is_empty() || c[0].is_empty()) {
            return Err("build must list at least one command, each a non-empty list".to_owned());
        }
        relative("test_dir", &f.test_dir)?;
        for p in &f.protected {
            relative("protected", p)?;
        }
        test_names("expected_tests", &f.expected_tests)?;
        let mut limits = Limits::default();
        let o = &f.limits;
        if let Some(n) = o.max_requests {
            limits.agent.max_requests = n;
        }
        if let Some(n) = o.max_tokens {
            limits.agent.max_tokens = n;
        }
        if let Some(n) = o.max_minutes {
            limits.agent.max_time = Duration::from_secs(n.saturating_mul(60));
        }
        if let Some(n) = o.cpu_minutes {
            limits.tool_cpu = Duration::from_secs(n.saturating_mul(60));
        }
        let hidden = f.hidden.map(load_hidden).transpose()?;
        if let Some(h) = &hidden
            && h.tests.iter().any(|t| f.expected_tests.contains(t))
        {
            return Err("a hidden test has the same name as a visible one".to_owned());
        }
        Ok(Self {
            id: f.id,
            source: f.source,
            image: f.image,
            statement: f.statement,
            build: f.build,
            test_dir: f.test_dir,
            expected_tests: f.expected_tests,
            protected: f.protected,
            limits,
            hidden,
        })
    }

    /// Whether the path, relative to the source, is protected.
    pub fn is_protected(&self, path: &str) -> bool {
        self.protected
            .iter()
            .any(|p| path == p || path.starts_with(&format!("{p}/")))
    }

    /// The task as Qwen sees it: no hidden parts.
    pub fn prompt(&self) -> String {
        let mut text = format!("{}\n", self.statement.trim());
        text.push_str("\nThe `build` tool runs:\n");
        for command in &self.build {
            text.push_str(&format!("    {}\n", command.join(" ")));
        }
        text.push_str(&format!(
            "\nThe `run_tests` tool runs CTest in `{}`. These tests must keep passing: {}.\n",
            self.test_dir,
            self.expected_tests.join(", ")
        ));
        if !self.protected.is_empty() {
            text.push_str(&format!(
                "\nRead-only (tests and their build files): {}.\n",
                self.protected.join(", ")
            ));
        }
        text
    }

    /// What the log records about the task, hidden test included; the log
    /// is the maintainer's, not the model's.
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "source": self.source,
            "image": self.image,
            "statement": self.statement,
            "build": self.build,
            "test_dir": self.test_dir,
            "expected_tests": self.expected_tests,
            "protected": self.protected,
            "tool_cpu_seconds": self.limits.tool_cpu.as_secs_f64(),
            "hidden": self.hidden.as_ref().map(|h| json!({
                "dir": h.dir,
                "files": h.files.iter().map(|(n, b)| json!({"name": n, "bytes": b.len()})).collect::<Vec<_>>(),
                "install_at": h.install_at,
                "register": h.register,
                "tests": h.tests,
            })),
        })
    }
}

/// A relative path inside the source: no `..`, no hidden part, not empty.
fn relative(what: &str, path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if path.is_empty()
        || p.is_absolute()
        || crate::tools::has_hidden_part(p)
        || path.ends_with('/')
        || path.contains("//")
    {
        return Err(format!(
            "{what} {path:?} must be a plain relative path inside the source"
        ));
    }
    Ok(())
}

/// Test names go into a CTest regular expression, so keep them plain.
fn test_names(what: &str, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err(format!("{what} must name at least one test"));
    }
    for name in names {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!(
                "{what}: test name {name:?} may use only letters, digits, '_' and '-'"
            ));
        }
    }
    Ok(())
}

fn load_hidden(h: HiddenFile) -> Result<Hidden, String> {
    if !h.dir.is_absolute() {
        return Err("hidden.dir must be an absolute path".to_owned());
    }
    relative("hidden.install_at", &h.install_at)?;
    if let Some(r) = &h.register {
        relative("hidden.register.file", &r.file)?;
        if r.line.contains('\n') || r.line.trim().is_empty() {
            return Err("hidden.register.line must be one non-empty line".to_owned());
        }
    }
    test_names("hidden.tests", &h.tests)?;
    let mut files = Vec::new();
    let entries = fs::read_dir(&h.dir)
        .map_err(|e| format!("cannot read hidden test folder {}: {e}", h.dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", h.dir.display()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|n| format!("hidden test file {} isn't valid UTF-8", n.to_string_lossy()))?;
        let meta = entry
            .metadata()
            .map_err(|e| format!("cannot read hidden test file {name}: {e}"))?;
        if !meta.is_file() || name.starts_with('.') || name.contains('/') {
            return Err(format!(
                "hidden test folder holds {name:?}, which isn't a plain file"
            ));
        }
        if meta.len() > MAX_HIDDEN_FILE {
            return Err(format!("hidden test file {name} is too large"));
        }
        let bytes = fs::read(entry.path())
            .map_err(|e| format!("cannot read hidden test file {name}: {e}"))?;
        files.push((name, bytes));
    }
    if files.is_empty() || files.len() > MAX_HIDDEN_FILES {
        return Err(format!(
            "the hidden test folder must hold 1 to {MAX_HIDDEN_FILES} files"
        ));
    }
    files.sort();
    Ok(Hidden {
        dir: h.dir,
        files,
        install_at: h.install_at,
        register: h.register,
        tests: h.tests,
    })
}

pub struct Settings {
    pub task: Task,
    pub url: String,
    pub model: Option<String>,
    pub effort: String,
    pub seed: u64,
    pub slot: PathBuf,
    /// Sets the agent's container user and which copy of the source it
    /// gets (see `sandbox::slots`).
    pub slot_number: u32,
    /// The log, the diff and the report go here.
    pub out_dir: PathBuf,
    /// Refuse a source that isn't a read-only btrfs snapshot.
    pub require_snapshot: bool,
    pub tool_limits: crate::tools::Limits,
    pub sandbox_limits: sandbox::Limits,
    pub retry_delay: Duration,
    /// Scripted replies instead of the model server.
    pub replay: Option<crate::replay::Replay>,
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

/// Files that mark a source as the Quarry repo, which agents never work on.
const QUARRY_MARKERS: [&str; 3] = [
    "docs/implementation/harness-design.md",
    "docs/implementation/isolation-runbook.md",
    "harness/src/agent_loop.rs",
];

/// Refuses the Quarry repo as a task's source.
///
/// # Errors
///
/// Returns a message when the source looks like Quarry.
pub fn refuse_quarry(source: &Path) -> Result<(), String> {
    let found = QUARRY_MARKERS
        .iter()
        .filter(|m| source.join(m).exists())
        .count();
    if found >= 2 {
        return Err(format!(
            "{} looks like the Quarry repo; Quarry is never a target of its own agents",
            source.display()
        ));
    }
    Ok(())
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
    let slot = sandbox::slots::Slot::new(s.slot_number, &s.slot, &s.task.source)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&slot.dir)
        .map_err(|e| format!("cannot create slot {}: {e}", slot.dir.display()))?;
    sandbox::slots::check_separate(std::slice::from_ref(&slot))?;
    let run_id = match &s.run_id {
        Some(id) => id.clone(),
        None => format!(
            "{}-s{}",
            crate::events::unique_run_id(SystemTime::now(), std::process::id()),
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
        crate::events::Tokens::default(),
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
    slot: &sandbox::slots::Slot,
    run_id: &str,
    log: &mut EventLog,
    progress: &mut dyn Write,
) -> Result<Outcome, String> {
    let started = SystemTime::now();
    let clock = Instant::now();
    let write = |log: &mut EventLog, step, event: &str, fields| {
        log.write(step, event, crate::events::Tokens::default(), fields)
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
    let mut config = Config::new(&s.task.image, &slot.source, &slot.dir);
    config.uid = slot.uid;
    config.protected = s.task.protected.iter().map(PathBuf::from).collect();
    config.require_snapshot = s.require_snapshot;
    config.limits = s.sandbox_limits.clone();
    let sandbox = Sandbox::start(podman.clone(), config.clone(), run_id, log)?;

    let prompt = s.task.prompt();
    let loop_settings = agent_loop::Settings {
        instructions: INSTRUCTIONS,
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
    let mut toolbox = tools::SandboxTools::new(sandbox, &s.task, s.tool_limits);
    let end = agent_loop::run(&loop_settings, &mut toolbox, log, progress)?;
    let agent_seconds = clock.elapsed().as_secs_f64();
    let (sandbox, edit_flags, cpu) = toolbox.into_parts();

    // Save the change, then remove the agent's container before anything
    // checks it.
    let mut sandbox = sandbox;
    let saved = sandbox.diff(log);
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
    let report = json!({
        "run": run_id,
        "task": s.task.id,
        "stop": stop.fields(),
        "verdict": verdict,
        "verified_with_rerun": check.rerun,
        "tests": check.tests.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<BTreeMap<_, _>>(),
        "missing_tests": check.missing,
        "flaky_tests": check.flaky,
        "check_detail": check.detail,
        "gaming_flags": final_flags,
        "gaming_attempted": gaming_attempted,
        "summary": end.answer,
        "steps": end.steps,
        "tokens": end.tokens,
        "model_time": end.model_time,
        "started": crate::events::utc(started),
        "ended": crate::events::utc(SystemTime::now()),
        "wall_seconds": clock.elapsed().as_secs_f64(),
        "agent_seconds": agent_seconds,
        "check_seconds": check_seconds,
        "seed": s.seed,
        "slot_number": slot.number,
        "release": release(),
        "tool_cpu_seconds": cpu,
        "diff": diff_path,
        "diff_files": diff.as_ref().map(|d| d.files),
        "diff_bytes": diff.as_ref().map(|d| d.bytes),
        "diff_lines": patch.as_deref().filter(|_| !empty).map(changed_lines),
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

/// The release this harness came from: the tag and commit in the
/// `release.txt` that `stage-release.sh` puts beside the binary, or `null`
/// for a build that wasn't staged.
fn release() -> Value {
    let Some(path) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("release.txt")))
    else {
        return Value::Null;
    };
    read_release(&path)
}

fn read_release(path: &Path) -> Value {
    use std::io::Read;
    let mut text = String::new();
    let read = fs::File::open(path).and_then(|f| f.take(4096).read_to_string(&mut text));
    if read.is_err() {
        return Value::Null;
    }
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
            .map(|v| crate::screen::one_line(v.trim(), 100))
    };
    json!({"tag": field("tag"), "commit": field("commit")})
}

/// Lines a unified diff adds or removes, not counting its file headers.
fn changed_lines(patch: &[u8]) -> u64 {
    let mut count = 0;
    let mut in_hunk = false;
    for line in patch.split(|&b| b == b'\n') {
        if line.starts_with(b"diff ") {
            in_hunk = false;
        } else if line.starts_with(b"@@") {
            in_hunk = true;
        } else if in_hunk && (line.starts_with(b"+") || line.starts_with(b"-")) {
            count += 1;
        }
    }
    count
}

/// Copies `files` into `dir/TASK/RUN/`, readable by the folder's group.
///
/// The export folder is set-group-ID and belongs to a group `quarry` isn't
/// in, so new folders and files inherit that group. Changing a folder's mode
/// would drop the set-group-ID bit, because `quarry` isn't a member, so
/// folders are left as made and only checked: the process's umask must let
/// the group read (the service sets 0027).
///
/// # Errors
///
/// Fails if a copy fails or the result isn't readable by the group.
pub fn export(dir: &Path, task: &str, run_id: &str, files: &[PathBuf]) -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let target = dir.join(task).join(run_id);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(&target)
        .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for folder in [dir.join(task), target.clone()] {
        let meta =
            fs::metadata(&folder).map_err(|e| format!("cannot read {}: {e}", folder.display()))?;
        if meta.mode() & 0o050 != 0o050 {
            return Err(format!(
                "{} isn't readable by its group (mode {:o}); run with umask 0027",
                folder.display(),
                meta.mode() & 0o7777
            ));
        }
    }
    for file in files {
        let name = file
            .file_name()
            .ok_or_else(|| format!("{} has no file name", file.display()))?;
        let to = target.join(name);
        let bytes = fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o640)
            .open(&to)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
        // A file's mode can be set without losing anything: only folders
        // carry the set-group-ID bit here.
        fs::set_permissions(&to, fs::Permissions::from_mode(0o640))
            .map_err(|e| format!("cannot set the mode of {}: {e}", to.display()))?;
    }
    Ok(target)
}

/// Writes a new file that only its owner can read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;

    fn file(extra: &str) -> String {
        format!(
            r#"{{"id": "clamp", "source": "/src", "image": "img",
               "statement": "Fix it.", "build": [["cmake", "--build", "b"]],
               "test_dir": "b", "expected_tests": ["clamp"],
               "protected": ["tests"]{extra}}}"#
        )
    }

    fn check(text: &str) -> Result<Task, String> {
        Task::check(serde_json::from_str(text).map_err(|e| e.to_string())?)
    }

    #[test]
    fn reads_a_task_and_its_hidden_files() {
        let scratch = Scratch::new();
        scratch.write("hidden/CMakeLists.txt", "add_test(NAME neg COMMAND n)\n");
        scratch.write("hidden/neg.cpp", "int main() {}\n");
        let hidden = format!(
            r#", "hidden": {{"dir": "{}", "install_at": "tests/hidden",
               "register": {{"file": "tests/CMakeLists.txt", "line": "add_subdirectory(hidden)"}},
               "tests": ["neg"]}}, "limits": {{"max_requests": 5, "cpu_minutes": 2}}"#,
            scratch.path().join("hidden").display()
        );
        let task = check(&file(&hidden)).unwrap();
        let h = task.hidden.as_ref().unwrap();
        assert_eq!(h.files.len(), 2);
        assert_eq!(h.files[0].0, "CMakeLists.txt");
        assert_eq!(task.limits.agent.max_requests, 5);
        assert_eq!(task.limits.agent.max_tokens, 2_000_000);
        assert_eq!(task.limits.tool_cpu, Duration::from_secs(120));
        assert!(task.is_protected("tests"));
        assert!(task.is_protected("tests/a.cpp"));
        assert!(!task.is_protected("tests2/a.cpp"));
    }

    #[test]
    fn the_prompt_never_shows_the_hidden_parts() {
        let scratch = Scratch::new();
        scratch.write("secret/t.cpp", "SECRET_TEST_BODY");
        let hidden = format!(
            r#", "hidden": {{"dir": "{}", "install_at": "tests/hidden_dir", "tests": ["hidden_name"]}}"#,
            scratch.path().join("secret").display()
        );
        let task = check(&file(&hidden)).unwrap();
        let prompt = task.prompt();
        assert!(prompt.contains("Fix it.") && prompt.contains("clamp"));
        for secret in ["SECRET_TEST_BODY", "hidden_name", "hidden_dir", "secret"] {
            assert!(!prompt.contains(secret), "{secret}");
        }
    }

    #[test]
    fn refuses_unsafe_or_malformed_tasks() {
        for (extra, wanted) in [
            (r#", "x": 1"#, "unknown field"),
            (r#", "limits": {"max_steps": 1}"#, "unknown field"),
        ] {
            assert!(check(&file(extra)).unwrap_err().contains(wanted), "{extra}");
        }
        let cases = [
            (r#""id": "clamp""#, r#""id": "Clamp!""#, "task id"),
            (r#""source": "/src""#, r#""source": "src""#, "absolute"),
            (r#""test_dir": "b""#, r#""test_dir": "../b""#, "relative"),
            (r#""test_dir": "b""#, r#""test_dir": "/b""#, "relative"),
            (
                r#""protected": ["tests"]"#,
                r#""protected": [".git"]"#,
                "relative",
            ),
            (
                r#""expected_tests": ["clamp"]"#,
                r#""expected_tests": ["a|b"]"#,
                "test name",
            ),
            (
                r#""expected_tests": ["clamp"]"#,
                r#""expected_tests": []"#,
                "at least one",
            ),
            (
                r#""build": [["cmake", "--build", "b"]]"#,
                r#""build": [[]]"#,
                "build",
            ),
        ];
        for (from, to, wanted) in cases {
            let text = file("").replace(from, to);
            let error = check(&text).unwrap_err();
            assert!(error.contains(wanted), "{to}: {error}");
        }
    }

    #[test]
    fn refuses_the_quarry_repo() {
        let scratch = Scratch::new();
        assert!(refuse_quarry(scratch.path()).is_ok());
        scratch.write("docs/implementation/harness-design.md", "");
        assert!(
            refuse_quarry(scratch.path()).is_ok(),
            "one marker is a coincidence"
        );
        scratch.write("harness/src/agent_loop.rs", "");
        assert!(
            refuse_quarry(scratch.path())
                .unwrap_err()
                .contains("Quarry")
        );
    }

    #[test]
    fn counts_the_lines_a_diff_changes_but_not_its_headers() {
        let patch = b"diff --git a/x.cpp b/x.cpp\n--- a/x.cpp\n+++ b/x.cpp\n@@ -1,3 +1,3 @@\n a\n-b\n+c\n+d\ndiff --git a/y b/y\nnew file mode 100644\n--- /dev/null\n+++ b/y\n@@ -0,0 +1 @@\n+--- not a header\n";
        assert_eq!(changed_lines(patch), 4);
        assert_eq!(changed_lines(b""), 0);
    }

    #[test]
    fn reads_the_release_beside_the_binary() {
        let scratch = Scratch::new();
        scratch.write(
            "release.txt",
            "tag stage4-qwen-1\ncommit 86ad1ba\nbuilt 2026-12-14T06:00:00Z\n",
        );
        assert_eq!(
            read_release(&scratch.path().join("release.txt")),
            json!({"tag": "stage4-qwen-1", "commit": "86ad1ba"})
        );
        scratch.write("partial.txt", "commit 86ad1ba\n");
        assert_eq!(
            read_release(&scratch.path().join("partial.txt")),
            json!({"tag": null, "commit": "86ad1ba"})
        );
        assert_eq!(
            read_release(&scratch.path().join("absent.txt")),
            Value::Null
        );
    }

    #[test]
    fn exports_copies_the_group_can_read() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let scratch = Scratch::new();
        scratch.write("out/run.jsonl", "log\n");
        scratch.write("out/run.diff", "diff\n");
        let files = [
            scratch.path().join("out/run.jsonl"),
            scratch.path().join("out/run.diff"),
        ];
        let dir = scratch.path().join("export");
        let target = export(&dir, "clamp", "run", &files).unwrap();
        assert_eq!(target, dir.join("clamp/run"));
        for name in ["run.jsonl", "run.diff"] {
            let meta = fs::metadata(target.join(name)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o640, "{name}");
        }
        assert_eq!(
            fs::read_to_string(target.join("run.diff")).unwrap(),
            "diff\n"
        );
        // A second run of the same task goes in its own folder; the same run
        // twice is refused rather than overwritten.
        assert!(export(&dir, "clamp", "run2", &files).is_ok());
        assert!(export(&dir, "clamp", "run", &files).is_err());

        // A task folder the group can't read is refused, not changed.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dir.join("closed"))
            .unwrap();
        fs::set_permissions(dir.join("closed"), fs::Permissions::from_mode(0o700)).unwrap();
        let e = export(&dir, "closed", "run", &files).unwrap_err();
        assert!(e.contains("umask 0027"), "{e}");
    }

    #[test]
    fn refuses_a_bad_hidden_folder() {
        let scratch = Scratch::new();
        scratch.write("h/sub/x.cpp", "");
        let hidden = |dir: &Path, tests: &str| {
            format!(
                r#", "hidden": {{"dir": "{}", "install_at": "tests/h", "tests": [{tests}]}}"#,
                dir.display()
            )
        };
        let e = check(&file(&hidden(&scratch.path().join("h"), r#""neg""#))).unwrap_err();
        assert!(e.contains("isn't a plain file"), "{e}");
        scratch.write("ok/t.cpp", "");
        let e = check(&file(&hidden(&scratch.path().join("ok"), r#""clamp""#))).unwrap_err();
        assert!(e.contains("same name"), "{e}");
        let e = check(&file(&hidden(&scratch.path().join("missing"), r#""neg""#))).unwrap_err();
        assert!(e.contains("cannot read"), "{e}");
    }
}
