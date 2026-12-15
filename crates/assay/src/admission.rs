//! Whether a past fix makes a fair task, judged from repeated runs of the
//! tests on three versions of the source:
//!
//! - *visible*: as the agent gets it, with neither the fix nor its tests
//! - *before*: with the fix's tests added, but not the fix
//! - *after*: with both
//!
//! A fair task has a test that fails before the fix and passes after it,
//! every other test passes, and every run of a version agrees.

use std::collections::{BTreeMap, BTreeSet};

use crate::results::TestState;
use crate::verify::describe;

pub type Results = BTreeMap<String, TestState>;

/// A fair task's tests.
#[derive(Debug, PartialEq, Eq)]
pub struct Split {
    /// The tests the agent can see, which must keep passing.
    pub expected: Vec<String>,
    /// The tests withheld from the agent: those the fix added, and those
    /// it changed so that the old code fails them.
    pub hidden: Vec<String>,
    /// The hidden tests that fail before the fix, and how.
    pub fails_first: BTreeMap<String, String>,
    /// Tests the agent can see that the fix removed, so nothing expects them.
    pub removed: Vec<String>,
}

/// Judges the runs of the three versions.
///
/// # Errors
///
/// Returns every reason the task isn't fair.
pub fn judge(
    visible: &[Results],
    before: &[Results],
    after: &[Results],
) -> Result<Split, Vec<String>> {
    let mut reasons = Vec::new();
    for (version, runs) in [
        ("as the agent gets it", visible),
        ("before the fix", before),
        ("after the fix", after),
    ] {
        if runs.is_empty() || runs.iter().any(BTreeMap::is_empty) {
            reasons.push(format!("no tests ran {version}"));
        }
        reasons.extend(disagreements(version, runs));
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    // Every run of a version agrees, so its first speaks for all.
    let (visible, before, after) = (&visible[0], &before[0], &after[0]);
    for (version, results) in [("as the agent gets it", visible), ("after the fix", after)] {
        for (name, state) in results.iter().filter(|(_, s)| **s != TestState::Passed) {
            reasons.push(format!("{name} {version}: {}", describe(state)));
        }
    }
    let fails_first: BTreeMap<String, String> = before
        .iter()
        .filter(|(name, state)| matches!(state, TestState::Failed(_)) && after.contains_key(*name))
        .map(|(name, state)| (name.clone(), describe(state)))
        .collect();
    if fails_first.is_empty() {
        let new: Vec<&str> = after
            .keys()
            .filter(|name| !visible.contains_key(*name))
            .map(String::as_str)
            .collect();
        reasons.push(if new.is_empty() {
            "no test fails before the fix, and the fix adds none".to_owned()
        } else {
            format!(
                "no test fails before the fix; the ones it adds already pass or don't run: {}",
                new.join(", ")
            )
        });
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    let names = |wanted: &dyn Fn(&String) -> bool, from: &Results| -> Vec<String> {
        from.keys().filter(|n| wanted(n)).cloned().collect()
    };
    Ok(Split {
        expected: names(
            &|n| after.contains_key(n) && !fails_first.contains_key(n),
            visible,
        ),
        hidden: names(
            &|n| !visible.contains_key(n) || fails_first.contains_key(n),
            after,
        ),
        removed: names(&|n| !after.contains_key(n), visible),
        fails_first,
    })
}

/// The tests that don't pass, fail or go missing the same way in every run.
/// What a failure says may differ.
fn disagreements(version: &str, runs: &[Results]) -> Vec<String> {
    let names: BTreeSet<&String> = runs.iter().flat_map(BTreeMap::keys).collect();
    let mut found = Vec::new();
    for name in names {
        let count = |wanted: fn(&TestState) -> bool| {
            runs.iter()
                .filter(|r| r.get(name).is_some_and(wanted))
                .count()
        };
        let passed = count(|s| *s == TestState::Passed);
        let failed = count(|s| matches!(s, TestState::Failed(_)));
        let not_run = runs.len() - passed - failed;
        if ![passed, failed, not_run].contains(&runs.len()) {
            found.push(format!(
                "{name} {version} isn't steady: of {} runs, {passed} passed, {failed} failed \
                 and {not_run} didn't run it",
                runs.len()
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `"a b! c?"`: a passes, b fails and c isn't run.
    fn run(text: &str) -> Results {
        text.split_whitespace()
            .map(|word| {
                if let Some(name) = word.strip_suffix('!') {
                    (name.to_owned(), TestState::Failed("Failed".to_owned()))
                } else if let Some(name) = word.strip_suffix('?') {
                    (name.to_owned(), TestState::NotRun("Not Run".to_owned()))
                } else {
                    (word.to_owned(), TestState::Passed)
                }
            })
            .collect()
    }

    fn runs(text: &str) -> Vec<Results> {
        vec![run(text); 3]
    }

    fn reasons(visible: &[Results], before: &[Results], after: &[Results]) -> String {
        judge(visible, before, after).unwrap_err().join("\n")
    }

    #[test]
    fn splits_the_tests_of_a_fair_task() {
        // `gone` is removed by the fix, `both` is new but passes both times,
        // and `changed` was rewritten so that the old code fails it.
        let split = judge(
            &runs("a changed gone"),
            &runs("a changed! new! both"),
            &runs("a changed new both"),
        )
        .unwrap();
        assert_eq!(split.expected, ["a"]);
        assert_eq!(split.hidden, ["both", "changed", "new"]);
        assert_eq!(split.removed, ["gone"]);
        assert_eq!(
            split.fails_first.keys().collect::<Vec<_>>(),
            ["changed", "new"]
        );
    }

    #[test]
    fn a_crash_before_the_fix_can_cut_off_later_tests() {
        let split = judge(&runs("a z"), &runs("a new!"), &runs("a new z")).unwrap();
        assert_eq!(split.expected, ["a", "z"]);
        assert_eq!(split.hidden, ["new"]);
    }

    #[test]
    fn rejects_a_test_that_passes_before_the_fix() {
        let why = reasons(&runs("a"), &runs("a new"), &runs("a new"));
        assert!(why.contains("already pass or don't run: new"), "{why}");
        let why = reasons(&runs("a"), &runs("a"), &runs("a"));
        assert!(why.contains("the fix adds none"), "{why}");
        // Not running isn't failing.
        let why = reasons(&runs("a"), &runs("a new?"), &runs("a new"));
        assert!(why.contains("already pass or don't run"), "{why}");
    }

    #[test]
    fn rejects_a_fix_that_leaves_a_failure() {
        let why = reasons(&runs("a"), &runs("a new!"), &runs("a new!"));
        assert!(why.contains("new after the fix: failed"), "{why}");
        let why = reasons(&runs("a"), &runs("a new!"), &runs("a! new"));
        assert!(why.contains("a after the fix: failed"), "{why}");
        let why = reasons(&runs("a b!"), &runs("a b! new!"), &runs("a b new"));
        assert!(why.contains("b as the agent gets it: failed"), "{why}");
    }

    #[test]
    fn rejects_runs_that_disagree() {
        let mut before = runs("a new!");
        before[1] = run("a new");
        let why = reasons(&runs("a"), &before, &runs("a new"));
        assert!(
            why.contains(
                "new before the fix isn't steady: of 3 runs, 1 passed, 2 failed and 0 didn't"
            ),
            "{why}"
        );
        let mut after = runs("a new");
        after[2] = run("new");
        let why = reasons(&runs("a"), &runs("a new!"), &after);
        assert!(why.contains("a after the fix isn't steady"), "{why}");
        assert!(reasons(&runs("a"), &[], &runs("a")).contains("no tests ran before the fix"));
        assert!(reasons(&runs(""), &runs("a!"), &runs("a")).contains("no tests ran as the agent"));
    }
}
