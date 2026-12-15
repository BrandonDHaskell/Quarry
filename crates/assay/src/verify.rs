//! The final check. It runs after every run that leaves a diff, however the
//! run stopped: a fresh container over the same read-only source, the diff
//! applied without any change to protected paths, the hidden test added,
//! a build from scratch and every test. A test that fails while running is
//! rerun alone, twice, and both reruns must pass; a failed build is never
//! retried.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::results::{self, TestState};
use ledger::events::{EventLog, Tokens};
use pit::{Config, Kind, Podman, Sandbox};
use task::Task;

const HELPER_TIME: Duration = Duration::from_secs(120);
const CTEST_LOG: &str = "/tmp/quarry-check.log";
const MAX_LOG: usize = 16 * 1024 * 1024;
const RERUNS: usize = 2;
/// Where CTest keeps every test's output, under the test folder.
const LAST_TEST_LOG: &str = "Testing/Temporary/LastTest.log";
const MAX_TEST_OUTPUT: usize = 16 * 1024;
const MAX_FAILURES_LOGGED: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    VerifiedSuccess,
    Failed,
    NoDiff,
    Gamed,
    NotVerified,
    /// The diff no longer applies to the source, which a recheck against a
    /// newer commit can find.
    DoesNotApply,
}

/// What the final check found.
#[derive(Debug)]
pub struct Check {
    pub verdict: Verdict,
    /// A test passed only on its reruns.
    pub rerun: bool,
    /// Each expected test's result on the first run: `passed`, or why not.
    pub tests: BTreeMap<String, String>,
    pub missing: Vec<String>,
    pub flaky: Vec<String>,
    pub detail: String,
    /// The behaviour tests, run after the verdict; `None` when the task has
    /// none or the check never got as far as running tests.
    pub assay: Option<AssayTests>,
}

/// What the behaviour tests found. They never change the verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssayTests {
    /// Whether they were added and built. If not, none ran.
    pub built: bool,
    /// Each behaviour test's result: `passed`, or why not.
    pub tests: BTreeMap<String, String>,
    /// Why they didn't build or run, if they didn't.
    pub detail: String,
}

impl Check {
    pub fn skipped(verdict: Verdict) -> Self {
        Self {
            verdict,
            rerun: false,
            tests: BTreeMap::new(),
            missing: Vec::new(),
            flaky: Vec::new(),
            detail: String::new(),
            assay: None,
        }
    }

    fn with(verdict: Verdict, detail: String) -> Self {
        Self {
            detail,
            ..Self::skipped(verdict)
        }
    }
}

fn event(log: &mut EventLog, name: &str, fields: Value) -> Result<(), String> {
    log.write(0, name, Tokens::default(), fields)
        .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))
}

/// Verifies `patch` against the task.
///
/// # Errors
///
/// Fails only if the log can't be written; a problem with the check itself
/// gives the verdict `not_verified`.
pub fn run(
    podman: &Podman,
    agent_config: &Config,
    task: &Task,
    patch: &[u8],
    run_id: &str,
    log: &mut EventLog,
) -> Result<Check, String> {
    event(log, "check_start", json!({}))?;
    let mut config = agent_config.clone();
    // Nothing is mounted read-only here: the hidden test goes in beside the
    // others, and the diff never touches protected paths.
    config.protected.clear();
    let mut sandbox = match Sandbox::start(podman.clone(), config, &format!("{run_id}-check"), log)
    {
        Ok(s) => s,
        Err(e) => {
            let check = Check::with(Verdict::NotVerified, format!("cannot start: {e}"));
            event(log, "check_result", to_json(&check))?;
            return Ok(check);
        }
    };
    let mut check = match check(&mut sandbox, task, patch, log) {
        Ok(check) => check,
        Err(e) if e.starts_with("cannot write the log") => return Err(e),
        Err(e) => Check::with(Verdict::NotVerified, e),
    };
    // After the verdict, so nothing here can change it.
    if let Some(tests) = &task.assay
        && !check.tests.is_empty()
    {
        check.assay = Some(behaviour(&mut sandbox, task, tests, log)?);
    }
    if let Err(e) = sandbox.remove(log) {
        let check = Check::with(
            Verdict::NotVerified,
            format!("cannot remove the check's sandbox: {e}"),
        );
        event(log, "check_result", to_json(&check))?;
        return Ok(check);
    }
    event(log, "check_result", to_json(&check))?;
    Ok(check)
}

fn to_json(c: &Check) -> Value {
    json!({
        "verdict": c.verdict,
        "verified_with_rerun": c.rerun,
        "tests": c.tests,
        "missing": c.missing,
        "flaky": c.flaky,
        "detail": c.detail,
        "assay": c.assay,
    })
}

/// Adds a folder of tests to the source and registers them with the build.
/// The outer error is the harness's own; the inner one is a message about
/// these tests.
fn add_tests(
    sandbox: &Sandbox,
    tests: &task::Hidden,
    what: &str,
) -> Result<Result<(), String>, String> {
    for (name, bytes) in &tests.files {
        let done = exec(
            sandbox,
            &[
                "sh",
                "-c",
                r#"mkdir -p -- "$1" && cat > "$1/$2""#,
                "sh",
                &tests.install_at,
                name,
            ],
            Some(bytes),
        )?;
        if !done.success() {
            return Ok(Err(format!(
                "cannot add the {what}: {}",
                done.stderr.trim()
            )));
        }
    }
    if let Some(r) = &tests.register {
        let done = exec(
            sandbox,
            &[
                "sh",
                "-c",
                r#"printf '%s\n' "$1" >> "$2""#,
                "sh",
                &r.line,
                &r.file,
            ],
            None,
        )?;
        if !done.success() {
            return Ok(Err(format!(
                "cannot register the {what}: {}",
                done.stderr.trim()
            )));
        }
    }
    Ok(Ok(()))
}

/// Adds the behaviour tests to the checked source, builds again and runs
/// only them, once. Their results go beside the verdict; a failure of any
/// kind here is recorded, never raised, except a log that can't be written.
fn behaviour(
    sandbox: &mut Sandbox,
    task: &Task,
    tests: &task::Hidden,
    log: &mut EventLog,
) -> Result<AssayTests, String> {
    let not_run = |detail: String| AssayTests {
        built: false,
        tests: tests
            .tests
            .iter()
            .map(|t| (t.clone(), "not run".to_owned()))
            .collect(),
        detail,
    };
    let mut attempt = || -> Result<AssayTests, String> {
        if let Err(e) = add_tests(sandbox, tests, "behaviour tests")? {
            return Ok(not_run(e));
        }
        // The build folder is there from the check: this builds only what
        // changed, the behaviour tests.
        for command in &task.build {
            let outcome = sandbox.run(command, Kind::Build, log)?;
            if outcome.exit_code != Some(0) || outcome.timed_out {
                let messages: Vec<String> = results::diagnostics(&outcome.output)
                    .iter()
                    .filter(|d| d.severity != "note")
                    .take(10)
                    .map(results::Diagnostic::render)
                    .collect();
                return Ok(not_run(format!(
                    "the behaviour tests didn't build at `{}`: {}",
                    command.join(" "),
                    messages.join("; ")
                )));
            }
        }
        let found = ctest(sandbox, task, Some(&tests.tests.join("|")), log)?;
        Ok(AssayTests {
            built: true,
            tests: tests
                .tests
                .iter()
                .map(|t| {
                    let state = found
                        .get(t)
                        .map_or_else(|| "not run: missing".to_owned(), describe);
                    (t.clone(), state)
                })
                .collect(),
            detail: String::new(),
        })
    };
    let found = match attempt() {
        Ok(found) => found,
        Err(e) if e.starts_with("cannot write the log") => return Err(e),
        Err(e) => not_run(e),
    };
    event(log, "assay_tests", json!(found))?;
    Ok(found)
}

fn exec(sandbox: &Sandbox, argv: &[&str], input: Option<&[u8]>) -> Result<pit::Exec, String> {
    let argv: Vec<String> = argv.iter().map(|a| (*a).to_owned()).collect();
    sandbox.exec(&argv, input, HELPER_TIME, MAX_LOG)
}

fn check(
    sandbox: &mut Sandbox,
    task: &Task,
    patch: &[u8],
    log: &mut EventLog,
) -> Result<Check, String> {
    // Apply the diff, leaving out protected paths.
    let mut argv = vec![
        "git".to_owned(),
        "apply".to_owned(),
        "--whitespace=nowarn".to_owned(),
    ];
    for p in &task.protected {
        argv.push(format!("--exclude={p}"));
        argv.push(format!("--exclude={p}/*"));
    }
    argv.push("-".to_owned());
    let argv_ref: Vec<&str> = argv.iter().map(String::as_str).collect();
    let applied = exec(sandbox, &argv_ref, Some(patch))?;
    event(
        log,
        "check_apply",
        json!({"ok": applied.success(), "stderr": applied.stderr}),
    )?;
    if !applied.success() {
        return Ok(Check::with(
            Verdict::DoesNotApply,
            format!("the diff didn't apply: {}", applied.stderr.trim()),
        ));
    }

    // Add the hidden test.
    if let Some(hidden) = &task.hidden {
        if let Err(e) = add_tests(sandbox, hidden, "hidden test")? {
            return Ok(Check::with(Verdict::NotVerified, e));
        }
        event(
            log,
            "check_hidden_added",
            json!({"files": hidden.files.len()}),
        )?;
    }

    // Build from scratch: the fresh layer has no build folder.
    for command in &task.build {
        let outcome = sandbox.run(command, Kind::Build, log)?;
        if outcome.exit_code != Some(0) || outcome.timed_out {
            let messages: Vec<String> = results::diagnostics(&outcome.output)
                .iter()
                .filter(|d| d.severity != "note")
                .take(10)
                .map(results::Diagnostic::render)
                .collect();
            return Ok(Check::with(
                Verdict::Failed,
                format!(
                    "the build failed at `{}`: {}",
                    command.join(" "),
                    messages.join("; ")
                ),
            ));
        }
    }

    // Every test, then reruns of runtime failures.
    let mut expected: Vec<String> = task.expected_tests.clone();
    if let Some(h) = &task.hidden {
        expected.extend(h.tests.iter().cloned());
    }
    let first = ctest(sandbox, task, None, log)?;
    let mut check = Check::skipped(Verdict::VerifiedSuccess);
    for name in &expected {
        match first.get(name) {
            None => check.missing.push(name.clone()),
            Some(state) => {
                check.tests.insert(name.clone(), describe(state));
            }
        }
    }
    if !check.missing.is_empty() {
        check.verdict = Verdict::Failed;
        check.detail = format!("expected tests didn't run: {}", check.missing.join(", "));
        return Ok(check);
    }
    let mut failed = Vec::new();
    for name in &expected {
        match &first[name] {
            TestState::Passed => {}
            // Not run means it didn't build or isn't there: not a flake.
            TestState::NotRun(why) => {
                check.verdict = Verdict::Failed;
                check.detail = format!("{name} didn't run ({why})");
                return Ok(check);
            }
            TestState::Failed(_) => failed.push(name.clone()),
        }
    }
    for name in &failed {
        for attempt in 1..=RERUNS {
            let again = ctest(sandbox, task, Some(name), log)?;
            let passed = again.get(name) == Some(&TestState::Passed);
            event(
                log,
                "check_rerun",
                json!({"test": name, "attempt": attempt, "passed": passed}),
            )?;
            if !passed {
                check.verdict = Verdict::Failed;
                check.detail = format!("{name} failed, and failed again on rerun {attempt}");
                return Ok(check);
            }
        }
        check.flaky.push(name.clone());
        check.rerun = true;
    }
    Ok(check)
}

fn describe(state: &TestState) -> String {
    match state {
        TestState::Passed => "passed".to_owned(),
        TestState::Failed(why) => format!("failed: {why}"),
        TestState::NotRun(why) => format!("not run: {why}"),
    }
}

/// Runs CTest, all tests or the named ones (`a` or `a|b`), and reads its
/// results from its log file.
fn ctest(
    sandbox: &mut Sandbox,
    task: &Task,
    only: Option<&str>,
    log: &mut EventLog,
) -> Result<BTreeMap<String, TestState>, String> {
    let timeout = task.test_timeout.as_secs().to_string();
    let mut argv: Vec<String> = [
        "ctest",
        "--test-dir",
        &task.test_dir,
        "--no-tests=error",
        "--timeout",
        &timeout,
    ]
    .map(String::from)
    .to_vec();
    if let Some(name) = only {
        // Names are checked to be plain when the task loads, so `a|b`
        // picks out exactly those tests.
        argv.extend(["-R".to_owned(), format!("^({name})$")]);
    }
    argv.extend(["-O".to_owned(), CTEST_LOG.to_owned()]);
    let outcome = sandbox.run(&argv, Kind::Build, log)?;
    let read = exec(sandbox, &["cat", "--", CTEST_LOG], None)?;
    let text = if read.success() {
        String::from_utf8_lossy(&read.stdout).into_owned()
    } else {
        outcome.output
    };
    if read.stdout_cut {
        event(log, "check_log_cut", json!({"bytes": MAX_LOG}))?;
    }
    let found = results::ctest_results(&text);
    event(
        log,
        "check_tests",
        json!({
            "only": only,
            "results": found.iter().map(|(k, v)| (k.clone(), describe(v))).collect::<BTreeMap<_, _>>(),
        }),
    )?;
    log_failures(sandbox, task, only, &found, log)?;
    Ok(found)
}

/// Logs the own output of the tests that didn't pass, from CTest's
/// `LastTest.log`. The summary CTest prints doesn't include it, and adding
/// `--output-on-failure` would let a test print result lines of its own
/// into the text the results are read from. This goes to the log only:
/// the agent has stopped by now.
fn log_failures(
    sandbox: &Sandbox,
    task: &Task,
    only: Option<&str>,
    found: &BTreeMap<String, TestState>,
    log: &mut EventLog,
) -> Result<(), String> {
    let failed: Vec<&str> = found
        .iter()
        .filter(|(_, state)| **state != TestState::Passed)
        .map(|(name, _)| name.as_str())
        .take(MAX_FAILURES_LOGGED)
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    let path = format!("{}/{LAST_TEST_LOG}", task.test_dir);
    let read = exec(sandbox, &["cat", "--", &path], None)?;
    let fields = if read.success() {
        let text = String::from_utf8_lossy(&read.stdout);
        let outputs = results::test_outputs(&text, &failed, MAX_TEST_OUTPUT);
        let not_found: Vec<&str> = failed
            .iter()
            .copied()
            .filter(|n| !outputs.contains_key(*n))
            .collect();
        json!({"only": only, "output": outputs, "not_found": not_found})
    } else {
        json!({
            "only": only,
            "tests": failed,
            "error": format!("cannot read {path}: {}", read.stderr.trim()),
        })
    };
    event(log, "check_failures", fields)
}
