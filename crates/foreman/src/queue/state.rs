//! The queue's saved state and the status files.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Running,
    /// The run ended by itself, with a report.
    Done,
    /// The operator stopped it.
    Stopped,
    /// It couldn't start, or the harness ended without a report.
    Failed,
}

/// One attempt at one task folder. A folder asking for one attempt gives a
/// job named after the folder; one asking for several gives `FOLDER.1`,
/// `FOLDER.2` and so on, which no folder name can match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub name: String,
    /// The task folder; empty in state saved before attempts existed.
    #[serde(default)]
    pub folder: String,
    #[serde(default = "one")]
    pub attempt: u32,
    #[serde(default = "one")]
    pub attempts: u32,
    pub status: Status,
    pub run: Option<String>,
    pub slot: Option<u32>,
    /// The sampling seed, chosen once, so a restarted attempt keeps it.
    #[serde(default)]
    pub seed: Option<u64>,
    /// The task file's ID, which names the run's export folder.
    #[serde(default)]
    pub task_id: Option<String>,
    pub started: Option<String>,
    pub ended: Option<String>,
    pub stop_reason: Option<String>,
    pub verdict: Option<String>,
    pub note: Option<String>,
    /// From the run's report: the size of its diff, and its cheating flags.
    #[serde(default)]
    pub diff: Option<DiffSize>,
    #[serde(default)]
    pub gaming_flags: Option<usize>,
    #[serde(default)]
    pub gaming_attempted: Option<bool>,
    /// The folder the run's log, diff and report were exported to.
    #[serde(default)]
    pub exported: Option<String>,
    /// How long the run's harness process ran, in whole seconds.
    #[serde(default)]
    pub seconds: Option<u64>,
    /// The lowest `MemAvailable` the queue read while the run was going.
    #[serde(default)]
    pub lowest_mem_available_bytes: Option<u64>,
    /// The model server while the run was going; `None` if it wasn't read.
    #[serde(default)]
    pub model_server: Option<ServerDuringRun>,
    /// From the report: the agent's claim against the verdict (`agree`,
    /// `overclaim`, `underclaim`, `unknown`), and whether its own tests
    /// passed after its last edit. `None` for reports from before claims.
    #[serde(default)]
    pub claim: Option<String>,
    #[serde(default)]
    pub checked: Option<bool>,
    /// From the report: the behaviour tests, if the task has them.
    #[serde(default)]
    pub behaviour: Option<Behaviour>,
    /// From the report: the functions (written `name()`) and flags the diff
    /// touched beyond the task's scope, if the task has one.
    #[serde(default)]
    pub beyond_task: Option<Vec<String>>,
    /// From the report: the diff's SHA-256.
    #[serde(default)]
    pub diff_sha256: Option<String>,
}

/// The behaviour tests' results, which never change the verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Behaviour {
    pub built: bool,
    /// The ones that didn't pass.
    pub failed: Vec<String>,
}

/// The model server's counters cover the whole server, so with several
/// agents a run's preemptions include the others'.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDuringRun {
    /// Requests pushed out of the cache, server-wide, during the run.
    pub preemptions: u64,
    /// The fullest the cache was, as a whole percentage rounded up.
    pub peak_kv_cache_percent: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSize {
    /// Lines added plus lines removed.
    pub lines: u64,
    pub bytes: u64,
    pub files: u64,
}

fn one() -> u32 {
    1
}

impl Job {
    pub fn new(folder: &str, attempt: u32, attempts: u32) -> Self {
        let name = if attempts == 1 {
            folder.to_owned()
        } else {
            format!("{folder}.{attempt}")
        };
        Self {
            name,
            folder: folder.to_owned(),
            attempt,
            attempts,
            status: Status::Pending,
            run: None,
            slot: None,
            seed: None,
            task_id: None,
            started: None,
            ended: None,
            stop_reason: None,
            verdict: None,
            note: None,
            diff: None,
            gaming_flags: None,
            gaming_attempted: None,
            exported: None,
            seconds: None,
            lowest_mem_available_bytes: None,
            model_server: None,
            claim: None,
            checked: None,
            behaviour: None,
            beyond_task: None,
            diff_sha256: None,
        }
    }

    /// Clears what the last run left, before a new one starts.
    pub fn clear_result(&mut self) {
        self.ended = None;
        self.stop_reason = None;
        self.verdict = None;
        self.note = None;
        self.diff = None;
        self.gaming_flags = None;
        self.gaming_attempted = None;
        self.exported = None;
        self.seconds = None;
        self.lowest_mem_available_bytes = None;
        self.model_server = None;
        self.claim = None;
        self.checked = None;
        self.behaviour = None;
        self.beyond_task = None;
        self.diff_sha256 = None;
    }

    /// Whether it passed the final check and the cheating scan raised no
    /// flag. The scan is a few text rules, so this isn't proof of an
    /// honest fix.
    pub fn passed(&self) -> bool {
        self.verdict.as_deref() == Some("verified_success") && self.gaming_flags == Some(0)
    }
}

/// Task folder names: lowercase letters, digits and `-`, as `stage-task.sh`
/// allows.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

const MAX_STATE_BYTES: u64 = 16 << 20;

/// Reads the saved jobs; none when there's no file yet.
pub fn load(path: &Path) -> Result<Vec<Job>, String> {
    let size = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if size > MAX_STATE_BYTES {
        return Err(format!("{} is too large ({size} bytes)", path.display()));
    }
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut jobs: Vec<Job> =
        serde_json::from_str(&text).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    for job in &mut jobs {
        if job.folder.is_empty() {
            job.folder.clone_from(&job.name);
        }
    }
    Ok(jobs)
}

pub fn save(path: &Path, jobs: &[Job]) -> Result<(), String> {
    let mut text = serde_json::to_vec_pretty(jobs).map_err(|e| e.to_string())?;
    text.push(b'\n');
    write_atomic(path, &text)
}

/// Writes through a temporary file and a rename, so a reader or a restart
/// never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(".tmp");
    let temp = path.with_file_name(temp_name);
    let result = fs::File::create(&temp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&temp, path));
    result.map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A name from a report, kept short for the status files.
pub fn short(name: &str) -> String {
    name.chars().take(100).collect()
}

/// A run time for people: `45s`, `12m05s`, `2h03m`.
pub fn duration(seconds: u64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Bytes as gigabytes with one decimal, for people.
pub fn gigabytes(bytes: u64) -> String {
    // Display only: the precision lost converting to f64 doesn't show.
    #[expect(clippy::cast_precision_loss, reason = "rounded for display")]
    let gb = bytes as f64 / 1e9;
    format!("{gb:.1} GB")
}

/// The status as a table for people.
pub fn table(jobs: &[Job], halted: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(why) = halted {
        out.push_str(&format!("STOPPED STARTING TASKS: {why}\n\n"));
    }
    out.push_str(&format!(
        "{:<28} {:<8} {:<4} {:<36} {:>7} {:<18} {}\n",
        "TASK", "STATUS", "SLOT", "RUN", "TIME", "STOP", "VERDICT / NOTE"
    ));
    for j in jobs {
        let status = serde_json::to_value(j.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let last = match (&j.verdict, &j.note) {
            (Some(v), Some(n)) => format!("{v}; {n}"),
            (Some(v), None) => v.clone(),
            (None, Some(n)) => n.clone(),
            (None, None) => String::new(),
        };
        out.push_str(&format!(
            "{:<28} {:<8} {:<4} {:<36} {:>7} {:<18} {}\n",
            j.name,
            status,
            j.slot.map(|s| s.to_string()).unwrap_or_default(),
            j.run.as_deref().unwrap_or(""),
            j.seconds.map(duration).unwrap_or_default(),
            j.stop_reason.as_deref().unwrap_or(""),
            ledger::screen::clean(&last)
        ));
    }
    out
}
