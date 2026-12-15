//! Each agent's latest steps, for the maintainer to follow while it works.
//!
//! The steps are the lines a run prints to its progress file, one per tool
//! call. They hold text the model wrote, and the maintainer reads them in a
//! terminal, so a page has no control characters and a limited size.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{state, tail};

/// How much of the progress file is read, and how much of it is shown.
const TAIL_BYTES: u64 = 16 * 1024;
const LINES: usize = 60;
const LINE_CHARS: usize = 200;

/// The page for the agent in `slot`: replaced while a run goes on, kept
/// after it ends until the slot's next run.
pub fn file(status_dir: &Path, slot: u32) -> PathBuf {
    status_dir.join(format!("steps-{slot}.txt"))
}

/// One agent's page: who it is, how long since its last step, its steps.
pub fn page(
    (slot, name, run): (u32, &str, &str),
    state: &str,
    ran: Duration,
    progress: &Path,
) -> String {
    let mut out = format!(
        "SLOT {slot}  {name}  {state} {}",
        state::duration(ran.as_secs())
    );
    // A build can take many minutes and prints nothing until it ends.
    let quiet = std::fs::metadata(progress)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok());
    if let (Some(quiet), "running") = (quiet, state) {
        out.push_str(&format!(
            ", last step {} ago",
            state::duration(quiet.as_secs())
        ));
    }
    out.push_str(&format!("\nrun {run}\n"));
    let text = tail(progress, TAIL_BYTES).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    for line in &lines[lines.len().saturating_sub(LINES)..] {
        out.push_str(&ledger::screen::one_line(line, LINE_CHARS));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use testkit::Scratch;

    fn shown(progress: &str, state: &str) -> String {
        let scratch = Scratch::new();
        let path = scratch.path().join("p");
        std::fs::write(&path, progress).unwrap();
        page((1, "a-task", "r1"), state, Duration::from_secs(65), &path)
    }

    #[test]
    fn shows_the_newest_steps_without_control_characters() {
        let text = shown("  view_file \u{1b}[2Ja.cpp\u{7}\n\n  build\n", "running");
        assert_eq!(
            text,
            "SLOT 1  a-task  running 1m05s, last step 0s ago\nrun r1\n  view_file [2Ja.cpp\n  build\n"
        );
    }

    #[test]
    fn a_page_has_a_limited_size() {
        let long = format!("{}\n", "x".repeat(5000)).repeat(10);
        let many = "  build\n".repeat(5000);
        for text in [shown(&long, "running"), shown(&many, "running")] {
            assert!(text.lines().count() <= LINES + 2);
            assert!(text.lines().all(|l| l.chars().count() <= LINE_CHARS));
        }
    }

    #[test]
    fn an_ended_run_or_a_missing_file_still_gives_a_page() {
        assert!(
            shown("  finish\n", "ended after").starts_with("SLOT 1  a-task  ended after 1m05s\n")
        );
        let none = Path::new("/nonexistent/progress");
        let text = page((0, "a", "r"), "running", Duration::ZERO, none);
        assert_eq!(text, "SLOT 0  a  running 0s\nrun r\n");
    }
}
