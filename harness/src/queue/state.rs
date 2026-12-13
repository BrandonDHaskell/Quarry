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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub name: String,
    pub status: Status,
    pub run: Option<String>,
    pub slot: Option<u32>,
    pub started: Option<String>,
    pub ended: Option<String>,
    pub stop_reason: Option<String>,
    pub verdict: Option<String>,
    pub note: Option<String>,
}

impl Job {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            status: Status::Pending,
            run: None,
            slot: None,
            started: None,
            ended: None,
            stop_reason: None,
            verdict: None,
            note: None,
        }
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
    serde_json::from_str(&text).map_err(|e| format!("cannot read {}: {e}", path.display()))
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

/// The status as a table for people.
pub fn table(jobs: &[Job], halted: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(why) = halted {
        out.push_str(&format!("STOPPED STARTING TASKS: {why}\n\n"));
    }
    out.push_str(&format!(
        "{:<28} {:<8} {:<4} {:<36} {:<18} {}\n",
        "TASK", "STATUS", "SLOT", "RUN", "STOP", "VERDICT / NOTE"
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
            "{:<28} {:<8} {:<4} {:<36} {:<18} {}\n",
            j.name,
            status,
            j.slot.map(|s| s.to_string()).unwrap_or_default(),
            j.run.as_deref().unwrap_or(""),
            j.stop_reason.as_deref().unwrap_or(""),
            crate::screen::clean(&last)
        ));
    }
    out
}
