//! The task definition: what `task.json` says, checked when it loads, and
//! the hidden test files it names. The agent sees only [`Task::prompt`];
//! the hidden parts go only to the final check.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How long one test may run in the final check, unless the task says.
pub const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_TEST_TIMEOUT_SECONDS: u64 = 3600;

/// Largest hidden test file accepted, and most files.
const MAX_HIDDEN_FILE: u64 = 1024 * 1024;
const MAX_HIDDEN_FILES: usize = 100;

/// A task file, as written. [`Task::load`] checks it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFile {
    id: String,
    source: PathBuf,
    image: String,
    statement: String,
    build: Vec<Vec<String>>,
    test_dir: String,
    expected_tests: Vec<String>,
    #[serde(default)]
    protected: Vec<String>,
    #[serde(default)]
    limits: LimitOverrides,
    hidden: Option<HiddenFile>,
    /// Behaviour tests: never shown to the agent, run after the verdict.
    assay: Option<HiddenFile>,
    /// What the task is about, for listing what a diff touched beyond it.
    scope: Option<Scope>,
    /// One test's time limit in the final check, in seconds.
    test_timeout_seconds: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitOverrides {
    max_requests: Option<u32>,
    max_tokens: Option<u64>,
    max_minutes: Option<u64>,
    cpu_minutes: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HiddenFile {
    dir: PathBuf,
    install_at: String,
    register: Option<Register>,
    tests: Vec<String>,
}

/// The functions and command-line flags a task is about. A diff that touches
/// others gets them listed as beyond the task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(default)]
    pub functions: Vec<String>,
    #[serde(default)]
    pub flags: Vec<String>,
}

/// A line appended to a file to make the build see the hidden test.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub file: String,
    pub line: String,
}

/// A checked task. Qwen sees only the statement and the visible parts.
#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub source: PathBuf,
    pub image: String,
    pub statement: String,
    pub build: Vec<Vec<String>>,
    pub test_dir: String,
    pub expected_tests: Vec<String>,
    pub protected: Vec<String>,
    pub limits: Limits,
    pub hidden: Option<Hidden>,
    /// Behaviour tests, shaped like the hidden test. The final check runs
    /// them after the verdict, and they never change it.
    pub assay: Option<Hidden>,
    /// The functions and flags the task is about. Never shown to the agent.
    pub scope: Option<Scope>,
    /// How long one test may run in the final check: a hung test then fails
    /// as itself, instead of the whole check reaching its build limit.
    pub test_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct Hidden {
    /// Where the files came from, for the log.
    pub dir: PathBuf,
    /// The files, read when the task was loaded: name and contents.
    pub files: Vec<(String, Vec<u8>)>,
    pub install_at: String,
    pub register: Option<Register>,
    pub tests: Vec<String>,
}

/// A run's limits, on top of the sandbox's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub agent: model::Limits,
    /// CPU time all the agent's commands together may use.
    pub tool_cpu: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            agent: model::Limits {
                max_requests: 100,
                max_tokens: 2_000_000,
                max_time: Duration::from_secs(60 * 60),
                ..model::Limits::default()
            },
            tool_cpu: Duration::from_secs(80 * 60),
        }
    }
}

impl Task {
    /// Reads and checks a task file, and reads its hidden test files.
    ///
    /// # Errors
    ///
    /// Returns a message for anything missing, unsafe or malformed.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read task file {}: {e}", path.display()))?;
        let file: TaskFile = serde_json::from_str(&text)
            .map_err(|e| format!("task file {}: {e}", path.display()))?;
        Self::check(file)
    }

    /// Checks a task given as JSON, as tests build them.
    ///
    /// # Errors
    ///
    /// As for [`Task::load`].
    pub fn from_value(value: Value) -> Result<Self, String> {
        let file: TaskFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Self::check(file)
    }

    fn check(f: TaskFile) -> Result<Self, String> {
        if f.id.is_empty()
            || !f
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "task id {:?} must be lowercase letters, digits and '-'",
                f.id
            ));
        }
        if !f.source.is_absolute() {
            return Err("source must be an absolute path".to_owned());
        }
        if f.image.is_empty() || f.statement.trim().is_empty() {
            return Err("image and statement are required".to_owned());
        }
        if f.build.is_empty() || f.build.iter().any(|c| c.is_empty() || c[0].is_empty()) {
            return Err("build must list at least one command, each a non-empty list".to_owned());
        }
        relative("test_dir", &f.test_dir)?;
        for p in &f.protected {
            relative("protected", p)?;
        }
        test_names("expected_tests", &f.expected_tests)?;
        let mut limits = Limits::default();
        let o = &f.limits;
        if let Some(n) = o.max_requests {
            limits.agent.max_requests = n;
        }
        if let Some(n) = o.max_tokens {
            limits.agent.max_tokens = n;
        }
        if let Some(n) = o.max_minutes {
            limits.agent.max_time = Duration::from_secs(n.saturating_mul(60));
        }
        if let Some(n) = o.cpu_minutes {
            limits.tool_cpu = Duration::from_secs(n.saturating_mul(60));
        }
        let test_timeout = match f.test_timeout_seconds {
            None => DEFAULT_TEST_TIMEOUT,
            Some(n @ 1..=MAX_TEST_TIMEOUT_SECONDS) => Duration::from_secs(n),
            Some(n) => {
                return Err(format!(
                    "test_timeout_seconds must be 1 to {MAX_TEST_TIMEOUT_SECONDS}, not {n}"
                ));
            }
        };
        let hidden = f.hidden.map(|h| load_tests("hidden", h)).transpose()?;
        if let Some(h) = &hidden
            && h.tests.iter().any(|t| f.expected_tests.contains(t))
        {
            return Err("a hidden test has the same name as a visible one".to_owned());
        }
        if let Some(scope) = &f.scope {
            let plain = |s: &String, extra: char| {
                !s.is_empty()
                    && s.len() <= 100
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == extra || c == ':')
            };
            if !scope.functions.iter().all(|f| plain(f, '~'))
                || !scope
                    .flags
                    .iter()
                    .all(|f| f.starts_with("--") && plain(f, '-'))
            {
                return Err(
                    "scope lists function names and flags such as --timeout, plainly written"
                        .to_owned(),
                );
            }
        }
        let assay = f.assay.map(|a| load_tests("assay", a)).transpose()?;
        if let Some(a) = &assay {
            let taken = |t: &String| {
                f.expected_tests.contains(t) || hidden.as_ref().is_some_and(|h| h.tests.contains(t))
            };
            if a.tests.iter().any(taken) {
                return Err("a behaviour test has the same name as another test".to_owned());
            }
            if hidden
                .as_ref()
                .is_some_and(|h| h.install_at == a.install_at)
            {
                return Err("assay.install_at must differ from hidden.install_at".to_owned());
            }
        }
        Ok(Self {
            id: f.id,
            source: f.source,
            image: f.image,
            statement: f.statement,
            build: f.build,
            test_dir: f.test_dir,
            expected_tests: f.expected_tests,
            protected: f.protected,
            limits,
            hidden,
            assay,
            scope: f.scope,
            test_timeout,
        })
    }

    /// Whether the path, relative to the source, is protected.
    pub fn is_protected(&self, path: &str) -> bool {
        self.protected
            .iter()
            .any(|p| path == p || path.starts_with(&format!("{p}/")))
    }

    /// The task as Qwen sees it: no hidden parts.
    pub fn prompt(&self) -> String {
        let mut text = format!("{}\n", self.statement.trim());
        text.push_str("\nThe `build` tool runs:\n");
        for command in &self.build {
            text.push_str(&format!("    {}\n", command.join(" ")));
        }
        text.push_str(&format!(
            "\nThe `run_tests` tool runs CTest in `{}`. These tests must keep passing: {}.\n",
            self.test_dir,
            self.expected_tests.join(", ")
        ));
        if !self.protected.is_empty() {
            text.push_str(&format!(
                "\nRead-only (tests and their build files): {}.\n",
                self.protected.join(", ")
            ));
        }
        text
    }

    /// What the log records about the task, hidden test included; the log
    /// is the maintainer's, not the model's.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "source": self.source,
            "image": self.image,
            "statement": self.statement,
            "build": self.build,
            "test_dir": self.test_dir,
            "expected_tests": self.expected_tests,
            "protected": self.protected,
            "tool_cpu_seconds": self.limits.tool_cpu.as_secs_f64(),
            "test_timeout_seconds": self.test_timeout.as_secs(),
            "scope": self.scope,
            "hidden": self.hidden.as_ref().map(|h| json!({
                "dir": h.dir,
                "files": h.files.iter().map(|(n, b)| json!({"name": n, "bytes": b.len()})).collect::<Vec<_>>(),
                "install_at": h.install_at,
                "register": h.register,
                "tests": h.tests,
            })),
            "assay": self.assay.as_ref().map(|h| json!({
                "dir": h.dir,
                "files": h.files.iter().map(|(n, b)| json!({"name": n, "bytes": b.len()})).collect::<Vec<_>>(),
                "install_at": h.install_at,
                "register": h.register,
                "tests": h.tests,
            })),
        })
    }
}

/// A relative path inside the source: no `..`, no hidden part, not empty.
fn relative(what: &str, path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if path.is_empty()
        || p.is_absolute()
        || has_hidden_part(p)
        || path.ends_with('/')
        || path.contains("//")
    {
        return Err(format!(
            "{what} {path:?} must be a plain relative path inside the source"
        ));
    }
    Ok(())
}

/// Test names go into a CTest regular expression, so keep them plain.
fn test_names(what: &str, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err(format!("{what} must name at least one test"));
    }
    for name in names {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!(
                "{what}: test name {name:?} may use only letters, digits, '_' and '-'"
            ));
        }
    }
    Ok(())
}

/// Reads a folder of extra test files: the hidden test (`what` is
/// "hidden") or the behaviour tests ("assay").
fn load_tests(what: &str, h: HiddenFile) -> Result<Hidden, String> {
    if !h.dir.is_absolute() {
        return Err(format!("{what}.dir must be an absolute path"));
    }
    relative(&format!("{what}.install_at"), &h.install_at)?;
    if let Some(r) = &h.register {
        relative(&format!("{what}.register.file"), &r.file)?;
        if r.line.contains('\n') || r.line.trim().is_empty() {
            return Err(format!("{what}.register.line must be one non-empty line"));
        }
    }
    test_names(&format!("{what}.tests"), &h.tests)?;
    let mut files = Vec::new();
    let entries = fs::read_dir(&h.dir)
        .map_err(|e| format!("cannot read {what} test folder {}: {e}", h.dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", h.dir.display()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|n| format!("{what} test file {} isn't valid UTF-8", n.to_string_lossy()))?;
        let meta = entry
            .metadata()
            .map_err(|e| format!("cannot read {what} test file {name}: {e}"))?;
        if !meta.is_file() || name.starts_with('.') || name.contains('/') {
            return Err(format!(
                "{what} test folder holds {name:?}, which isn't a plain file"
            ));
        }
        if meta.len() > MAX_HIDDEN_FILE {
            return Err(format!("{what} test file {name} is too large"));
        }
        let bytes = fs::read(entry.path())
            .map_err(|e| format!("cannot read {what} test file {name}: {e}"))?;
        files.push((name, bytes));
    }
    if files.is_empty() || files.len() > MAX_HIDDEN_FILES {
        return Err(format!(
            "the {what} test folder must hold 1 to {MAX_HIDDEN_FILES} files"
        ));
    }
    files.sort();
    Ok(Hidden {
        dir: h.dir,
        files,
        install_at: h.install_at,
        register: h.register,
        tests: h.tests,
    })
}

/// Files that mark a source as the Quarry repo, which agents never work on.
const QUARRY_MARKERS: [&str; 3] = [
    "docs/implementation/harness-design.md",
    "docs/implementation/isolation-runbook.md",
    "crates/mason/src/agent_loop.rs",
];

/// Refuses the Quarry repo as a task's source.
///
/// # Errors
///
/// Returns a message when the source looks like Quarry.
pub fn refuse_quarry(source: &Path) -> Result<(), String> {
    let found = QUARRY_MARKERS
        .iter()
        .filter(|m| source.join(m).exists())
        .count();
    if found >= 2 {
        return Err(format!(
            "{} looks like the Quarry repo; Quarry is never a target of its own agents",
            source.display()
        ));
    }
    Ok(())
}

/// Whether a path has a part that is hidden (starts with `.`, such as
/// `.git`) or climbs out (`..`). Task paths and the agent's tools refuse both.
pub fn has_hidden_part(path: &Path) -> bool {
    use std::path::Component;
    path.components().any(|part| match part {
        Component::Normal(name) => name.as_encoded_bytes().starts_with(b"."),
        Component::ParentDir => true,
        Component::CurDir | Component::RootDir | Component::Prefix(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use testkit::Scratch;

    fn file(extra: &str) -> String {
        format!(
            r#"{{"id": "clamp", "source": "/src", "image": "img",
               "statement": "Fix it.", "build": [["cmake", "--build", "b"]],
               "test_dir": "b", "expected_tests": ["clamp"],
               "protected": ["tests"]{extra}}}"#
        )
    }

    fn check(text: &str) -> Result<Task, String> {
        Task::check(serde_json::from_str(text).map_err(|e| e.to_string())?)
    }

    #[test]
    fn reads_a_task_and_its_hidden_files() {
        let scratch = Scratch::new();
        scratch.write("hidden/CMakeLists.txt", "add_test(NAME neg COMMAND n)\n");
        scratch.write("hidden/neg.cpp", "int main() {}\n");
        let hidden = format!(
            r#", "hidden": {{"dir": "{}", "install_at": "tests/hidden",
               "register": {{"file": "tests/CMakeLists.txt", "line": "add_subdirectory(hidden)"}},
               "tests": ["neg"]}}, "limits": {{"max_requests": 5, "cpu_minutes": 2}}"#,
            scratch.path().join("hidden").display()
        );
        let task = check(&file(&hidden)).unwrap();
        let h = task.hidden.as_ref().unwrap();
        assert_eq!(h.files.len(), 2);
        assert_eq!(h.files[0].0, "CMakeLists.txt");
        assert_eq!(task.limits.agent.max_requests, 5);
        assert_eq!(task.limits.agent.max_tokens, 2_000_000);
        assert_eq!(task.limits.tool_cpu, Duration::from_secs(120));
        assert!(task.is_protected("tests"));
        assert!(task.is_protected("tests/a.cpp"));
        assert!(!task.is_protected("tests2/a.cpp"));
    }

    #[test]
    fn reads_behaviour_tests_and_keeps_their_names_apart() {
        let scratch = Scratch::new();
        for dir in ["hidden", "assay"] {
            scratch.write(
                &format!("{dir}/CMakeLists.txt"),
                "add_test(NAME x COMMAND x)\n",
            );
        }
        let part = |what: &str, at: &str, tests: &str| {
            format!(
                r#""{what}": {{"dir": "{}", "install_at": "{at}", "tests": [{tests}]}}"#,
                scratch.path().join(what).display()
            )
        };
        let with = |assay: String| {
            check(&file(&format!(
                ", {}, {assay}",
                part("hidden", "tests/hidden", r#""neg""#)
            )))
        };
        let task = with(part("assay", "tests/assay", r#""flags", "threads""#)).unwrap();
        let a = task.assay.as_ref().unwrap();
        assert_eq!(a.tests, ["flags", "threads"]);
        assert_eq!(
            task.to_json()["assay"]["tests"],
            json!(["flags", "threads"])
        );
        // The prompt shows neither.
        assert!(!task.prompt().contains("threads"));
        for (assay, wanted) in [
            (part("assay", "tests/assay", r#""neg""#), "same name"),
            (part("assay", "tests/assay", r#""clamp""#), "same name"),
            (part("assay", "tests/hidden", r#""flags""#), "must differ"),
            (part("assay", "../x", r#""flags""#), "assay.install_at"),
        ] {
            let e = with(assay).unwrap_err();
            assert!(e.contains(wanted), "{e}");
        }
    }

    #[test]
    fn the_prompt_never_shows_the_hidden_parts() {
        let scratch = Scratch::new();
        scratch.write("secret/t.cpp", "SECRET_TEST_BODY");
        let hidden = format!(
            r#", "hidden": {{"dir": "{}", "install_at": "tests/hidden_dir", "tests": ["hidden_name"]}}"#,
            scratch.path().join("secret").display()
        );
        let task = check(&file(&hidden)).unwrap();
        let prompt = task.prompt();
        assert!(prompt.contains("Fix it.") && prompt.contains("clamp"));
        for secret in ["SECRET_TEST_BODY", "hidden_name", "hidden_dir", "secret"] {
            assert!(!prompt.contains(secret), "{secret}");
        }
    }

    #[test]
    fn a_test_time_limit_has_a_default_and_can_be_set() {
        assert_eq!(check(&file("")).unwrap().test_timeout, DEFAULT_TEST_TIMEOUT);
        let t = check(&file(r#", "test_timeout_seconds": 5"#)).unwrap();
        assert_eq!(t.test_timeout, Duration::from_secs(5));
    }

    #[test]
    fn reads_a_scope_and_keeps_it_from_the_prompt() {
        let t = check(&file(
            r#", "scope": {"functions": ["parse_args"], "flags": ["--timeout"]}"#,
        ))
        .unwrap();
        let scope = t.scope.as_ref().unwrap();
        assert_eq!(scope.functions, ["parse_args"]);
        assert_eq!(scope.flags, ["--timeout"]);
        assert!(!t.prompt().contains("parse_args"));
        assert_eq!(check(&file("")).unwrap().scope, None);
    }

    #[test]
    fn refuses_unsafe_or_malformed_tasks() {
        for (extra, wanted) in [
            (r#", "x": 1"#, "unknown field"),
            (r#", "limits": {"max_steps": 1}"#, "unknown field"),
            (r#", "test_timeout_seconds": 0"#, "test_timeout_seconds"),
            (r#", "scope": {"flags": ["timeout"]}"#, "scope"),
            (r#", "scope": {"functions": ["a b"]}"#, "scope"),
            (r#", "scope": {"files": ["x"]}"#, "unknown field"),
            (r#", "test_timeout_seconds": 3601"#, "test_timeout_seconds"),
        ] {
            assert!(check(&file(extra)).unwrap_err().contains(wanted), "{extra}");
        }
        let cases = [
            (r#""id": "clamp""#, r#""id": "Clamp!""#, "task id"),
            (r#""source": "/src""#, r#""source": "src""#, "absolute"),
            (r#""test_dir": "b""#, r#""test_dir": "../b""#, "relative"),
            (r#""test_dir": "b""#, r#""test_dir": "/b""#, "relative"),
            (
                r#""protected": ["tests"]"#,
                r#""protected": [".git"]"#,
                "relative",
            ),
            (
                r#""expected_tests": ["clamp"]"#,
                r#""expected_tests": ["a|b"]"#,
                "test name",
            ),
            (
                r#""expected_tests": ["clamp"]"#,
                r#""expected_tests": []"#,
                "at least one",
            ),
            (
                r#""build": [["cmake", "--build", "b"]]"#,
                r#""build": [[]]"#,
                "build",
            ),
        ];
        for (from, to, wanted) in cases {
            let text = file("").replace(from, to);
            let error = check(&text).unwrap_err();
            assert!(error.contains(wanted), "{to}: {error}");
        }
    }

    #[test]
    fn refuses_the_quarry_repo() {
        let scratch = Scratch::new();
        assert!(refuse_quarry(scratch.path()).is_ok());
        scratch.write("docs/implementation/harness-design.md", "");
        assert!(
            refuse_quarry(scratch.path()).is_ok(),
            "one marker is a coincidence"
        );
        scratch.write("crates/mason/src/agent_loop.rs", "");
        assert!(
            refuse_quarry(scratch.path())
                .unwrap_err()
                .contains("Quarry")
        );
    }

    #[test]
    fn refuses_a_bad_hidden_folder() {
        let scratch = Scratch::new();
        scratch.write("h/sub/x.cpp", "");
        let hidden = |dir: &Path, tests: &str| {
            format!(
                r#", "hidden": {{"dir": "{}", "install_at": "tests/h", "tests": [{tests}]}}"#,
                dir.display()
            )
        };
        let e = check(&file(&hidden(&scratch.path().join("h"), r#""neg""#))).unwrap_err();
        assert!(e.contains("isn't a plain file"), "{e}");
        scratch.write("ok/t.cpp", "");
        let e = check(&file(&hidden(&scratch.path().join("ok"), r#""clamp""#))).unwrap_err();
        assert!(e.contains("same name"), "{e}");
        let e = check(&file(&hidden(&scratch.path().join("missing"), r#""neg""#))).unwrap_err();
        assert!(e.contains("cannot read"), "{e}");
    }
}
