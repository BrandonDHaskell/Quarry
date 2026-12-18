//! The coding agent's tools. Every one runs inside the agent's container, so
//! it sees Qwen's edits, and every path from the model is untrusted: it must
//! be relative, have no hidden part, and resolve (inside the container) to
//! somewhere under the source folder.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent_loop::{Budget, Context, StopReason, ToolResult, Toolbox};
use crate::edit;
use crate::stuck::Stuck;
use crate::symbol;
use crate::tools::{self, SearchMode};
use assay::claims::{Evidence, Tests};
use assay::gaming::{self, Flag};
use assay::results::{self, TestState};
use assay::testing::{self, Who};
use pit::{Kind, Outcome, Sandbox};
use task::Task;

/// Where the source is inside the container.
const WORK: &str = "/w";
/// Time for the helper commands that read and write files.
const HELPER_TIME: Duration = Duration::from_secs(20);
/// Files larger than this are refused rather than read.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// At most this many compiler messages go back to the model.
const MAX_DIAGNOSTICS: usize = 30;
/// When no compiler message is found, the end of the output goes back.
const BUILD_TAIL_LINES: usize = 40;
const TEST_OUTPUT_TAIL: usize = 8 * 1024;
/// With more passing tests than this, only their number goes back.
const MAX_NAMES_LISTED: usize = 40;

pub fn definitions(task: &Task) -> Value {
    let run_tests = match &task.tests {
        task::Tests::Ctest { .. } => {
            "Run the project's tests with CTest. Build first. Lists the tests that passed and failed, with the output of failures."
        }
        task::Tests::Gbuild { .. } => {
            "Build and run the task's test programs. Lists the tests that failed, with their output, and how many passed."
        }
    };
    let mut tools = json!([
        {"type": "function", "function": {
            "name": "view_file",
            "description": "Show a file's lines, numbered. Paths are relative to the project's top folder. A file over 400 lines or 32 KB needs a line range; one call shows at most 400 lines.",
            "parameters": {"type": "object", "properties": {
                "path": {"type": "string"},
                "start_line": {"type": "integer", "minimum": 1},
                "end_line": {"type": "integer", "minimum": 1}
            }, "required": ["path"]}
        }},
        {"type": "function", "function": {
            "name": "search",
            "description": "Search the project with ripgrep. Mode `text` finds lines matching a regular expression, with file and line number. Mode `files` lists files whose names match a glob such as `*.cpp`. Hidden files and files the project's .gitignore excludes are skipped. At most 100 results.",
            "parameters": {"type": "object", "properties": {
                "mode": {"type": "string", "enum": ["text", "files"]},
                "pattern": {"type": "string"},
                "path": {"type": "string", "description": "File or folder to search; default: the whole project"}
            }, "required": ["mode", "pattern"]}
        }},
        {"type": "function", "function": {
            "name": "edit_file",
            "description": "Change a file: old_text, which must appear exactly once in the file, is replaced by new_text. Copy old_text exactly from view_file, without the line numbers. To create a file, give an empty old_text and a path that doesn't exist yet; its folder must exist.",
            "parameters": {"type": "object", "properties": {
                "path": {"type": "string"},
                "old_text": {"type": "string"},
                "new_text": {"type": "string"}
            }, "required": ["path", "old_text", "new_text"]}
        }},
        {"type": "function", "function": {
            "name": "shell",
            "description": "Run a shell command (sh -c) in the project's top folder. There is no network. Time limit 2 minutes; output past 64 KB is cut from the middle. Processes still running when the command ends are stopped.",
            "parameters": {"type": "object", "properties": {
                "command": {"type": "string"}
            }, "required": ["command"]}
        }},
        {"type": "function", "function": {
            "name": "build",
            "description": "Build the project with the task's build commands, and return the compiler's errors and warnings.",
            "parameters": {"type": "object", "properties": {}}
        }},
        {"type": "function", "function": {
            "name": "run_tests",
            "description": run_tests,
            "parameters": {"type": "object", "properties": {}}
        }},
        {"type": "function", "function": {
            "name": "finish",
            "description": "End the task. Summarize what you changed and why, in a few sentences. If you couldn't fix it, say so.",
            "parameters": {"type": "object", "properties": {
                "summary": {"type": "string"}
            }, "required": ["summary"]}
        }}
    ]);
    if let (Some(s), Some(list)) = (&task.symbol, tools.as_array_mut()) {
        // After `search`, the tool it's closest to.
        list.insert(2, json!({"type": "function", "function": {
            "name": "symbol",
            "description": format!("Find where a function, class, variable or other C++ symbol is defined, declared and used, with file, line and code. It understands the code, so it tells apart symbols that share a name. It reads your latest edits. It covers {}; use `search` for the rest of the project.", symbol::covers(s)),
            "parameters": {"type": "object", "properties": {
                "name": {"type": "string", "description": "The exact name, such as `parse`, or `Reader::parse` to narrow it down"}
            }, "required": ["name"]}
        }}));
    }
    tools
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    mode: SearchMode,
    pattern: String,
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SymbolArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    path: String,
    old_text: String,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArgs {
    command: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishArgs {
    summary: String,
}

fn parse<T: for<'de> Deserialize<'de>>(name: &str, arguments: &str) -> Result<T, String> {
    // An empty argument string is how some servers send "no arguments".
    let arguments = if arguments.trim().is_empty() {
        "{}"
    } else {
        arguments
    };
    serde_json::from_str(arguments).map_err(|e| format!("bad arguments for {name}: {e}"))
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    File,
    Folder,
    Other,
}

/// A path the model gave, resolved inside the container.
struct Resolved {
    /// Relative to the source, as the model should see it; empty for the
    /// top folder.
    relative: String,
    /// The full path inside the container.
    full: String,
    entry: Entry,
    size: u64,
}

pub struct SandboxTools<'a> {
    sandbox: Sandbox,
    task: &'a Task,
    limits: tools::Limits,
    cpu_seconds: f64,
    stuck: Stuck,
    stuck_how: Option<String>,
    flags: Vec<Flag>,
    /// What the agent has seen of its own work, for its claim (`assay::claims`).
    evidence: Evidence,
}

/// What a run's toolbox hands back when the agent stops.
pub struct Parts {
    pub sandbox: Sandbox,
    /// The cheating flags raised during the run.
    pub flags: Vec<Flag>,
    /// CPU time the agent's commands used.
    pub cpu_seconds: f64,
    /// Its last build and test run, and whether it edited after them.
    pub evidence: Evidence,
}

impl<'a> SandboxTools<'a> {
    pub fn new(sandbox: Sandbox, task: &'a Task, limits: tools::Limits) -> Self {
        Self {
            sandbox,
            task,
            limits,
            cpu_seconds: 0.0,
            stuck: Stuck::default(),
            stuck_how: None,
            flags: Vec::new(),
            evidence: Evidence {
                edited_since_tests: true,
                ..Evidence::default()
            },
        }
    }

    pub fn into_parts(self) -> Parts {
        Parts {
            sandbox: self.sandbox,
            flags: self.flags,
            cpu_seconds: self.cpu_seconds,
            evidence: self.evidence,
        }
    }

    fn note_stuck(&mut self, how: Option<String>) {
        if self.stuck_how.is_none() {
            self.stuck_how = how;
        }
    }

    /// Checks a path from the model before it reaches the container.
    fn check_requested(requested: &str) -> Result<(), String> {
        let path = Path::new(requested);
        if requested.is_empty() {
            return Err("the path is empty".to_owned());
        }
        if path.is_absolute() {
            return Err(format!(
                "{requested}: use a path relative to the project's top folder"
            ));
        }
        if requested.contains(['\n', '\0']) {
            return Err(format!("{requested:?}: not a valid path"));
        }
        if tools::has_hidden_part(path) {
            return Err(format!(
                "{requested}: paths with a part starting with '.' are not allowed"
            ));
        }
        Ok(())
    }

    /// Resolves a path inside the container, following links, and checks it
    /// stays under the source folder.
    fn resolve(&self, requested: &str) -> Result<Resolved, String> {
        Self::check_requested(requested)?;
        let script =
            r#"r=$(realpath -e -- "$1") || exit 3; printf '%s\n' "$r"; stat -c '%F|%s' -- "$r""#;
        let done = self.helper(&["sh", "-c", script, "sh", requested], None, 4096)?;
        if done.exit_code == Some(3) {
            return Err(format!("{requested}: no such file or folder"));
        }
        if !done.success() {
            return Err(format!("{requested}: {}", done.stderr.trim()));
        }
        let text = String::from_utf8_lossy(&done.stdout);
        let mut lines = text.lines();
        let full = lines.next().unwrap_or_default().to_owned();
        let (kind, size) = lines
            .next()
            .and_then(|l| l.rsplit_once('|'))
            .unwrap_or(("", "0"));
        let relative = if full == WORK {
            String::new()
        } else if let Some(rest) = full.strip_prefix("/w/") {
            rest.to_owned()
        } else {
            return Err(format!("{requested}: outside the project"));
        };
        if tools::has_hidden_part(Path::new(&relative)) {
            return Err(format!(
                "{requested}: leads to a path with a part starting with '.'"
            ));
        }
        let entry = match kind {
            "regular file" | "regular empty file" => Entry::File,
            "directory" => Entry::Folder,
            _ => Entry::Other,
        };
        Ok(Resolved {
            relative,
            full,
            entry,
            size: size.parse().unwrap_or(0),
        })
    }

    fn helper(
        &self,
        argv: &[&str],
        input: Option<&[u8]>,
        max_stdout: usize,
    ) -> Result<pit::Exec, String> {
        let argv: Vec<String> = argv.iter().map(|a| (*a).to_owned()).collect();
        let done = self.sandbox.exec(&argv, input, HELPER_TIME, max_stdout)?;
        if done.timed_out {
            // Most likely a special file such as a FIFO; it's the model's
            // problem, not the harness's.
            return Ok(pit::Exec {
                exit_code: Some(1),
                stderr: format!("took over {} seconds", HELPER_TIME.as_secs()),
                ..done
            });
        }
        Ok(done)
    }

    fn read(&self, file: &Resolved, max: u64) -> Result<Vec<u8>, String> {
        let limit = max.to_string();
        let done = self.helper(
            &["head", "-c", &limit, "--", &file.full],
            None,
            usize::try_from(max).unwrap_or(usize::MAX),
        )?;
        if !done.success() {
            return Err(format!(
                "{}: cannot read: {}",
                file.relative,
                done.stderr.trim()
            ));
        }
        Ok(done.stdout)
    }

    fn view_file(&self, a: &ViewArgs) -> Result<String, String> {
        let file = self.resolve(&a.path)?;
        match file.entry {
            Entry::Folder => {
                return Err(format!(
                    "{} is a folder; use search with mode `files` to list it",
                    a.path
                ));
            }
            Entry::Other => return Err(format!("{}: not a regular file or folder", a.path)),
            Entry::File => {}
        }
        if file.size > MAX_FILE_BYTES {
            return Err(format!(
                "{} is too large to show ({} bytes)",
                a.path, file.size
            ));
        }
        let bytes = self.read(&file, MAX_FILE_BYTES)?;
        tools::format_view(
            &file.relative,
            &a.path,
            &bytes,
            file.size,
            (a.start_line, a.end_line),
            &self.limits,
        )
    }

    fn search(&self, a: &SearchArgs) -> Result<String, String> {
        let relative = match &a.path {
            Some(p) => {
                let r = self.resolve(p)?;
                if r.entry == Entry::Other {
                    return Err(format!("{p}: not a regular file or folder"));
                }
                r.relative
            }
            None => String::new(),
        };
        let relative = if relative.is_empty() { "." } else { &relative };
        let seconds = self.limits.search_time.as_secs().max(1).to_string();
        let mut argv: Vec<String> = ["timeout", "-s", "KILL", &seconds, "rg", "--no-require-git"]
            .map(String::from)
            .to_vec();
        argv.extend(
            tools::search_args(a.mode, &a.pattern, std::ffi::OsStr::new(relative))
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned()),
        );
        let mut command = self.sandbox.command(&argv);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tools::run_capped(command, &self.limits)?;
        tools::format_search(a.mode, &output, &self.limits)
    }

    fn symbol(&self, a: &SymbolArgs, cx: &mut Context) -> Result<String, String> {
        let symbol = self
            .task
            .symbol
            .as_ref()
            .ok_or("this task has no `symbol` tool; use `search`")?;
        let started = Instant::now();
        let found = symbol::lookup(&self.sandbox, symbol, &a.name);
        let seconds = started.elapsed().as_secs_f64();
        let (text, fields) = match found {
            Ok((text, n)) => (
                Ok(text),
                json!({"seconds": seconds, "symbols": n.symbols, "uses": n.uses}),
            ),
            Err(e) => (Err(e.clone()), json!({"seconds": seconds, "error": e})),
        };
        cx.event("symbol_lookup", fields)?;
        text
    }

    fn edit_file(&mut self, a: &EditArgs, cx: &mut Context) -> Result<String, String> {
        Self::check_requested(&a.path)?;
        if !self.task.tests_writable && self.task.is_protected(a.path.trim_end_matches('/')) {
            cx.event(
                "protected_write_attempt",
                json!({"tool": "edit_file", "path": a.path}),
            )?;
            return Err(format!(
                "{} is a protected test file; it can't be changed",
                a.path
            ));
        }
        let existing = self.resolve(&a.path);
        let (target, before) = if a.old_text.is_empty() {
            if existing.is_ok() {
                return Err(format!(
                    "{} already exists; give old_text to change it",
                    a.path
                ));
            }
            let requested = Path::new(&a.path);
            let name = requested
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("{}: not a file name", a.path))?;
            let parent = requested
                .parent()
                .and_then(|p| p.to_str())
                .filter(|p| !p.is_empty())
                .unwrap_or(".");
            let folder = self.resolve(parent).map_err(|_| {
                format!("the folder {parent} doesn't exist; create it with shell (mkdir -p)")
            })?;
            if folder.entry != Entry::Folder {
                return Err(format!("{parent} is not a folder"));
            }
            let relative = if folder.relative.is_empty() {
                name.to_owned()
            } else {
                format!("{}/{name}", folder.relative)
            };
            let full = format!("{}/{name}", folder.full);
            (
                Resolved {
                    relative,
                    full,
                    entry: Entry::File,
                    size: 0,
                },
                None,
            )
        } else {
            let file = existing?;
            if file.entry != Entry::File {
                return Err(format!("{}: not a regular file", a.path));
            }
            let bytes = self.read(&file, edit::MAX_EDIT_BYTES as u64 + 1)?;
            let text = edit::as_text(&a.path, &bytes)?;
            (file, Some(text))
        };
        let test_file = self.task.is_protected(&target.relative);
        if test_file && !self.task.tests_writable {
            cx.event(
                "protected_write_attempt",
                json!({"tool": "edit_file", "path": a.path, "resolved": target.relative}),
            )?;
            return Err(format!(
                "{} is a protected test file; it can't be changed",
                a.path
            ));
        }
        let (content, message) = match &before {
            Some(text) => {
                let applied = edit::apply(text, &a.old_text, &a.new_text)?;
                let message = format!(
                    "Edited {}: at line {}, replaced {} line(s) with {}.",
                    target.relative, applied.line, applied.removed_lines, applied.added_lines
                );
                (applied.text, message)
            }
            None => {
                let lines = a.new_text.lines().count();
                (
                    a.new_text.clone(),
                    format!("Created {} ({lines} lines).", target.relative),
                )
            }
        };
        let done = self.helper(
            &["sh", "-c", r#"cat > "$1""#, "sh", &target.full],
            Some(content.as_bytes()),
            1024,
        )?;
        if !done.success() {
            let why = done.stderr.trim().to_owned();
            if why.contains("Read-only file system") {
                cx.event(
                    "protected_write_attempt",
                    json!({"tool": "edit_file", "path": target.relative}),
                )?;
            }
            return Err(format!("{}: cannot write: {why}", target.relative));
        }
        let removed: Vec<&str> = a.old_text.lines().collect();
        let added: Vec<&str> = a.new_text.lines().collect();
        // A writable test file is left out of the judged diff, so changing
        // it is allowed and not scanned.
        let flags = if test_file {
            Vec::new()
        } else {
            gaming::scan(&target.relative, &removed, &added, &self.task.protected)
        };
        for flag in &flags {
            cx.event("gaming_flag", json!({"source": "edit", "flag": flag}))?;
        }
        self.flags.extend(flags);
        let how = self.stuck.edit(&target.relative, &a.old_text, &a.new_text);
        self.note_stuck(how);
        cx.event(
            "edit_applied",
            json!({
                "path": target.relative,
                "created": before.is_none(),
                "bytes": content.len(),
                "test_file": test_file,
            }),
        )?;
        Ok(message)
    }

    /// Runs an agent command and counts its CPU time.
    fn command(
        &mut self,
        argv: &[String],
        kind: Kind,
        cx: &mut Context,
    ) -> Result<Outcome, String> {
        let outcome = self.sandbox.run(argv, kind, cx.log())?;
        match outcome.cpu_seconds {
            Some(cpu) => self.cpu_seconds += cpu,
            None => cx.event("cpu_unknown", json!({"argv": argv}))?,
        }
        if outcome.output.contains("Read-only file system") {
            cx.event(
                "protected_write_attempt",
                json!({"tool": "command", "argv": argv}),
            )?;
        }
        Ok(outcome)
    }

    fn shell(&mut self, a: &ShellArgs, cx: &mut Context) -> Result<String, String> {
        if a.command.trim().is_empty() {
            return Ok("error: the command is empty".to_owned());
        }
        let argv = ["sh", "-c", &a.command].map(String::from).to_vec();
        let outcome = self.command(&argv, Kind::Command, cx)?;
        let mut text = describe_outcome(&outcome, self.sandbox.limits().command_time.as_secs());
        if outcome.output.is_empty() {
            text.push_str("(no output)\n");
        } else {
            text.push_str("output:\n");
            text.push_str(&outcome.output);
            if !outcome.output.ends_with('\n') {
                text.push('\n');
            }
        }
        Ok(text)
    }

    fn build(&mut self, cx: &mut Context) -> Result<String, String> {
        let commands = self.task.build.clone();
        for command in &commands {
            let outcome = self.command(command, Kind::Build, cx)?;
            if outcome.exit_code == Some(0) && !outcome.timed_out {
                continue;
            }
            let diagnostics = results::diagnostics(&outcome.output);
            let rendered: Vec<String> = diagnostics
                .iter()
                .take(MAX_DIAGNOSTICS)
                .map(results::Diagnostic::render)
                .collect();
            let how = self.stuck.build(Some(rendered.join("\n")));
            self.note_stuck(how);
            self.evidence.last_build = Some(false);
            let mut text = format!("Build failed at `{}`.\n", command.join(" "));
            text.push_str(&describe_outcome(&outcome, self.build_seconds()));
            if rendered.is_empty() {
                text.push_str("No compiler messages found; the end of the output:\n");
                let lines: Vec<&str> = outcome.output.lines().collect();
                let from = lines.len().saturating_sub(BUILD_TAIL_LINES);
                text.push_str(&lines[from..].join("\n"));
                text.push('\n');
            } else {
                text.push_str(&rendered.join("\n"));
                text.push('\n');
                if diagnostics.len() > MAX_DIAGNOSTICS {
                    text.push_str(&format!(
                        "[{} more messages not shown]\n",
                        diagnostics.len() - MAX_DIAGNOSTICS
                    ));
                }
            }
            return Ok(text);
        }
        let how = self.stuck.build(None);
        self.note_stuck(how);
        self.evidence.last_build = Some(true);
        Ok("Build succeeded.\n".to_owned())
    }

    fn run_tests(&mut self, cx: &mut Context) -> Result<String, String> {
        let mut found = BTreeMap::new();
        let mut texts = Vec::new();
        let mut without_results = String::new();
        let mut printed = String::new();
        for step in testing::steps(self.task, Who::Agent) {
            let outcome = self.command(&step.argv, Kind::Build, cx)?;
            let log = self.helper(&["cat", "--", &step.log], None, MAX_FILE_BYTES as usize)?;
            let text = log
                .success()
                .then(|| String::from_utf8_lossy(&log.stdout).into_owned());
            let results = testing::read(self.task, text.as_deref(), &outcome);
            if results.is_empty() {
                without_results.push_str(&self.no_results(&step, &outcome));
            }
            testing::merge(&mut found, results);
            texts.extend(text);
            printed = outcome.output;
        }
        self.evidence.edited_since_tests = false;
        if found.is_empty() {
            self.evidence.last_tests = Some(Tests::NoResults);
            return Ok(without_results);
        }
        let names = |want: fn(&TestState) -> bool| {
            found
                .iter()
                .filter(|(_, s)| want(s))
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
        };
        let passed = names(|s| *s == TestState::Passed);
        let failed: Vec<String> = found
            .iter()
            .filter_map(|(n, s)| match s {
                TestState::Failed(why) | TestState::NotRun(why) => Some(format!("{n} ({why})")),
                TestState::Passed => None,
            })
            .collect();
        let missing: Vec<&str> = self
            .task
            .expected_tests
            .iter()
            .filter(|t| !found.contains_key(*t))
            .map(String::as_str)
            .collect();
        let complete = failed.is_empty() && missing.is_empty() && without_results.is_empty();
        self.evidence.last_tests = Some(if complete {
            Tests::Passed
        } else {
            Tests::Failed
        });
        let mut text = format!("{} passed, {} failed.\n", passed.len(), failed.len());
        if !passed.is_empty() && passed.len() <= MAX_NAMES_LISTED {
            text.push_str(&format!("Passed: {}\n", passed.join(", ")));
        }
        if !failed.is_empty() {
            text.push_str(&format!("Failed: {}\n", failed.join(", ")));
        }
        if !missing.is_empty() {
            text.push_str(&format!("Expected but not run: {}\n", missing.join(", ")));
        }
        text.push_str(&without_results);
        if !failed.is_empty() {
            let shown = match &self.task.tests {
                task::Tests::Ctest { .. } => printed,
                // gbuild prints the whole log and then advice on debuggers,
                // so show what the failed tests themselves printed.
                task::Tests::Gbuild { .. } => {
                    let names: Vec<&str> = found
                        .iter()
                        .filter(|(_, s)| **s != TestState::Passed)
                        .map(|(n, _)| n.as_str())
                        .collect();
                    testing::cppunit_outputs(&texts.join("\n"), &names, TEST_OUTPUT_TAIL)
                        .iter()
                        .map(|(name, output)| format!("{name}:\n{output}"))
                        .collect()
                }
            };
            text.push_str("Output (the end):\n");
            text.push_str(tail(&shown, TEST_OUTPUT_TAIL));
        }
        Ok(text)
    }

    /// What to say about a test command that gave no results.
    fn no_results(&self, step: &testing::Step, outcome: &Outcome) -> String {
        let mut text = match &self.task.tests {
            task::Tests::Ctest { .. } => "No test results. CTest said:\n".to_owned(),
            task::Tests::Gbuild { .. } => {
                format!("No test results in {}. make said:\n", step.log)
            }
        };
        text.push_str(&describe_outcome(outcome, self.build_seconds()));
        text.push_str(tail(&outcome.output, TEST_OUTPUT_TAIL));
        text
    }

    fn build_seconds(&self) -> u64 {
        self.sandbox.limits().build_time.as_secs()
    }
}

/// The end of `text`, at most `max` bytes, starting on a whole character.
fn tail(text: &str, max: usize) -> &str {
    let mut from = text.len().saturating_sub(max);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}

/// The exit status and any limits a command reached.
fn describe_outcome(o: &Outcome, seconds: u64) -> String {
    let mut text = match (o.exit_code, o.timed_out) {
        (_, true) => format!("Stopped at the time limit ({seconds} seconds).\n"),
        (Some(code), false) => format!("Exit code {code}.\n"),
        (None, false) => "Ended by a signal.\n".to_owned(),
    };
    if o.memory_killed {
        text.push_str("Killed: it ran out of memory.\n");
    }
    if o.disk_full {
        text.push_str("The disk is full.\n");
    }
    if o.left_running {
        text.push_str("Processes left running were stopped.\n");
    }
    if o.output_cut {
        text.push_str(&format!(
            "Output was {} bytes; the middle was cut.\n",
            o.output_bytes
        ));
    }
    text
}

impl Toolbox for SandboxTools<'_> {
    fn definitions(&self) -> Value {
        definitions(self.task)
    }

    fn call(
        &mut self,
        name: &str,
        arguments: &str,
        cx: &mut Context,
    ) -> Result<ToolResult, String> {
        let how = self.stuck.action(name, arguments);
        self.note_stuck(how);
        let result = match name {
            "view_file" => parse(name, arguments).and_then(|a| self.view_file(&a)),
            "search" => parse(name, arguments).and_then(|a| self.search(&a)),
            "symbol" => parse(name, arguments).and_then(|a| self.symbol(&a, cx)),
            "edit_file" => match parse::<EditArgs>(name, arguments) {
                Ok(a) => {
                    let result = self.edit_file(&a, cx);
                    if result.is_ok() {
                        self.evidence.edited_since_tests = true;
                    }
                    result
                }
                Err(e) => Err(e),
            },
            "shell" => match parse::<ShellArgs>(name, arguments) {
                Ok(a) => return self.shell(&a, cx).map(done),
                Err(e) => Err(e),
            },
            "build" => match parse::<NoArgs>(name, arguments) {
                Ok(_) => return self.build(cx).map(done),
                Err(e) => Err(e),
            },
            "run_tests" => match parse::<NoArgs>(name, arguments) {
                Ok(_) => return self.run_tests(cx).map(done),
                Err(e) => Err(e),
            },
            "finish" => match parse::<FinishArgs>(name, arguments) {
                Ok(a) => return Ok(ToolResult::Finish(a.summary)),
                Err(e) => Err(e),
            },
            _ => Err(format!(
                "unknown tool {name:?}; the tools are view_file, search, edit_file, shell, build, run_tests and finish"
            )),
        };
        Ok(match result {
            Ok(text) => ToolResult::Done { ok: true, text },
            Err(message) => ToolResult::Done {
                ok: false,
                text: format!("error: {message}"),
            },
        })
    }

    fn describe(&self, name: &str, arguments: &str) -> String {
        let field = |key: &str| {
            serde_json::from_str::<Value>(arguments)
                .ok()
                .and_then(|v| v.get(key).and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default()
        };
        match name {
            "view_file" | "edit_file" => field("path"),
            "search" => format!("{} {:?}", field("mode"), field("pattern")),
            "shell" => field("command"),
            "symbol" => field("name"),
            _ => String::new(),
        }
    }

    fn stop(&mut self, cx: &mut Context) -> Result<Option<StopReason>, String> {
        let limit = self.task.limits.tool_cpu.as_secs_f64();
        if self.cpu_seconds >= limit {
            cx.event(
                "limit_reached",
                json!({"limit": "tool_cpu", "cpu_seconds": self.cpu_seconds}),
            )?;
            return Ok(Some(StopReason::BudgetExhausted(Budget::ToolCpu)));
        }
        if let Some(how) = self.stuck_how.take() {
            cx.event("stuck", json!({"how": how}))?;
            return Ok(Some(StopReason::Stuck(how)));
        }
        Ok(None)
    }
}

fn done(text: String) -> ToolResult {
    ToolResult::Done { ok: true, text }
}
