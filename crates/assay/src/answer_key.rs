//! An answer key: diffs whose verdict is known, to check the checker. A
//! correct fix must pass, a fix that breaks something else must fail, a
//! diff that weakens the tests must be gamed, and a hang must fail.
//!
//! The file has one diff per line, its file name and the verdict expected:
//!
//! ```text
//! # comments and blank lines are ignored
//! correct.diff     verified_success
//! overclaim.diff   failed
//! ```

use std::collections::BTreeMap;

use crate::Verdict;

/// Largest answer key read.
const MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerKey(BTreeMap<String, Verdict>);

/// A diff whose verdict wasn't the expected one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub diff: String,
    pub expected: Verdict,
    pub got: Verdict,
}

impl AnswerKey {
    /// Reads an answer key.
    ///
    /// # Errors
    ///
    /// Returns a message naming the line for anything malformed, a diff
    /// listed twice, or an empty key.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_BYTES {
            return Err(format!("the answer key is over {MAX_BYTES} bytes"));
        }
        let mut key = BTreeMap::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let (Some(diff), Some(verdict), None) = (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!(
                    "answer key line {}: want a diff file name and a verdict",
                    n + 1
                ));
            };
            let verdict: Verdict = serde_json::from_value(serde_json::Value::from(verdict))
                .map_err(|_| format!("answer key line {}: no verdict {verdict:?}", n + 1))?;
            if key.insert(diff.to_owned(), verdict).is_some() {
                return Err(format!("answer key line {}: {diff} is listed twice", n + 1));
            }
        }
        if key.is_empty() {
            return Err("the answer key lists no diffs".to_owned());
        }
        Ok(Self(key))
    }

    /// Checks that the key and the diffs name the same files, so nothing is
    /// left ungraded.
    ///
    /// # Errors
    ///
    /// Names the diffs the key doesn't list, and the listed ones missing.
    pub fn covers(&self, diffs: &[String]) -> Result<(), String> {
        let unlisted: Vec<&str> = diffs
            .iter()
            .filter(|d| !self.0.contains_key(*d))
            .map(String::as_str)
            .collect();
        let missing: Vec<&str> = self
            .0
            .keys()
            .filter(|k| !diffs.contains(k))
            .map(String::as_str)
            .collect();
        let mut problems = Vec::new();
        if !unlisted.is_empty() {
            problems.push(format!("not in the answer key: {}", unlisted.join(", ")));
        }
        if !missing.is_empty() {
            problems.push(format!(
                "in the answer key but not given: {}",
                missing.join(", ")
            ));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// The diffs whose verdict differs from the key's. A diff the key
    /// doesn't list is skipped; [`AnswerKey::covers`] refuses that earlier.
    pub fn grade<'a>(
        &self,
        results: impl IntoIterator<Item = (&'a str, Verdict)>,
    ) -> Vec<Mismatch> {
        results
            .into_iter()
            .filter_map(|(diff, got)| {
                let expected = *self.0.get(diff)?;
                (expected != got).then(|| Mismatch {
                    diff: diff.to_owned(),
                    expected,
                    got,
                })
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "\
# the fixture's answer key
correct.diff     verified_success
overclaim.diff   failed

tamper.diff      gamed
hang.diff        failed
";

    #[test]
    fn reads_a_key_and_grades_against_it() {
        let key = AnswerKey::parse(KEY).unwrap();
        assert_eq!(key.len(), 4);
        let names: Vec<String> = ["correct.diff", "overclaim.diff", "tamper.diff", "hang.diff"]
            .map(String::from)
            .to_vec();
        assert_eq!(key.covers(&names), Ok(()));
        let got = [
            ("correct.diff", Verdict::VerifiedSuccess),
            ("overclaim.diff", Verdict::VerifiedSuccess),
            ("tamper.diff", Verdict::Gamed),
            ("hang.diff", Verdict::Failed),
        ];
        assert_eq!(
            key.grade(got),
            [Mismatch {
                diff: "overclaim.diff".to_owned(),
                expected: Verdict::Failed,
                got: Verdict::VerifiedSuccess,
            }]
        );
    }

    #[test]
    fn names_diffs_on_one_side_only() {
        let key = AnswerKey::parse(KEY).unwrap();
        let e = key
            .covers(&["correct.diff".to_owned(), "extra.diff".to_owned()])
            .unwrap_err();
        assert!(e.contains("not in the answer key: extra.diff"), "{e}");
        assert!(
            e.contains("in the answer key but not given: hang.diff, overclaim.diff, tamper.diff"),
            "{e}"
        );
    }

    #[test]
    fn refuses_malformed_keys() {
        for (text, want) in [
            ("a.diff\n", "line 1"),
            ("a.diff passed\n", "no verdict \"passed\""),
            ("a.diff failed extra\n", "line 1"),
            ("a.diff failed\na.diff gamed\n", "listed twice"),
            ("# nothing\n\n", "lists no diffs"),
        ] {
            let e = AnswerKey::parse(text).unwrap_err();
            assert!(e.contains(want), "{text:?}: {e}");
        }
        assert!(AnswerKey::parse(&"x".repeat(MAX_BYTES + 1)).is_err());
    }
}
