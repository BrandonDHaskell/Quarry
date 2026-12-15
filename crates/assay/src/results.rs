//! Reading build and test output: compiler diagnostics and CTest results.

use std::collections::BTreeMap;

/// One compiler message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub column: Option<u32>,
    pub severity: String,
    pub message: String,
}

impl Diagnostic {
    pub fn render(&self) -> String {
        match self.column {
            Some(c) => format!(
                "{}:{}:{c}: {}: {}",
                self.file, self.line, self.severity, self.message
            ),
            None => format!(
                "{}:{}: {}: {}",
                self.file, self.line, self.severity, self.message
            ),
        }
    }
}

/// Finds GCC- and Clang-style messages: `file:line[:column]: severity: text`.
/// Notes are kept only after an error or warning, as context for it.
pub fn diagnostics(output: &str) -> Vec<Diagnostic> {
    let mut found: Vec<Diagnostic> = Vec::new();
    for line in output.lines() {
        let Some(d) = parse_diagnostic(line) else {
            continue;
        };
        if d.severity == "note" && found.is_empty() {
            continue;
        }
        if !found.contains(&d) {
            found.push(d);
        }
    }
    found
}

fn parse_diagnostic(line: &str) -> Option<Diagnostic> {
    for severity in ["fatal error", "error", "warning", "note"] {
        let marker = format!(": {severity}: ");
        let Some(at) = line.find(&marker) else {
            continue;
        };
        let location = &line[..at];
        let message = line[at + marker.len()..].trim().to_owned();
        let mut parts = location.rsplitn(3, ':');
        let last = parts.next()?;
        let middle = parts.next();
        let first = parts.next();
        let (file, line_no, column) = match (first, middle) {
            (Some(file), Some(l)) => (file, l.parse().ok()?, Some(last.parse().ok()?)),
            (None, Some(file)) => (file, last.parse().ok()?, None),
            _ => return None,
        };
        if file.is_empty() || file.contains(' ') && !file.contains('/') {
            return None;
        }
        return Some(Diagnostic {
            file: file.to_owned(),
            line: line_no,
            column,
            severity: severity.to_owned(),
            message,
        });
    }
    None
}

/// A test's result in one CTest run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestState {
    Passed,
    Failed(String),
    NotRun(String),
}

/// Reads CTest's result lines, such as
/// `1/4 Test #1: sha256 ......   Passed    0.03 sec`.
pub fn ctest_results(output: &str) -> BTreeMap<String, TestState> {
    let mut results = BTreeMap::new();
    for line in output.lines() {
        let Some(at) = line.find("Test #") else {
            continue;
        };
        let rest = &line[at + "Test #".len()..];
        let Some((number, rest)) = rest.split_once(": ") else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some((name, status)) = rest.split_once(' ') else {
            continue;
        };
        let status = status.trim_start_matches([' ', '.']).trim();
        let status = status.trim_start_matches('*');
        // Drop the trailing time, "0.03 sec".
        let status = match status.rfind(" sec") {
            Some(end) => status[..end]
                .trim_end()
                .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
                .trim_end(),
            None => status,
        };
        let state = if status == "Passed" {
            TestState::Passed
        } else if status.starts_with("Not Run") || status.contains("Disabled") {
            TestState::NotRun(status.to_owned())
        } else {
            TestState::Failed(status.to_owned())
        };
        results.insert(name.to_owned(), state);
    }
    results
}

/// Reads each named test's own output from CTest's `LastTest.log`, which
/// keeps every test's output whether or not `--output-on-failure` was given.
/// Each output keeps its first and last `max / 2` bytes.
///
/// The text is the tested code's output, so a test can print lines that
/// look like the log's own markers. That only changes what is logged: the
/// results come from [`ctest_results`] on CTest's summary, never from here.
pub fn test_outputs(log: &str, names: &[&str], max: usize) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut current: Option<&str> = None;
    let mut lines = log.lines();
    while let Some(line) = lines.next() {
        if let Some(name) = testing_line(line) {
            current = names.iter().copied().find(|n| *n == name);
            continue;
        }
        let Some(name) = current else {
            continue;
        };
        if line != "Output:" {
            continue;
        }
        // A line of dashes, then the output up to CTest's end marker.
        lines.next();
        let mut output = String::new();
        for line in lines.by_ref() {
            if line == "<end of output>" {
                break;
            }
            output.push_str(line);
            output.push('\n');
        }
        found.insert(name.to_owned(), cut_middle(&output, max));
        current = None;
    }
    found
}

/// The name in a `LastTest.log` block header, `2/4 Testing: name`.
fn testing_line(line: &str) -> Option<&str> {
    let (count, name) = line.split_once(" Testing: ")?;
    let (done, total) = count.split_once('/')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(done) && digits(total)).then_some(name)
}

/// Keeps the first and last `max / 2` bytes of `text`, on character
/// boundaries, with a note of how much was left out.
pub(crate) fn cut_middle(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut head = max / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - max / 2;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[... {} bytes left out ...]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_compiler_messages() {
        let out = "\
[1/3] Building CXX object CMakeFiles/p.dir/src/main.cpp.o
FAILED: CMakeFiles/p.dir/src/main.cpp.o
/w/src/main.cpp: In function 'int main()':
/w/src/main.cpp:12:5: error: 'foo' was not declared in this scope
   12 |     foo();
src/util.hpp:3:1: note: declared here
src/a.cpp:7: warning: unused variable 'x' [-Wunused-variable]
/usr/bin/ld: main.o: undefined reference to `bar'
In file included from x.cpp:1: fatal error: missing.h: No such file or directory
ninja: build stopped: subcommand failed.
";
        let d = diagnostics(out);
        assert_eq!(d.len(), 3, "{d:?}");
        assert_eq!(
            d[0].render(),
            "/w/src/main.cpp:12:5: error: 'foo' was not declared in this scope"
        );
        assert_eq!(d[1].severity, "note");
        assert_eq!(
            d[2].render(),
            "src/a.cpp:7: warning: unused variable 'x' [-Wunused-variable]"
        );
    }

    #[test]
    fn a_note_before_any_error_is_dropped_and_repeats_are_merged() {
        let out = "a.cpp:1:1: note: x\nb.cpp:2:3: error: y\nb.cpp:2:3: error: y\n";
        let d = diagnostics(out);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].file, "b.cpp");
    }

    #[test]
    fn reads_ctest_results() {
        let out = "\
Test project /w/build
    Start 1: sha256
1/6 Test #1: sha256 ...........................   Passed    0.03 sec
    Start 2: process
2/6 Test #2: process ..........................***Failed    0.00 sec
3/6 Test #3: slow .............................***Timeout  10.01 sec
4/6 Test #4: crash ............................***Exception: SegFault  0.01 sec
5/6 Test #5: gone .............................***Not Run   0.00 sec
6/6 Test #6: off ..............................***Not Run (Disabled)   0.00 sec

67% tests passed, 2 tests failed out of 6
";
        let r = ctest_results(out);
        assert_eq!(r.len(), 6);
        assert_eq!(r["sha256"], TestState::Passed);
        assert_eq!(r["process"], TestState::Failed("Failed".to_owned()));
        assert_eq!(r["slow"], TestState::Failed("Timeout".to_owned()));
        assert_eq!(
            r["crash"],
            TestState::Failed("Exception: SegFault".to_owned())
        );
        assert_eq!(r["gone"], TestState::NotRun("Not Run".to_owned()));
        assert!(matches!(r["off"], TestState::NotRun(_)));
    }

    const LAST_TEST: &str = "\
Start testing: Dec 14 11:46 UTC
----------------------------------------------------------
1/3 Testing: good
1/3 Test: good
Command: \"/w/b/good\"
Directory: /w/b
\"good\" start time: Dec 14 11:46 UTC
Output:
----------------------------------------------------------
fine
<end of output>
Test time =   0.00 sec
----------------------------------------------------------
Test Passed.
----------------------------------------------------------

2/3 Testing: hidden_concurrency
2/3 Test: hidden_concurrency
Command: \"/w/b/hidden\"
Output:
----------------------------------------------------------
expected exit 0, got 2
3/3 Testing: good
Output:
--------
stderr: bad --concurrency
<end of output>
Test time =   0.01 sec
----------------------------------------------------------
Test Failed.
----------------------------------------------------------

3/3 Testing: silent
3/3 Test: silent
Output:
----------------------------------------------------------
<end of output>
Test Failed.

End testing: Dec 14 11:46 UTC
";

    #[test]
    fn reads_the_failed_tests_own_output() {
        let out = test_outputs(LAST_TEST, &["hidden_concurrency", "silent", "absent"], 1024);
        assert_eq!(out.len(), 2, "{out:?}");
        // Lines the test printed that look like markers stay in its output.
        assert_eq!(
            out["hidden_concurrency"],
            "expected exit 0, got 2\n3/3 Testing: good\nOutput:\n--------\nstderr: bad --concurrency\n"
        );
        assert_eq!(out["silent"], "");
        // Only the named tests.
        assert!(!out.contains_key("good"));
    }

    #[test]
    fn a_long_output_keeps_its_start_and_end() {
        let body = format!("start\n{}\nend\n", "é".repeat(5000));
        let log = format!("1/1 Testing: t\nOutput:\n---\n{body}<end of output>\n");
        let out = &test_outputs(&log, &["t"], 100)["t"];
        assert!(out.starts_with("start\n"), "{out}");
        assert!(out.ends_with("\nend\n"), "{out}");
        assert!(out.contains("bytes left out"), "{out}");
        assert!(out.len() < 200, "{}", out.len());
    }
}
