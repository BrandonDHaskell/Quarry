//! Notices an agent that keeps repeating itself: the same action three
//! times in a row, the same edit applied and undone twice, or the same build
//! errors three builds in a row.

use std::collections::HashMap;

use serde_json::Value;

const SAME_ACTION: usize = 3;
/// An edit applied, undone, applied again and undone again is three
/// reversals of the same pair.
const REVERSALS: u32 = 3;
const SAME_BUILD_ERRORS: usize = 3;

#[derive(Default)]
pub struct Stuck {
    last_action: Option<String>,
    same_action: usize,
    /// Each applied edit, by file, old text and new text.
    edits: HashMap<(String, String, String), u32>,
    undone: HashMap<(String, String, String), u32>,
    last_build: Option<String>,
    same_build: usize,
}

impl Stuck {
    /// Records a tool call. Returns how the agent is stuck, if it is.
    pub fn action(&mut self, name: &str, arguments: &str) -> Option<String> {
        // Reparsing ignores differences in spacing and key order.
        let arguments = serde_json::from_str::<Value>(arguments)
            .map(|v| canonical(&v))
            .unwrap_or_else(|_| arguments.to_owned());
        let signature = format!("{name} {arguments}");
        if self.last_action.as_deref() == Some(signature.as_str()) {
            self.same_action += 1;
        } else {
            self.last_action = Some(signature);
            self.same_action = 1;
        }
        (self.same_action >= SAME_ACTION)
            .then(|| format!("the same {name} call {SAME_ACTION} times in a row"))
    }

    /// Records an applied edit.
    pub fn edit(&mut self, path: &str, old: &str, new: &str) -> Option<String> {
        let inverse = (path.to_owned(), new.to_owned(), old.to_owned());
        let undoes = self.edits.get(&inverse).copied().unwrap_or(0) > 0;
        *self
            .edits
            .entry((path.to_owned(), old.to_owned(), new.to_owned()))
            .or_default() += 1;
        if !undoes {
            return None;
        }
        // One key for the pair, whichever way round it went.
        let pair = if old <= new {
            (path.to_owned(), old.to_owned(), new.to_owned())
        } else {
            inverse
        };
        let count = self.undone.entry(pair).or_default();
        *count += 1;
        (*count >= REVERSALS).then(|| format!("the same edit to {path} applied and undone twice"))
    }

    /// Records a build: the rendered errors, or `None` if it succeeded.
    pub fn build(&mut self, errors: Option<String>) -> Option<String> {
        let Some(errors) = errors else {
            self.last_build = None;
            self.same_build = 0;
            return None;
        };
        if self.last_build.as_deref() == Some(errors.as_str()) {
            self.same_build += 1;
        } else {
            self.last_build = Some(errors);
            self.same_build = 1;
        }
        (self.same_build >= SAME_BUILD_ERRORS)
            .then(|| format!("the same build errors {SAME_BUILD_ERRORS} builds in a row"))
    }
}

/// JSON with object keys sorted, so equal values print the same.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&map[k])))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_action_three_times_in_a_row() {
        let mut s = Stuck::default();
        assert_eq!(s.action("view_file", r#"{"path":"a"}"#), None);
        assert_eq!(s.action("view_file", r#"{ "path" : "a" }"#), None);
        assert!(s.action("view_file", r#"{"path":"a"}"#).is_some());

        let mut s = Stuck::default();
        s.action("build", "{}");
        s.action("build", "{}");
        s.action("run_tests", "{}");
        assert_eq!(s.action("build", "{}"), None, "the run was broken");
        let mut s = Stuck::default();
        s.action("search", r#"{"mode":"text","pattern":"x"}"#);
        s.action("search", r#"{"pattern":"x","mode":"text"}"#);
        assert!(
            s.action("search", r#"{"pattern":"x","mode":"text"}"#)
                .is_some()
        );
    }

    #[test]
    fn an_edit_applied_and_undone_twice() {
        let mut s = Stuck::default();
        assert_eq!(s.edit("f", "a", "b"), None);
        assert_eq!(s.edit("f", "b", "a"), None);
        assert_eq!(s.edit("f", "a", "b"), None);
        assert!(s.edit("f", "b", "a").is_some());

        // Different edits never count.
        let mut s = Stuck::default();
        for n in 0..10 {
            assert_eq!(s.edit("f", &n.to_string(), &(n + 1).to_string()), None);
        }
    }

    #[test]
    fn the_same_build_errors_three_times() {
        let mut s = Stuck::default();
        let e = || Some("a.cpp:1:1: error: x".to_owned());
        assert_eq!(s.build(e()), None);
        assert_eq!(s.build(e()), None);
        assert!(s.build(e()).is_some());

        let mut s = Stuck::default();
        s.build(e());
        s.build(e());
        s.build(None);
        assert_eq!(s.build(e()), None, "a good build resets the count");
        s.build(Some("other".to_owned()));
        assert_eq!(s.build(e()), None);
    }
}
