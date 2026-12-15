//! Running a task's tests, for either build system: which commands to run,
//! and how to read their results. The agent's `run_tests` and the final check
//! both use it, so they can't disagree about what passed.

use std::collections::{BTreeMap, BTreeSet};

use crate::results::{self, TestState};
use pit::Outcome;
use task::{Task, Tests};

/// Who runs the tests.
#[derive(Debug, Clone, Copy)]
pub enum Who<'a> {
    Agent,
    /// The final check: every test, or only the named ones.
    Check {
        only: Option<&'a [String]>,
    },
}

/// One command, and the file its results are read from afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub argv: Vec<String>,
    pub log: String,
}

/// Builds and runs one gbuild test program. The log is removed first: the
/// source's finished build holds an old one, which must not be read as this
/// run's. Arguments: log, seconds, program, and a test's name or nothing.
const GBUILD_SCRIPT: &str = r#"rm -f -- "$1" && exec timeout -k 10 "$2" make "CppunitTest_$3" ${4:+"CPPUNIT_TEST_NAME=$4"}"#;

/// The commands that run `task`'s tests, in order.
pub fn steps(task: &Task, who: Who) -> Vec<Step> {
    let seconds = task.test_timeout.as_secs().to_string();
    match &task.tests {
        Tests::Ctest { dir } => {
            let mut argv = vec!["ctest", "--test-dir", dir, "--no-tests=error"];
            let mut named = None;
            let log = match who {
                Who::Agent => {
                    argv.push("--output-on-failure");
                    "/tmp/quarry-ctest.log"
                }
                Who::Check { only } => {
                    argv.extend(["--timeout", &seconds]);
                    // Names are checked to be plain when the task loads, so
                    // `a|b` picks out exactly those tests.
                    named = only.map(|names| format!("^({})$", names.join("|")));
                    "/tmp/quarry-check.log"
                }
            };
            if let Some(pattern) = &named {
                argv.extend(["-R", pattern]);
            }
            argv.extend(["-O", log]);
            vec![Step {
                argv: argv.into_iter().map(str::to_owned).collect(),
                log: log.to_owned(),
            }]
        }
        Tests::Gbuild { programs } => {
            let only = match who {
                Who::Agent => None,
                Who::Check { only } => only,
            };
            // Several names are separated by spaces. A program that has none
            // of them says so and runs nothing.
            let names = only.map(|names| names.join(" ")).unwrap_or_default();
            programs
                .iter()
                .map(|program| {
                    let log = format!("workdir/CppunitTest/{program}.test.log");
                    let argv = [
                        "sh",
                        "-c",
                        GBUILD_SCRIPT,
                        "sh",
                        &log,
                        &seconds,
                        program,
                        &names,
                    ];
                    Step {
                        argv: argv.into_iter().map(str::to_owned).collect(),
                        log,
                    }
                })
                .collect()
        }
    }
}

/// Reads one step's results. `log` is its log file, or `None` if there is
/// none, as when the build failed before any test ran.
pub fn read(task: &Task, log: Option<&str>, outcome: &Outcome) -> BTreeMap<String, TestState> {
    match &task.tests {
        Tests::Ctest { .. } => results::ctest_results(log.unwrap_or(&outcome.output)),
        Tests::Gbuild { .. } => {
            // `timeout` exits with 124, or 137 when it had to kill.
            let timed_out = outcome.timed_out || matches!(outcome.exit_code, Some(124 | 137));
            cppunit_results(
                log.unwrap_or_default(),
                outcome.exit_code == Some(0) && !timed_out,
                timed_out,
            )
        }
    }
}

/// Adds a step's results to those so far. Two programs can have a test of
/// the same name, and then a failure counts.
pub fn merge(all: &mut BTreeMap<String, TestState>, more: BTreeMap<String, TestState>) {
    for (name, state) in more {
        let entry = all.entry(name).or_insert_with(|| state.clone());
        if *entry == TestState::Passed {
            *entry = state;
        }
    }
}

const RUN: &str = "[_RUN_____] ";
const FINISHED: &str = " finished in: ";
const FAILED: &str = "Test name: ";

/// Reads LibreOffice's test runner's log. Each test prints `[_RUN_____] NAME`
/// and `NAME finished in: 3ms`, the second even when it failed. A failed
/// test is named again at the end, after `Test name: `, and the program then
/// ends with an error.
///
/// The tested code prints into the same log, so it could imitate a line. A
/// test only passes if the program's exit code agrees: 0 needs the runner's
/// last line, `OK (N)`, to count the tests seen, and an error needs a failed
/// test to explain it.
pub fn cppunit_results(log: &str, ok: bool, timed_out: bool) -> BTreeMap<String, TestState> {
    let mut found: BTreeMap<String, TestState> = BTreeMap::new();
    let mut running: Option<&str> = None;
    let mut started = 0usize;
    let mut failed = BTreeSet::new();
    let unfinished = || {
        TestState::Failed(
            if timed_out {
                "Timeout"
            } else {
                "didn't finish"
            }
            .to_owned(),
        )
    };
    let mut set = |name: &str, state: TestState| {
        let mut one = BTreeMap::new();
        one.insert(short_name(name), state);
        merge(&mut found, one);
    };
    for line in log.lines() {
        if let Some(name) = line.strip_prefix(RUN) {
            if let Some(before) = running.replace(name) {
                set(before, unfinished());
            }
            started += 1;
        } else if let Some((name, _)) = line.split_once(FINISHED)
            && running == Some(name)
        {
            set(name, TestState::Passed);
            running = None;
        } else if let Some(name) = line.strip_prefix(FAILED) {
            failed.insert(short_name(name));
        }
    }
    if let Some(name) = running {
        set(name, unfinished());
    }
    for name in &failed {
        if let Some(state) = found.get_mut(name)
            && *state == TestState::Passed
        {
            *state = TestState::Failed("Failed".to_owned());
        }
    }
    let explained = found.values().any(|s| matches!(s, TestState::Failed(_)));
    let last = log.lines().rev().find(|l| !l.trim().is_empty());
    let problem = if ok {
        (last != Some(format!("OK ({started})").as_str()))
            .then_some("the test program's summary doesn't match its tests")
    } else {
        (!explained).then_some("the test program ended with an error")
    };
    if let Some(problem) = problem {
        for state in found.values_mut().filter(|s| **s == TestState::Passed) {
            *state = TestState::Failed(problem.to_owned());
        }
    }
    found
}

/// `(anonymous namespace)::ZCodecTest::testX` is `ZCodecTest::testX`: the
/// class and the method, which is how tasks name a test.
fn short_name(name: &str) -> String {
    let mut parts = name.trim().rsplitn(3, "::");
    match (parts.next(), parts.next()) {
        (Some(method), Some(class)) => format!("{class}::{method}"),
        _ => name.trim().to_owned(),
    }
}

/// What the named tests printed, from a step's log, each cut to `max` bytes.
pub fn cppunit_outputs(log: &str, names: &[&str], max: usize) -> BTreeMap<String, String> {
    let mut outputs: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<(String, &str)> = None;
    for line in log.lines() {
        if let Some(full) = line.strip_prefix(RUN) {
            let name = short_name(full);
            current = names.contains(&name.as_str()).then_some((name, full));
        } else if let Some((name, full)) = &current {
            if line.split_once(FINISHED).is_some_and(|(n, _)| n == *full) {
                current = None;
            } else {
                let text = outputs.entry(name.clone()).or_default();
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    for text in outputs.values_mut() {
        *text = results::cut_middle(text, max);
    }
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // From LibreOffice's own runs: the old code with the hidden test added.
    const FAILING: &str = "\
[_RUN_____] (anonymous namespace)::ZCodecTest::testMakeDummyFile
(anonymous namespace)::ZCodecTest::testMakeDummyFile finished in: 0ms
[_RUN_____] (anonymous namespace)::ZCodecTest::testSmallOutputBuffer
/w/tools/qa/cppunit/test_zcodec.cxx:142:(anonymous namespace)::ZCodecTest::testSmallOutputBuffer
equality assertion failed
- Expected: 100000
- Actual  : 49152

(anonymous namespace)::ZCodecTest::testSmallOutputBuffer finished in: 4ms
test_zcodec.cxx:142:Assertion
Test name: (anonymous namespace)::ZCodecTest::testSmallOutputBuffer
equality assertion failed
- Expected: 100000
- Actual  : 49152

Failures !!!
Run: 2   Failure total: 1   Failures: 1   Errors: 0
";
    const PASSING: &str = "\
[_RUN_____] tools_urlobj::urlobjTest::testParseSmart
tools_urlobj::urlobjTest::testParseSmart finished in: 0ms
OK (1)
";

    fn failed(why: &str) -> TestState {
        TestState::Failed(why.to_owned())
    }

    #[test]
    fn a_failed_test_also_prints_finished() {
        let r = cppunit_results(FAILING, false, false);
        assert_eq!(r.len(), 2);
        assert_eq!(r["ZCodecTest::testMakeDummyFile"], TestState::Passed);
        assert_eq!(r["ZCodecTest::testSmallOutputBuffer"], failed("Failed"));
        let r = cppunit_results(PASSING, true, false);
        assert_eq!(r["urlobjTest::testParseSmart"], TestState::Passed);
    }

    #[test]
    fn the_exit_code_and_summary_must_agree_with_the_tests() {
        // An error nothing explains, as when the program crashes at its end.
        let r = cppunit_results(PASSING, false, false);
        assert_eq!(
            r["urlobjTest::testParseSmart"],
            failed("the test program ended with an error")
        );
        // A program that stopped early but exited with 0, or printed a
        // test's lines itself.
        for log in [
            PASSING.replace("OK (1)\n", ""),
            PASSING.replace("OK (1)", "OK (2)"),
            format!("[_RUN_____] A::b\nA::b finished in: 0ms\n{PASSING}"),
        ] {
            let r = cppunit_results(&log, true, false);
            assert!(r.values().all(|s| *s != TestState::Passed), "{log}{r:?}");
        }
    }

    #[test]
    fn a_test_that_never_finished_is_the_one_that_failed() {
        let log =
            "[_RUN_____] A::first\nA::first finished in: 0ms\n[_RUN_____] A::hangs\nsome output\n";
        let r = cppunit_results(log, false, true);
        assert_eq!(r["A::first"], TestState::Passed);
        assert_eq!(r["A::hangs"], failed("Timeout"));
        let r = cppunit_results(log, false, false);
        assert_eq!(r["A::hangs"], failed("didn't finish"));
        assert!(cppunit_results("", false, false).is_empty());
        let none = "Fatal error: CPPUNIT_TEST_NAME contains no valid tests\n";
        assert!(cppunit_results(none, false, false).is_empty());
    }

    #[test]
    fn a_failure_wins_when_programs_share_a_name() {
        let one = |s: TestState| BTreeMap::from([("Test::testX".to_owned(), s)]);
        for (a, b) in [
            (TestState::Passed, failed("Failed")),
            (failed("Failed"), TestState::Passed),
        ] {
            let mut all = one(a);
            merge(&mut all, one(b));
            assert_eq!(all["Test::testX"], failed("Failed"));
        }
    }

    #[test]
    fn gives_a_failed_tests_own_output() {
        let out = cppunit_outputs(FAILING, &["ZCodecTest::testSmallOutputBuffer"], 1000);
        assert_eq!(out.len(), 1);
        let text = &out["ZCodecTest::testSmallOutputBuffer"];
        assert!(text.contains("- Actual  : 49152"), "{text}");
        assert!(
            !text.contains("Failures !!!") && !text.contains("DummyFile"),
            "{text}"
        );
    }

    fn task(extra: serde_json::Value) -> Task {
        let mut value = json!({
            "id": "t", "source": "/s", "image": "i", "statement": "Fix.",
            "build": [["make"]],
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        Task::from_value(value).unwrap()
    }

    #[test]
    fn ctest_commands_are_the_ones_earlier_stages_used() {
        let t = task(json!({"test_dir": "b", "expected_tests": ["x"], "test_timeout_seconds": 60}));
        let s = steps(&t, Who::Agent);
        assert_eq!(
            s[0].argv.join(" "),
            "ctest --test-dir b --no-tests=error --output-on-failure -O /tmp/quarry-ctest.log"
        );
        let names = ["x".to_owned(), "y".to_owned()];
        let s = steps(&t, Who::Check { only: Some(&names) });
        assert_eq!(
            s[0].argv.join(" "),
            "ctest --test-dir b --no-tests=error --timeout 60 -R ^(x|y)$ -O /tmp/quarry-check.log"
        );
    }

    #[test]
    fn gbuild_runs_each_program_with_its_own_log() {
        let t = task(json!({
            "build_system": "gbuild", "test_programs": ["tools_test", "svl_qa"],
            "expected_tests": ["A::b"],
        }));
        let s = steps(&t, Who::Agent);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].log, "workdir/CppunitTest/tools_test.test.log");
        assert_eq!(s[1].argv[4..], [s[1].log.as_str(), "300", "svl_qa", ""]);
        let only = ["A::b".to_owned(), "C::d".to_owned()];
        let s = steps(&t, Who::Check { only: Some(&only) });
        assert_eq!(s[0].argv.last().unwrap(), "A::b C::d");
    }
}
