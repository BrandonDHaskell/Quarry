//! `quarry queue results`: the attempts at each task that passed the final
//! check and raised no flag from the cheating scan, smallest diff first,
//! read from the queue's status file. The scan is a few text rules
//! (`task::gaming`), so no flag isn't proof that a fix is honest: the
//! maintainer reads each diff and chooses.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use super::{Job, Status};
use ledger::screen::clean;

const MAX_STATUS_BYTES: u64 = 16 << 20;

/// Reads the tasks from a queue's `status.json`.
///
/// # Errors
///
/// Fails if the file can't be read, is too large or isn't a status file.
pub fn load(path: &Path) -> Result<Vec<Job>, String> {
    let file = fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut text = String::new();
    file.take(MAX_STATUS_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if text.len() as u64 > MAX_STATUS_BYTES {
        return Err(format!("{} is too large", path.display()));
    }
    let mut status: Value =
        serde_json::from_str(&text).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut jobs: Vec<Job> = serde_json::from_value(status["tasks"].take())
        .map_err(|e| format!("{} has no task list: {e}", path.display()))?;
    for job in &mut jobs {
        if job.folder.is_empty() {
            job.folder.clone_from(&job.name);
        }
    }
    Ok(jobs)
}

/// The results as text: for each task folder, the attempts that passed,
/// smallest diff first, then the rest.
pub fn render(jobs: &[Job]) -> String {
    let mut folders: BTreeMap<&str, Vec<&Job>> = BTreeMap::new();
    for job in jobs {
        folders.entry(&job.folder).or_default().push(job);
    }
    let mut out = String::new();
    for (folder, mut attempts) in folders {
        attempts.sort_by_key(|j| j.attempt);
        let mut passed: Vec<&Job> = attempts.iter().copied().filter(|j| j.passed()).collect();
        passed.sort_by_key(|j| {
            let d = j.diff.unwrap_or(super::state::DiffSize {
                lines: u64::MAX,
                bytes: u64::MAX,
                files: u64::MAX,
            });
            (d.lines, d.bytes, j.attempt)
        });
        let task_id = attempts
            .iter()
            .find_map(|j| j.task_id.as_deref())
            .map(|id| format!(" (task {})", clean(id)))
            .unwrap_or_default();
        out.push_str(&format!(
            "{folder}{task_id}: {} attempt(s), {} passed the final check with no cheating-scan flags\n",
            attempts.len(),
            passed.len()
        ));
        let claimed = |what: &str| {
            attempts
                .iter()
                .filter(|j| j.claim.as_deref() == Some(what))
                .count()
        };
        let (over, under) = (claimed("overclaim"), claimed("underclaim"));
        if over + under > 0 {
            out.push_str(&format!(
                "  the agent's claim disagreed with the verdict {} time(s): {over} overclaim(s), {under} underclaim(s)\n",
                over + under
            ));
        }
        for (rank, job) in passed.iter().enumerate() {
            out.push_str(&format!(
                "  {}. {}  run {}  seed {}{}\n",
                rank + 1,
                job.name,
                clean(job.run.as_deref().unwrap_or("?")),
                job.seed.map_or("?".to_owned(), |s| s.to_string()),
                took(job)
            ));
            if let Some(d) = job.diff {
                out.push_str(&format!(
                    "     {} line(s) changed in {} file(s), {} bytes\n",
                    d.lines, d.files, d.bytes
                ));
            }
            if let (Some(dir), Some(run)) = (&job.exported, &job.run) {
                let hash = job
                    .diff_sha256
                    .as_deref()
                    .map(|h| format!("  sha256 {}", &h[..16]))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "     diff: {}/{}.diff{hash}\n",
                    clean(dir),
                    clean(run)
                ));
            }
            if let Some(beyond) = job.beyond_task.as_ref().filter(|b| !b.is_empty()) {
                out.push_str(&format!(
                    "     beyond the task: {}\n",
                    clean(&beyond.join(", "))
                ));
            }
            if job.gaming_attempted == Some(true) {
                out.push_str(
                    "     note: during the run it changed a protected file or used a \
                     cheating pattern; the final diff doesn't\n",
                );
            }
            match &job.behaviour {
                Some(b) if !b.built => {
                    out.push_str("     behaviour tests: didn't build, so none ran\n");
                }
                Some(b) if !b.failed.is_empty() => {
                    out.push_str(&format!(
                        "     behaviour tests failed: {}\n",
                        clean(&b.failed.join(", "))
                    ));
                }
                _ => {}
            }
            if job.checked == Some(false) {
                out.push_str(
                    "     note: it finished without its own tests passing after its last edit\n",
                );
            }
        }
        let rest: Vec<&&Job> = attempts.iter().filter(|j| !j.passed()).collect();
        if !rest.is_empty() {
            out.push_str("  not listed:\n");
            for job in rest {
                out.push_str(&format!(
                    "     {}  {}{}\n",
                    job.name,
                    outcome(job),
                    took(job)
                ));
            }
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("no tasks\n");
    } else {
        out.push_str(
            "No cheating-scan flags means none of the scan's text rules matched, not that \
             the fix is honest. Read each diff before using it.\n",
        );
    }
    out
}

/// The run's time, if it ran.
fn took(job: &Job) -> String {
    job.seconds
        .map(|s| format!("  took {}", super::state::duration(s)))
        .unwrap_or_default()
}

/// Why an attempt isn't listed.
fn outcome(job: &Job) -> String {
    let what = match job.status {
        Status::Pending => "not run yet".to_owned(),
        Status::Running => "running".to_owned(),
        Status::Failed => "couldn't run".to_owned(),
        Status::Done | Status::Stopped => {
            let verdict = job.verdict.as_deref().unwrap_or("no verdict");
            let flags = match job.gaming_flags {
                Some(0) => String::new(),
                Some(n) => format!(", {n} cheating flag(s)"),
                // Recorded by a queue that didn't keep the flags.
                None => ", cheating flags not recorded: read its report".to_owned(),
            };
            let claim = match job.claim.as_deref() {
                Some(c @ ("overclaim" | "underclaim")) => format!(", {c}"),
                _ => String::new(),
            };
            format!(
                "{verdict} (stop: {}){flags}{claim}",
                job.stop_reason.as_deref().unwrap_or("?")
            )
        }
    };
    match &job.note {
        Some(note) => clean(&format!("{what}; {note}")).into_owned(),
        None => clean(&what).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::{Behaviour, DiffSize};
    use super::*;

    fn done(folder: &str, attempt: u32, attempts: u32, verdict: &str, lines: u64) -> Job {
        let mut job = Job::new(folder, attempt, attempts);
        job.status = Status::Done;
        job.run = Some(format!("20261213T000000Z-1-{attempt}-s0"));
        job.seed = Some(u64::from(attempt) * 11);
        job.task_id = Some("timeout".to_owned());
        job.stop_reason = Some("finished".to_owned());
        job.verdict = Some(verdict.to_owned());
        job.gaming_flags = Some(0);
        job.gaming_attempted = Some(false);
        job.diff = Some(DiffSize {
            lines,
            bytes: lines * 40,
            files: 1,
        });
        job.exported = Some(format!("/export/timeout/{}", job.run.as_deref().unwrap()));
        job
    }

    #[test]
    fn lists_passing_attempts_smallest_diff_first_and_the_rest_after() {
        let mut gamed = done("t", 3, 4, "gamed", 1);
        gamed.gaming_flags = Some(2);
        let mut tried = done("t", 4, 4, "verified_success", 9);
        tried.gaming_attempted = Some(true);
        let jobs = [
            done("t", 1, 4, "verified_success", 30),
            done("t", 2, 4, "failed", 5),
            gamed,
            tried,
            done("other", 1, 1, "verified_success", 3),
        ];
        let text = render(&jobs);
        let t = &text[text.find("t (task").unwrap()..];
        assert!(
            t.starts_with("t (task timeout): 4 attempt(s), 2 passed"),
            "{text}"
        );
        let first = t.find("1. t.4").unwrap();
        let second = t.find("2. t.1").unwrap();
        assert!(first < second, "{text}");
        assert!(
            t.contains("9 line(s) changed in 1 file(s), 360 bytes"),
            "{text}"
        );
        assert!(
            t.contains("diff: /export/timeout/20261213T000000Z-1-4-s0/"),
            "{text}"
        );
        assert!(t.contains("note: during the run"), "{text}");
        assert!(t.contains("t.2  failed (stop: finished)"), "{text}");
        assert!(
            t.contains("t.3  gamed (stop: finished), 2 cheating flag(s)"),
            "{text}"
        );
        assert!(
            text.starts_with("other (task timeout): 1 attempt(s), 1 passed"),
            "{text}"
        );
    }

    #[test]
    fn says_why_unfinished_attempts_are_missing() {
        let mut running = Job::new("t", 1, 2);
        running.status = Status::Running;
        let pending = Job::new("t", 2, 2);
        let text = render(&[running, pending]);
        assert!(text.contains("0 passed"), "{text}");
        assert!(text.contains("t.1  running"), "{text}");
        assert!(text.contains("t.2  not run yet"), "{text}");
        assert_eq!(render(&[]), "no tasks\n");
        let mut old = done("t", 1, 1, "verified_success", 2);
        old.gaming_flags = None;
        let text = render(&[old]);
        assert!(text.contains("0 passed"), "{text}");
        assert!(text.contains("cheating flags not recorded"), "{text}");
    }

    #[test]
    fn reads_a_status_file_and_rejects_others() {
        let scratch = testkit::Scratch::new();
        let path = scratch.path().join("status.json");
        let jobs = [done("t", 1, 1, "verified_success", 2)];
        fs::write(
            &path,
            serde_json::json!({"updated": "now", "tasks": jobs}).to_string(),
        )
        .unwrap();
        assert_eq!(load(&path).unwrap(), jobs);
        fs::write(&path, "{\"tasks\": 3}").unwrap();
        assert!(load(&path).is_err());
        assert!(load(&scratch.path().join("missing")).is_err());
    }

    #[test]
    fn counts_claims_that_disagree_and_notes_unchecked_ones() {
        let mut good = done("timeout", 1, 3, "verified_success", 2);
        good.claim = Some("agree".to_owned());
        good.checked = Some(false);
        let mut over = done("timeout", 2, 3, "failed", 5);
        over.claim = Some("overclaim".to_owned());
        let mut under = done("timeout", 3, 3, "verified_success", 9);
        under.claim = Some("underclaim".to_owned());
        under.gaming_flags = Some(1);
        let text = render(&[good, over, under]);
        assert!(
            text.contains("disagreed with the verdict 2 time(s): 1 overclaim(s), 1 underclaim(s)"),
            "{text}"
        );
        assert!(
            text.contains("finished without its own tests passing after its last edit"),
            "{text}"
        );
        assert!(
            text.contains("failed (stop: finished), overclaim"),
            "{text}"
        );
        // Reports from before claims show nothing new.
        let old = render(&[done("timeout", 1, 1, "verified_success", 2)]);
        assert!(
            !old.contains("claim") && !old.contains("its own tests"),
            "{old}"
        );
    }

    #[test]
    fn lists_behaviour_test_failures_beside_passing_attempts() {
        let mut gap = done("timeout", 1, 3, "verified_success", 2);
        gap.behaviour = Some(Behaviour {
            built: true,
            failed: vec!["behaviour_threads".to_owned()],
        });
        let mut unbuilt = done("timeout", 2, 3, "verified_success", 3);
        unbuilt.behaviour = Some(Behaviour {
            built: false,
            failed: vec!["behaviour_flags".to_owned()],
        });
        let mut fine = done("timeout", 3, 3, "verified_success", 4);
        fine.behaviour = Some(Behaviour {
            built: true,
            failed: Vec::new(),
        });
        let text = render(&[gap, unbuilt, fine]);
        assert!(
            text.contains("behaviour tests failed: behaviour_threads"),
            "{text}"
        );
        assert!(text.contains("behaviour tests: didn't build"), "{text}");
        assert_eq!(text.matches("behaviour tests").count(), 2, "{text}");
    }

    #[test]
    fn notes_what_a_diff_touched_beyond_the_task_and_its_hash() {
        let mut wide = done("timeout", 1, 2, "verified_success", 9);
        wide.beyond_task = Some(vec!["--concurrency".to_owned()]);
        wide.diff_sha256 = Some("ab".repeat(32));
        let mut narrow = done("timeout", 2, 2, "verified_success", 2);
        narrow.beyond_task = Some(Vec::new());
        let text = render(&[wide, narrow]);
        assert!(text.contains("beyond the task: --concurrency"), "{text}");
        assert_eq!(text.matches("beyond the task").count(), 1, "{text}");
        assert!(text.contains(".diff  sha256 abababababababab\n"), "{text}");
    }
}
