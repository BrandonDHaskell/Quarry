//! The event log: one JSONL file per run, written as each event happens.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value, json};

/// Bumped whenever an event's meaning or fields change incompatibly.
pub const FORMAT_VERSION: u32 = 1;

/// Tokens used so far in the run, as the server reported them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub prompt: u64,
    pub completion: u64,
}

impl Tokens {
    pub fn total(self) -> u64 {
        self.prompt.saturating_add(self.completion)
    }
}

pub struct EventLog {
    file: File,
    path: PathBuf,
    run_id: String,
    start: Instant,
}

impl EventLog {
    /// Creates `dir` (owner-only) if needed, and a new log file in it.
    ///
    /// # Errors
    ///
    /// Fails if the folder can't be made private or the file already exists.
    pub fn create(dir: &Path, run_id: &str) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        // The folder may already exist with wider permissions.
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        let path = dir.join(format!("{run_id}.jsonl"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self {
            file,
            path,
            run_id: run_id.to_owned(),
            start: Instant::now(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes one event. `fields` must be a JSON object.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be written. The run must then stop, because
    /// its record would be incomplete.
    pub fn write(
        &mut self,
        step: u64,
        event: &str,
        tokens: Tokens,
        fields: Value,
    ) -> io::Result<()> {
        let mut record = Map::new();
        record.insert("v".to_owned(), json!(FORMAT_VERSION));
        record.insert("run".to_owned(), json!(self.run_id));
        record.insert("step".to_owned(), json!(step));
        record.insert("event".to_owned(), json!(event));
        record.insert(
            "mono_ms".to_owned(),
            json!(u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        );
        record.insert("utc".to_owned(), json!(utc(SystemTime::now())));
        record.insert("tokens".to_owned(), json!(tokens));
        match fields {
            Value::Object(fields) => record.extend(fields),
            Value::Null => {}
            other => {
                record.insert("data".to_owned(), other);
            }
        }
        let mut line = serde_json::to_vec(&Value::Object(record))?;
        line.push(b'\n');
        // One unbuffered write per event, so a killed run loses at most the
        // event being written.
        self.file.write_all(&line)
    }
}

/// A run ID from the start time and process ID, readable and sortable.
pub fn run_id(now: SystemTime, pid: u32) -> String {
    let stamp = utc(now);
    // 2026-12-12T01:30:00.123Z -> 20261212T013000Z
    let compact: String = stamp[..19]
        .chars()
        .filter(|c| *c != '-' && *c != ':')
        .collect();
    format!("{compact}Z-{pid}")
}

/// A run ID that no other run in this process has: the second, the process,
/// and a counter after the first. Container names come from it.
pub fn unique_run_id(now: SystemTime, pid: u32) -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = run_id(now, pid);
    if n == 0 { id } else { format!("{id}-{n}") }
}

/// RFC 3339 UTC time with milliseconds.
pub fn utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
    let rest = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        since.subsec_millis()
    )
}

/// Converts days since 1970-01-01 to a calendar date (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).expect("month is 1 to 12"),
        u32::try_from(day).expect("day is 1 to 31"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;
    use std::time::Duration;

    #[test]
    fn formats_utc_times() {
        assert_eq!(utc(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let leap = UNIX_EPOCH + Duration::from_millis(951_782_400_250);
        assert_eq!(utc(leap), "2000-02-29T00:00:00.250Z");
        let later = UNIX_EPOCH + Duration::from_secs(1_797_038_968);
        assert_eq!(utc(later), "2026-12-12T01:29:28.000Z");
        assert_eq!(run_id(later, 42), "20261212T012928Z-42");
    }

    #[test]
    fn writes_private_lines_and_never_overwrites() {
        let scratch = Scratch::new();
        let dir = scratch.path().join("state/runs");
        let mut log = EventLog::create(&dir, "r1").unwrap();
        let tokens = Tokens {
            prompt: 5,
            completion: 2,
        };
        log.write(1, "request", tokens, json!({"a": 1})).unwrap();
        log.write(2, "stop", tokens, json!({"stop_reason": "finished"}))
            .unwrap();

        let text = fs::read_to_string(log.path()).unwrap();
        let events: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["v"], FORMAT_VERSION);
        assert_eq!(events[0]["run"], "r1");
        assert_eq!(events[0]["event"], "request");
        assert_eq!(events[0]["tokens"]["prompt"], 5);
        assert_eq!(events[0]["a"], 1);
        assert!(events[1]["utc"].as_str().unwrap().ends_with('Z'));

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(log.path()), 0o600);
        assert!(EventLog::create(&dir, "r1").is_err());
    }
}
