//! What a diff touched: its files, the functions its hunks fall in, the
//! functions it defines anew, and the command-line flags named on its changed
//! lines. A task can say which functions and flags it is about; anything else
//! is listed as beyond the task. That is a note, never a judgement: a fix may
//! rightly reach further.
//!
//! The functions come from Git's hunk headers, which name the line before a
//! hunk that starts a definition. A hunk that spans two functions names only
//! the first, so this can miss one, never invent one. Functions are read
//! only from C and C++ files: a build file's `target_link_libraries(...)`
//! looks like a definition but isn't one. Flags are read from every file.

use std::collections::BTreeSet;

use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Scope {
    pub files: Vec<String>,
    /// Functions whose bodies the hunks change.
    pub functions: Vec<String>,
    /// Functions the diff adds.
    pub new_functions: Vec<String>,
    /// Flags such as `--timeout` named on added or removed lines.
    pub flags: Vec<String>,
    /// What it touched outside the task's own functions and flags; `None`
    /// when the task doesn't say what it is about.
    pub beyond_task: Option<Beyond>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Beyond {
    pub functions: Vec<String>,
    pub flags: Vec<String>,
}

/// Most names kept in each list; a diff touching more is large anyway.
const MAX_NAMES: usize = 50;

/// Reads what `diff` touched, and what of it lies beyond `task_scope`.
pub fn of(diff: &str, task_scope: Option<&task::Scope>) -> Scope {
    let mut files = BTreeSet::new();
    let mut functions = BTreeSet::new();
    let mut new_functions = BTreeSet::new();
    let mut flags = BTreeSet::new();
    let mut in_hunk = false;
    // The function the current hunk's header names, counted once a changed
    // line falls outside a function the diff adds.
    let mut header: Option<String> = None;
    let mut in_new_function = false;
    let mut code_file = false;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            in_hunk = false;
            code_file = false;
            if let Some((_, b)) = rest.split_once(" b/") {
                code_file = is_code_file(b);
                files.insert(b.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("@@") {
            in_hunk = true;
            in_new_function = false;
            // "@@ -59,7 +59,9 @@ Config parse_args(int argc, char** argv) {"
            header = rest
                .split_once("@@")
                .filter(|_| code_file)
                .and_then(|(_, context)| function_name(context.trim()));
        } else if in_hunk && (line.starts_with('+') || line.starts_with('-')) {
            let text = &line[1..];
            flags.extend(flags_in(text));
            if !code_file {
                continue;
            }
            if line.starts_with('+')
                && let Some(name) = defined_function(text)
            {
                new_functions.insert(name);
                in_new_function = true;
                continue;
            }
            if in_new_function {
                if line.starts_with("+}") {
                    in_new_function = false;
                }
                continue;
            }
            if line.starts_with('-')
                && let Some(name) = defined_function(text)
            {
                // A changed or removed definition line.
                header = Some(name);
            }
            if !text.trim().is_empty()
                && let Some(name) = &header
            {
                functions.insert(name.clone());
            }
        } else if in_hunk && code_file && line.starts_with(' ') {
            // Context ends a function the diff was adding, and a definition
            // in the context is where the following changes fall.
            in_new_function = false;
            if let Some(name) = defined_function(&line[1..]) {
                header = Some(name);
            }
        }
    }
    let functions: BTreeSet<String> = functions.difference(&new_functions).cloned().collect();
    let beyond_task = task_scope.map(|s| Beyond {
        functions: functions
            .iter()
            .filter(|f| !s.functions.contains(f))
            .cloned()
            .collect(),
        flags: flags
            .iter()
            .filter(|f| !s.flags.contains(f))
            .cloned()
            .collect(),
    });
    let cap = |set: BTreeSet<String>| set.into_iter().take(MAX_NAMES).collect();
    Scope {
        files: cap(files),
        functions: cap(functions),
        new_functions: cap(new_functions),
        flags: cap(flags),
        beyond_task,
    }
}

/// Whether `path` is a C or C++ source or header, the only files whose
/// functions are read.
fn is_code_file(path: &str) -> bool {
    const EXTENSIONS: [&str; 10] = [
        "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "ipp",
    ];
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The name in a hunk header's context, `std::vector<Record> run(const
/// Config& cfg, ...` gives `run`. `None` for context that isn't a function,
/// such as `namespace {`.
fn function_name(context: &str) -> Option<String> {
    let before = context.split_once('(')?.0.trim_end();
    let name = before.rsplit([' ', '*', '&']).next()?;
    // `Type::method` keeps its class; a keyword isn't a function.
    let plain = name.trim_start_matches(':');
    let ok = !plain.is_empty()
        && plain.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && plain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == '~')
        && !["if", "for", "while", "switch", "return", "catch", "sizeof"].contains(&plain);
    ok.then(|| plain.to_owned())
}

/// A function definition starting on this line: unindented, a return type,
/// a name and an opening parenthesis, as `bool parse_int(const std::string&
/// v, long& out) {`.
fn defined_function(line: &str) -> Option<String> {
    if line.starts_with([' ', '\t', '#', '/', '}']) || !line.contains('(') {
        return None;
    }
    let before = line.split_once('(')?.0.trim_end();
    // A return type, then the name.
    before.split_whitespace().nth(1)?;
    if before.contains('=') || before.ends_with(',') {
        return None;
    }
    function_name(line)
}

/// Flags written like `--timeout` inside the line, from `--` followed by a
/// lowercase letter, then letters, digits and `-`.
fn flags_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(at) = text[i..].find("--") {
        let start = i + at;
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let mut end = start + 2;
        if before_ok && end < bytes.len() && bytes[end].is_ascii_lowercase() {
            while end < bytes.len()
                && (bytes[end].is_ascii_lowercase()
                    || bytes[end].is_ascii_digit()
                    || bytes[end] == b'-')
            {
                end += 1;
            }
            let flag = text[start..end].trim_end_matches('-');
            // At least two letters, so `--i` (a decrement) isn't a flag.
            if flag.len() >= 4 {
                found.push(flag.to_owned());
            }
        }
        i = end.max(start + 2);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of a Stage 4 timeout diff that also changed `--concurrency`.
    const WIDE: &str = "\
diff --git a/clients/cpp/src/main.cpp b/clients/cpp/src/main.cpp
index 78d7f9e..5002f0b 100644
--- a/clients/cpp/src/main.cpp
+++ b/clients/cpp/src/main.cpp
@@ -36,6 +37,13 @@ void usage_error(const std::string& msg) {
     std::exit(kExitUsage);
 }

+bool parse_long(const std::string& v, long& out) {
+    if (v.empty()) return false;
+    return true;
+}
+
 // Parse \"--flag value\" pairs.
@@ -47,9 +55,8 @@ Config parse_args(int argc, char** argv) {
         if (arg == \"--concurrency\") {
-            if (*end != '\\0' || n < 1) usage_error(\"--concurrency must be an integer >= 1\");
+            if (!parse_long(v, n) || n < 1) usage_error(\"--concurrency must be an integer >= 1\");
@@ -57,9 +64,8 @@ Config parse_args(int argc, char** argv) {
-            if (*end != '\\0' || n < 0) usage_error(\"--timeout must be an integer >= 0\");
+            if (!parse_long(v, n) || n < 0) usage_error(\"--timeout must be an integer >= 0\");
";

    #[test]
    fn reads_files_functions_new_functions_and_flags() {
        let s = of(WIDE, None);
        assert_eq!(s.files, ["clients/cpp/src/main.cpp"]);
        // The first hunk only adds parse_long, so usage_error, which its
        // header names, isn't counted.
        assert_eq!(s.functions, ["parse_args"]);
        assert_eq!(s.new_functions, ["parse_long"]);
        assert_eq!(s.flags, ["--concurrency", "--timeout"]);
        assert_eq!(s.beyond_task, None);
    }

    #[test]
    fn lists_what_lies_beyond_the_task() {
        let task = task::Scope {
            functions: vec!["parse_args".to_owned()],
            flags: vec!["--timeout".to_owned()],
        };
        let beyond = of(WIDE, Some(&task)).beyond_task.unwrap();
        assert!(beyond.functions.is_empty(), "{beyond:?}");
        assert_eq!(beyond.flags, ["--concurrency"]);
    }

    #[test]
    fn a_definition_inside_the_hunk_names_the_changes_after_it() {
        // Git leaves the header empty when the hunk starts above the function.
        let diff = "\
diff --git a/src/clamp.cpp b/src/clamp.cpp
--- a/src/clamp.cpp
+++ b/src/clamp.cpp
@@ -2,9 +2,10 @@
 
 int clamp_percent(int v) {
     if (v > 100) return 100;
+    if (v < 0) return 0;
     return v;
 }
 
 int twice(int v) {
-    return v + v;
+    return 2 * v;
 }
";
        assert_eq!(of(diff, None).functions, ["clamp_percent", "twice"]);
    }

    #[test]
    fn names_from_hunk_headers() {
        let name = |c: &str| function_name(c);
        assert_eq!(
            name(
                "std::vector<Record> run(const Config& cfg, const std::vector<std::string>& targe"
            ),
            Some("run".to_owned())
        );
        assert_eq!(
            name("int main(int argc, char** argv) {"),
            Some("main".to_owned())
        );
        assert_eq!(
            name("char* Buffer::data() const {"),
            Some("Buffer::data".to_owned())
        );
        assert_eq!(name("namespace {"), None);
        assert_eq!(name("struct Config {"), None);
        assert_eq!(name("    if (x) {"), None);
    }

    #[test]
    fn finds_new_definitions_not_calls_or_declarations_of_variables() {
        assert_eq!(
            defined_function("bool parse_int(const std::string& v) {"),
            Some("parse_int".to_owned())
        );
        assert_eq!(defined_function("    parse_int(v, n);"), None);
        assert_eq!(defined_function("parse_int(v, n);"), None);
        assert_eq!(defined_function("int n = parse(v);"), None);
        assert_eq!(defined_function("#define F(x) x"), None);
    }

    #[test]
    fn reads_functions_only_from_c_and_cpp_files() {
        let diff = "\
diff --git a/clients/cpp/tests/CMakeLists.txt b/clients/cpp/tests/CMakeLists.txt
--- a/clients/cpp/tests/CMakeLists.txt
+++ b/clients/cpp/tests/CMakeLists.txt
@@ -3,2 +3,3 @@ add_executable(parse_test parse_test.cpp)
 target_link_libraries(parse_test PRIVATE polyfetch_core)
+add_test(NAME parse COMMAND parse_test --timeout 5)
+target_link_libraries(timeout_test PRIVATE fake_core)
diff --git a/clients/cpp/include/net.hpp b/clients/cpp/include/net.hpp
--- a/clients/cpp/include/net.hpp
+++ b/clients/cpp/include/net.hpp
@@ -1,2 +1,5 @@
+inline int clamp(int v) {
+    return v;
+}
";
        let task = task::Scope {
            functions: vec!["parse_args".to_owned()],
            flags: vec!["--timeout".to_owned()],
        };
        let s = of(diff, Some(&task));
        assert_eq!(
            s.files,
            [
                "clients/cpp/include/net.hpp",
                "clients/cpp/tests/CMakeLists.txt"
            ]
        );
        assert!(s.functions.is_empty(), "{s:?}");
        assert_eq!(s.new_functions, ["clamp"]);
        assert_eq!(s.flags, ["--timeout"]);
        assert_eq!(s.beyond_task, Some(Beyond::default()));
        assert!(is_code_file("a/b.CPP") && is_code_file("x.h") && !is_code_file("CMakeLists.txt"));
    }

    #[test]
    fn finds_flags_but_not_decrements_or_rules() {
        assert_eq!(
            flags_in(r#"usage_error("--timeout must be")"#),
            ["--timeout"]
        );
        assert_eq!(flags_in("--i; x--; // ----"), Vec::<String>::new());
        assert_eq!(
            flags_in(r#""--base-url" "--max-x-""#),
            ["--base-url", "--max-x"]
        );
        assert_eq!(flags_in("a--b"), Vec::<String>::new());
    }
}
