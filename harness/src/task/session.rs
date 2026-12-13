//! The host's session state at the start of a run (runbook Step 9).
//!
//! Every run records which systemd targets are active, which accounts
//! linger and who is logged in. A run that uses Qwen refuses to start while
//! the desktop is up or another account lingers, so nothing of the
//! operator's is running beside the agent.

use std::path::Path;
use std::process::Command;

use serde::Serialize;

/// What to do with the session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Refuse to start when [`problems`] finds anything. For runs that use
    /// Qwen.
    Enforce,
    /// Record the state only. For scripted runs, whose replies are fixed.
    RecordOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub id: String,
    pub user: String,
    pub seat: String,
    pub class: String,
    pub tty: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct State {
    /// The account running the harness.
    pub user: String,
    /// `systemctl is-active graphical.target`, such as `active` or `inactive`.
    pub graphical: String,
    pub active_targets: Vec<String>,
    pub lingering: Vec<String>,
    pub sessions: Vec<Session>,
    /// Anything that couldn't be read. A run that uses Qwen refuses to
    /// start when the state is incomplete.
    pub errors: Vec<String>,
}

const LINGER_DIR: &str = "/var/lib/systemd/linger";

/// Reads the state from the host.
pub fn read() -> State {
    let mut state = State::default();
    match output("id", &["-un"]) {
        Ok(user) => state.user = user.trim().to_owned(),
        Err(e) => state.errors.push(e),
    }
    // `is-active` exits non-zero for anything but active, so read its text.
    match output_any_status("systemctl", &["is-active", "graphical.target"]) {
        Ok(text) => state.graphical = text.trim().to_owned(),
        Err(e) => state.errors.push(e),
    }
    match output(
        "systemctl",
        &[
            "list-units",
            "--type=target",
            "--state=active",
            "--no-legend",
            "--plain",
            "--no-pager",
        ],
    ) {
        Ok(text) => state.active_targets = parse_targets(&text),
        Err(e) => state.errors.push(e),
    }
    match read_linger(Path::new(LINGER_DIR)) {
        Ok(names) => state.lingering = names,
        Err(e) => state.errors.push(e),
    }
    match output("loginctl", &["list-sessions", "--no-legend", "--no-pager"]) {
        Ok(text) => state.sessions = parse_sessions(&text),
        Err(e) => state.errors.push(e),
    }
    state
}

/// Reasons a run that uses Qwen must not start, empty when it may.
pub fn problems(state: &State) -> Vec<String> {
    let mut found: Vec<String> = state
        .errors
        .iter()
        .map(|e| format!("cannot read the session state: {e}"))
        .collect();
    if state.graphical != "inactive" {
        found.push(format!(
            "graphical.target is {:?}; stop the desktop first (systemctl isolate multi-user.target)",
            state.graphical
        ));
    }
    if state.user.is_empty() {
        found.push("cannot tell which account runs the harness".to_owned());
    }
    for name in &state.lingering {
        if *name != state.user {
            found.push(format!(
                "account {name:?} has lingering on; turn it off for the run (loginctl disable-linger)"
            ));
        }
    }
    found
}

fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn output_any_status(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.trim().is_empty() {
        return Err(format!(
            "{program} {} printed nothing ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(text)
}

fn read_linger(dir: &Path) -> Result<Vec<String>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // No folder means no account lingers.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot list {}: {e}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Reads `systemctl list-units --plain --no-legend` lines: the unit comes first.
fn parse_targets(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Reads `loginctl list-sessions --no-legend` lines:
/// `SESSION UID USER SEAT LEADER CLASS TTY IDLE SINCE`, with `-` for none.
fn parse_sessions(text: &str) -> Vec<Session> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            (f.len() >= 7).then(|| Session {
                id: f[0].to_owned(),
                user: f[2].to_owned(),
                seat: f[3].to_owned(),
                class: f[5].to_owned(),
                tty: f[6].to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean() -> State {
        State {
            user: "quarry".to_owned(),
            graphical: "inactive".to_owned(),
            active_targets: vec!["multi-user.target".to_owned()],
            lingering: vec!["quarry".to_owned()],
            sessions: Vec::new(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn allows_a_clean_host() {
        assert!(problems(&clean()).is_empty());
    }

    #[test]
    fn refuses_an_active_desktop() {
        let mut state = clean();
        state.graphical = "active".to_owned();
        let found = problems(&state);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("graphical.target"), "{found:?}");
    }

    #[test]
    fn refuses_any_state_but_inactive() {
        for text in ["activating", "deactivating", "failed", "unknown", ""] {
            let mut state = clean();
            state.graphical = text.to_owned();
            assert_eq!(problems(&state).len(), 1, "{text:?}");
        }
    }

    #[test]
    fn refuses_another_lingering_account() {
        let mut state = clean();
        state.lingering = vec!["operator".to_owned(), "quarry".to_owned()];
        let found = problems(&state);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("\"operator\""), "{found:?}");
    }

    #[test]
    fn refuses_an_incomplete_state() {
        let mut state = clean();
        state.errors.push("cannot run loginctl".to_owned());
        assert_eq!(problems(&state).len(), 1);
        let mut state = clean();
        state.user.clear();
        let found = problems(&state);
        assert!(
            found.iter().any(|p| p.contains("which account")),
            "{found:?}"
        );
    }

    #[test]
    fn reads_sessions_with_placeholders_and_spaces() {
        let text = "      1 1000 operator -     1448   manager -     no   -\n     c5 1000 operator -     531853 user    pts/3 yes  33min ago\n     26 1000 operator seat0 538439 user    tty4  no   -\n";
        let sessions = parse_sessions(text);
        assert_eq!(sessions.len(), 3);
        assert_eq!(
            sessions[1],
            Session {
                id: "c5".to_owned(),
                user: "operator".to_owned(),
                seat: "-".to_owned(),
                class: "user".to_owned(),
                tty: "pts/3".to_owned(),
            }
        );
        assert_eq!(sessions[2].seat, "seat0");
    }

    #[test]
    fn reads_target_names() {
        let text = "basic.target loaded active active Basic System\nmulti-user.target loaded active active Multi-User System\n";
        assert_eq!(
            parse_targets(text),
            vec!["basic.target".to_owned(), "multi-user.target".to_owned()]
        );
    }

    #[test]
    fn reads_the_linger_folder() {
        let scratch = crate::test_support::Scratch::new();
        std::fs::write(scratch.path().join("quarry"), "").unwrap();
        std::fs::write(scratch.path().join("operator"), "").unwrap();
        assert_eq!(
            read_linger(scratch.path()).unwrap(),
            vec!["operator".to_owned(), "quarry".to_owned()]
        );
        assert!(
            read_linger(&scratch.path().join("absent"))
                .unwrap()
                .is_empty()
        );
    }
}
