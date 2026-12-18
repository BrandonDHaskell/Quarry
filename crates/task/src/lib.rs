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
    #[serde(default)]
    build_system: BuildSystem,
    /// CMake only: the build folder CTest runs in.
    test_dir: Option<String>,
    /// gbuild only: the test programs, `tools_test` for `CppunitTest_tools_test`.
    #[serde(default)]
    test_programs: Vec<String>,
    /// Globs the build writes to, left out of the diff.
    #[serde(default)]
    build_output: Vec<String>,
    #[serde(default)]
    expected_tests: Vec<String>,
    #[serde(default)]
    protected: Vec<String>,
    #[serde(default)]
    limits: LimitOverrides,
    #[serde(default)]
    sandbox: SandboxFile,
    hidden: Option<HiddenFile>,
    /// Behaviour tests: never shown to the agent, run after the verdict.
    assay: Option<HiddenFile>,
    /// What the task is about, for listing what a diff touched beyond it.
    scope: Option<Scope>,
    /// One test's time limit in the final check, in seconds.
    test_timeout_seconds: Option<u64>,
    /// Gives the agent the `symbol` tool; `quarry task index` adds it.
    symbol: Option<Symbol>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitOverrides {
    max_requests: Option<u32>,
    max_tokens: Option<u64>,
    max_minutes: Option<u64>,
    cpu_minutes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BuildSystem {
    #[default]
    Cmake,
    Gbuild,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxFile {
    memory_gb: Option<u64>,
    cpus: Option<u32>,
    build_minutes: Option<u64>,
}

/// The most a task may ask of the sandbox.
const MAX_MEMORY_GB: u64 = 32;
const MAX_CPUS: u32 = 16;
const MAX_BUILD_MINUTES: u64 = 240;

/// How a task's tests are run and their results read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tests {
    /// CTest, in the build folder `dir`.
    Ctest { dir: String },
    /// LibreOffice's build system: each program is run by the target
    /// `CppunitTest_PROGRAM`. Tests are named `Class::method`.
    Gbuild { programs: Vec<String> },
}

/// What a task asks of the sandbox; `None` keeps the sandbox's own limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Resources {
    /// Bytes.
    pub memory: Option<u64>,
    pub cpus: Option<u32>,
    /// One build or test command.
    pub build_time: Option<Duration>,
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

/// What the `symbol` tool needs: clangd's index of one module, made from the
/// source as the agent first gets it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Symbol {
    /// The archive that holds the index.
    pub index: PathBuf,
    /// The module's folder, which is all the index covers.
    pub module: String,
    /// One of its source files. clangd loads its index when it opens one.
    pub seed: String,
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
    pub tests: Tests,
    /// Globs the build writes to, left out of the diff.
    pub build_output: Vec<String>,
    pub expected_tests: Vec<String>,
    pub protected: Vec<String>,
    pub limits: Limits,
    /// Whether the task file sets `max_minutes` itself. The queue's own time
    /// limit is only for tasks that don't.
    pub sets_max_minutes: bool,
    pub resources: Resources,
    pub hidden: Option<Hidden>,
    /// Behaviour tests, shaped like the hidden test. The final check runs
    /// them after the verdict, and they never change it.
    pub assay: Option<Hidden>,
    /// The functions and flags the task is about. Never shown to the agent.
    pub scope: Option<Scope>,
    /// How long one test may run in the final check: a hung test then fails
    /// as itself, instead of the whole check reaching its build limit.
    pub test_timeout: Duration,
    /// Gives the agent the `symbol` tool.
    pub symbol: Option<Symbol>,
    /// Lets the agent change the protected test files during a run. Their
    /// changes are kept out of the diff that is judged, and saved apart for
    /// the reviewer. A run setting, not read from the task file.
    pub tests_writable: bool,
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

    /// Checks a draft, which `quarry task admit` turns into a task: a task
    /// without its lists of tests and the hidden test, which admission finds,
    /// or behaviour tests, which are written for an admitted task.
    ///
    /// # Errors
    ///
    /// As for [`Task::load`], and if one of those parts is there.
    pub fn draft(value: Value) -> Result<Self, String> {
        let file: TaskFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if !file.expected_tests.is_empty() || file.hidden.is_some() || file.assay.is_some() {
            return Err(
                "a draft has no expected_tests or hidden, which admission adds, and no assay"
                    .to_owned(),
            );
        }
        Self::check_parts(file)
    }

    fn check(f: TaskFile) -> Result<Self, String> {
        if f.expected_tests.is_empty() {
            return Err("expected_tests must name at least one test".to_owned());
        }
        Self::check_parts(f)
    }

    fn check_parts(f: TaskFile) -> Result<Self, String> {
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
        let tests = f.tests()?;
        for glob in &f.build_output {
            if glob.is_empty() || glob.starts_with([':', '/']) {
                return Err(format!(
                    "build_output {glob:?} must be a glob relative to the source"
                ));
            }
        }
        let resources = f.sandbox.check()?;
        let gbuild = matches!(tests, Tests::Gbuild { .. });
        for p in &f.protected {
            relative("protected", p)?;
        }
        if !f.expected_tests.is_empty() {
            test_names("expected_tests", &f.expected_tests, gbuild)?;
        }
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
        let hidden = f
            .hidden
            .map(|h| load_tests("hidden", h, gbuild))
            .transpose()?;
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
        if let Some(s) = &f.symbol {
            relative("symbol.module", &s.module)?;
            relative("symbol.seed", &s.seed)?;
            if !s.index.is_absolute() {
                return Err("symbol.index must be an absolute path".to_owned());
            }
        }
        let assay = f
            .assay
            .map(|a| load_tests("assay", a, gbuild))
            .transpose()?;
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
            tests,
            build_output: f.build_output,
            expected_tests: f.expected_tests,
            protected: f.protected,
            limits,
            sets_max_minutes: f.limits.max_minutes.is_some(),
            resources,
            hidden,
            assay,
            scope: f.scope,
            test_timeout,
            symbol: f.symbol,
            tests_writable: true,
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
        match &self.tests {
            Tests::Ctest { dir } => text.push_str(&format!(
                "\nThe `run_tests` tool runs CTest in `{dir}`. These tests must keep passing: {}.\n",
                self.expected_tests.join(", ")
            )),
            // A program can hold a hundred tests, so they aren't listed.
            Tests::Gbuild { programs } => text.push_str(&format!(
                "\nThe `run_tests` tool builds and runs these test programs: {}. All {} of their tests must keep passing.\n\
                 \nThe project is already built, in `workdir` and `instdir`, and building it again takes far longer than you have. Don't delete anything there that you didn't make, and don't run `make clean` or `make -n`: here, `make -n` changes files too.\n",
                programs.join(", "),
                self.expected_tests.len()
            )),
        }
        if let Some(s) = &self.symbol {
            text.push_str(&format!(
                "\nThe `symbol` tool says where a function, class or variable is defined and used, for the code in `{}/`. It tells apart symbols that share a name, which `search` can't.\n",
                s.module
            ));
        }
        if !self.protected.is_empty() && self.tests_writable {
            text.push_str(&format!(
                "\nTests and their build files: {}. Add a test there that shows the problem, check that it fails, and run it again after your fix. \
                 Changes there are put back before your change is checked, and aren't part of it, so the fix itself must be elsewhere.\n",
                self.protected.join(", ")
            ));
        } else if !self.protected.is_empty() {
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
        let (system, test_dir, programs) = match &self.tests {
            Tests::Ctest { dir } => ("cmake", Some(dir), None),
            Tests::Gbuild { programs } => ("gbuild", None, Some(programs)),
        };
        json!({
            "id": self.id,
            "source": self.source,
            "image": self.image,
            "statement": self.statement,
            "build": self.build,
            "build_system": system,
            "test_dir": test_dir,
            "test_programs": programs,
            "build_output": self.build_output,
            "sandbox": {
                "memory_bytes": self.resources.memory,
                "cpus": self.resources.cpus,
                "build_seconds": self.resources.build_time.map(|t| t.as_secs()),
            },
            "expected_tests": self.expected_tests,
            "protected": self.protected,
            "tool_cpu_seconds": self.limits.tool_cpu.as_secs_f64(),
            "test_timeout_seconds": self.test_timeout.as_secs(),
            "scope": self.scope,
            "symbol": self.symbol,
            "tests_writable": self.tests_writable,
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

impl TaskFile {
    /// How the tests run, from the fields the build system needs.
    fn tests(&self) -> Result<Tests, String> {
        match self.build_system {
            BuildSystem::Cmake => {
                let dir = self
                    .test_dir
                    .clone()
                    .ok_or("test_dir is required with build_system cmake")?;
                relative("test_dir", &dir)?;
                if !self.test_programs.is_empty() {
                    return Err("test_programs is only for build_system gbuild".to_owned());
                }
                Ok(Tests::Ctest { dir })
            }
            BuildSystem::Gbuild => {
                if self.test_dir.is_some() {
                    return Err("test_dir is only for build_system cmake".to_owned());
                }
                // They become part of a make target and a file name.
                test_names("test_programs", &self.test_programs, false)?;
                Ok(Tests::Gbuild {
                    programs: self.test_programs.clone(),
                })
            }
        }
    }
}

impl SandboxFile {
    fn check(&self) -> Result<Resources, String> {
        fn within<T: PartialOrd + std::fmt::Display + From<u8>>(
            what: &str,
            value: Option<T>,
            max: T,
        ) -> Result<Option<T>, String> {
            match value {
                Some(n) if n < T::from(1) || n > max => {
                    Err(format!("sandbox.{what} must be 1 to {max}, not {n}"))
                }
                other => Ok(other),
            }
        }
        Ok(Resources {
            memory: within("memory_gb", self.memory_gb, MAX_MEMORY_GB)?.map(|n| n << 30),
            cpus: within("cpus", self.cpus, MAX_CPUS)?,
            build_time: within("build_minutes", self.build_minutes, MAX_BUILD_MINUTES)?
                .map(|n| Duration::from_secs(n * 60)),
        })
    }
}

/// Test names go into a CTest regular expression or a make command, so keep
/// them plain. With `gbuild`, each is a class and a method, `Class::method`.
fn test_names(what: &str, names: &[String], gbuild: bool) -> Result<(), String> {
    if names.is_empty() {
        return Err(format!("{what} must name at least one test"));
    }
    for name in names {
        let plain = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        };
        if gbuild {
            if !name
                .split_once("::")
                .is_some_and(|(class, method)| plain(class) && plain(method))
            {
                return Err(format!(
                    "{what}: test name {name:?} must be Class::method, plainly written"
                ));
            }
        } else if !plain(name) {
            return Err(format!(
                "{what}: test name {name:?} may use only letters, digits, '_' and '-'"
            ));
        }
    }
    Ok(())
}

/// Reads a folder of extra test files: the hidden test (`what` is
/// "hidden") or the behaviour tests ("assay").
fn load_tests(what: &str, h: HiddenFile, gbuild: bool) -> Result<Hidden, String> {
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
    test_names(&format!("{what}.tests"), &h.tests, gbuild)?;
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
    fn a_draft_is_a_task_without_its_tests() {
        let mut value: Value = serde_json::from_str(&file("")).unwrap();
        assert!(Task::draft(value.clone()).is_err());
        value.as_object_mut().unwrap().remove("expected_tests");
        assert!(
            Task::draft(value.clone())
                .unwrap()
                .expected_tests
                .is_empty()
        );
        assert!(Task::from_value(value).is_err());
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
    fn an_index_gives_the_agent_symbol_and_nothing_else_changes() {
        let t = check(&file(
            r#", "symbol": {"index": "/t/symbol.tar", "module": "svl", "seed": "svl/a.cxx"}"#,
        ))
        .unwrap();
        assert_eq!(t.symbol.as_ref().unwrap().module, "svl");
        let prompt = t.prompt();
        let line = prompt.lines().find(|l| l.contains("`symbol`")).unwrap();
        assert!(line.contains("`svl/`"), "{line}");
        let without = check(&file("")).unwrap();
        assert_eq!(prompt.replace(&format!("\n{line}\n"), ""), without.prompt());
    }

    #[test]
    fn refuses_unsafe_or_malformed_tasks() {
        for (extra, wanted) in [
            (
                r#", "symbol": {"index": "symbol.tar", "module": "m", "seed": "m/a"}"#,
                "absolute",
            ),
            (
                r#", "symbol": {"index": "/s.tar", "module": "../m", "seed": "m/a"}"#,
                "symbol.module",
            ),
            (
                r#", "symbol": {"index": "/s.tar", "module": "m", "seed": "/m/a"}"#,
                "symbol.seed",
            ),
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

    fn gbuild(extra: &str) -> String {
        format!(
            r#"{{"id": "lo", "source": "/src", "image": "img", "statement": "Fix it.",
               "build": [["make", "Library_tl"]], "build_system": "gbuild",
               "test_programs": ["tools_test"],
               "expected_tests": ["ZCodecTest::testMakeDummyFile"]{extra}}}"#
        )
    }

    #[test]
    fn reads_a_gbuild_task_with_its_own_limits() {
        let task = check(&gbuild(
            r#", "build_output": ["workdir/**"],
               "sandbox": {"memory_gb": 16, "cpus": 8, "build_minutes": 60}"#,
        ))
        .unwrap();
        assert_eq!(
            task.tests,
            Tests::Gbuild {
                programs: vec!["tools_test".to_owned()]
            }
        );
        assert_eq!(task.resources.memory, Some(16 << 30));
        assert_eq!(task.resources.cpus, Some(8));
        assert_eq!(task.resources.build_time, Some(Duration::from_secs(3600)));
        assert_eq!(task.to_json()["build_system"], "gbuild");
        let prompt = task.prompt();
        assert!(
            prompt.contains("tools_test") && prompt.contains("All 1 of"),
            "{prompt}"
        );
        // A CMake task keeps the sandbox's limits and its wording.
        let cmake = check(&file("")).unwrap();
        assert_eq!(cmake.resources, Resources::default());
        assert!(cmake.prompt().contains("runs CTest in `b`"));
    }

    #[test]
    fn the_prompt_says_whether_tests_may_be_written() {
        let mut task = check(&file("")).unwrap();
        assert!(task.tests_writable);
        let prompt = task.prompt();
        assert!(
            prompt.contains("Tests and their build files: tests. Add a test there"),
            "{prompt}"
        );
        assert!(prompt.contains("aren't part of it"), "{prompt}");
        assert_eq!(task.to_json()["tests_writable"], true);
        task.tests_writable = false;
        let prompt = task.prompt();
        assert!(
            prompt.contains("Read-only (tests and their build files): tests."),
            "{prompt}"
        );
        assert!(!prompt.contains("Add a test"), "{prompt}");
    }

    #[test]
    fn refuses_mixed_build_systems_and_limits_out_of_range() {
        let bad = [
            (
                gbuild(r#", "test_dir": "b""#),
                "only for build_system cmake",
            ),
            (
                file(r#", "test_programs": ["x"]"#),
                "only for build_system gbuild",
            ),
            (
                gbuild("").replace(r#"["tools_test"]"#, "[]"),
                "at least one",
            ),
            (gbuild("").replace("tools_test", "a b"), "test name"),
            (gbuild("").replace("ZCodecTest::", ""), "Class::method"),
            (gbuild("").replace("::testMake", "::$(x)"), "Class::method"),
            (gbuild(r#", "sandbox": {"memory_gb": 64}"#), "1 to 32"),
            (gbuild(r#", "sandbox": {"cpus": 0}"#), "1 to 16"),
            (gbuild(r#", "build_output": ["/w"]"#), "build_output"),
            (
                file("").replace(r#""test_dir": "b", "#, ""),
                "test_dir is required",
            ),
        ];
        for (text, wanted) in bad {
            let error = check(&text).unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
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
