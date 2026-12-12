//! The read-only tools: `view_file` and `search`, confined to one folder.
//!
//! Every path comes from the model, so it is untrusted. It is resolved
//! through symbolic links and must then lie inside the root, have no hidden
//! part, and be a regular file or folder. The folder is assumed not to change
//! while a run reads it: Qwen can't write, and the maintainer picks it.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub view_lines: usize,
    pub view_bytes: usize,
    pub search_results: usize,
    pub search_bytes: usize,
    pub search_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            view_lines: 400,
            view_bytes: 32 * 1024,
            search_results: 100,
            search_bytes: 32 * 1024,
            search_time: Duration::from_secs(10),
        }
    }
}

/// Files larger than this are refused outright rather than read.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// A longer line is cut, so one minified line can't use the whole result.
const MAX_LINE_CHARS: usize = 1000;
/// Ripgrep's own cut for long matching lines.
const SEARCH_COLUMNS: &str = "--max-columns=300";
/// How many leading bytes are checked for a NUL to call a file binary.
const BINARY_PROBE_BYTES: usize = 8192;
const MAX_STDERR_BYTES: u64 = 4096;

/// The folder a run may read, as a canonical path.
#[derive(Debug, Clone)]
pub struct Root(PathBuf);

impl Root {
    /// # Errors
    ///
    /// Fails if `dir` isn't a folder, or is `/`, the home folder or a folder
    /// above it.
    pub fn new(dir: &Path, home: Option<&Path>) -> Result<Self, String> {
        let root = dir
            .canonicalize()
            .map_err(|e| format!("cannot use {}: {e}", dir.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a folder", root.display()));
        }
        if root.parent().is_none() {
            return Err("refusing to use / as the root".to_owned());
        }
        if let Some(home) = home.and_then(|h| h.canonicalize().ok())
            && home.starts_with(&root)
        {
            return Err(format!(
                "refusing {}: it is or contains the home folder",
                root.display()
            ));
        }
        Ok(Self(root))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Resolves a path from the model to a file or folder inside the root,
    /// returning the canonical path and its form relative to the root.
    fn resolve(&self, requested: &str) -> Result<(PathBuf, PathBuf), String> {
        let path = Path::new(requested);
        if path.is_absolute() {
            return Err(format!(
                "{requested}: use a path relative to the folder, not an absolute one"
            ));
        }
        if has_hidden_part(path) {
            return Err(format!(
                "{requested}: paths with a part starting with '.' are not allowed"
            ));
        }
        let full = self
            .0
            .join(path)
            .canonicalize()
            .map_err(|e| format!("{requested}: {}", describe_io(&e)))?;
        let Ok(relative) = full.strip_prefix(&self.0) else {
            return Err(format!("{requested}: outside the folder"));
        };
        // A symbolic link may lead somewhere hidden inside the root.
        if has_hidden_part(relative) {
            return Err(format!(
                "{requested}: leads to a path with a part starting with '.'"
            ));
        }
        let kind = fs::metadata(&full)
            .map_err(|e| format!("{requested}: {}", describe_io(&e)))?
            .file_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(format!("{requested}: not a regular file or folder"));
        }
        let relative = relative.to_path_buf();
        Ok((full, relative))
    }
}

/// Formats lines of a file for the model: numbered, within the limits, with
/// a note where the output was cut. `shown` is the path to print and
/// `requested` the one the model gave, for messages. `size` is the file's
/// full size, which may be more than `bytes` holds.
///
/// # Errors
///
/// Returns a message for the model for a binary file, a range that doesn't
/// fit the file, or a large file shown without a range.
pub fn format_view(
    shown: &str,
    requested: &str,
    bytes: &[u8],
    size: u64,
    (start, end): (Option<usize>, Option<usize>),
    limits: &Limits,
) -> Result<String, String> {
    let path = requested;
    if bytes[..bytes.len().min(BINARY_PROBE_BYTES)].contains(&0) {
        return Err(format!("{path} is a binary file ({size} bytes)"));
    }
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();

    let (first, last) = match (start, end) {
        (None, None) => {
            if total > limits.view_lines || bytes.len() > limits.view_bytes {
                return Err(format!(
                    "{path} has {total} lines ({size} bytes); give start_line and end_line, at most {} lines",
                    limits.view_lines
                ));
            }
            (1, total)
        }
        (start, end) => {
            let first = start.unwrap_or(1).max(1);
            let last = end.unwrap_or(total).min(total);
            if first > total {
                return Err(format!("{path} has only {total} lines"));
            }
            if last < first {
                return Err(format!("end_line {last} is before start_line {first}"));
            }
            (first, last)
        }
    };

    let mut out = format!("{} (lines {first}-{last} of {total})", shown);
    if matches!(text, std::borrow::Cow::Owned(_)) {
        out.push_str(" [bytes that aren't valid UTF-8 are shown as \u{fffd}]");
    }
    out.push('\n');
    let header = out.len();
    let mut shown_to = first - 1;
    for (n, line) in lines[first - 1..last].iter().enumerate() {
        let number = first + n;
        if number - first >= limits.view_lines {
            break;
        }
        let mut entry = format!("{number}\t");
        let chars = line.chars().count();
        if chars > MAX_LINE_CHARS {
            entry.extend(line.chars().take(MAX_LINE_CHARS));
            entry.push_str(&format!(" [line cut: {chars} characters]"));
        } else {
            entry.push_str(line);
        }
        entry.push('\n');
        if out.len() - header + entry.len() > limits.view_bytes {
            break;
        }
        out.push_str(&entry);
        shown_to = number;
    }
    if shown_to < last {
        out.push_str(&format!(
            "[cut at {} lines or {} KB; continue from line {}]\n",
            limits.view_lines,
            limits.view_bytes / 1024,
            shown_to + 1
        ));
    }
    Ok(out)
}

pub fn has_hidden_part(path: &Path) -> bool {
    path.components().any(|part| match part {
        Component::Normal(name) => name.as_encoded_bytes().starts_with(b"."),
        Component::ParentDir => true,
        Component::CurDir | Component::RootDir | Component::Prefix(_) => false,
    })
}

fn describe_io(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "no such file or folder".to_owned(),
        io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        _ => e.to_string(),
    }
}

/// The tool definitions sent to the model.
pub fn definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "view_file",
                "description": "Show a file's lines, numbered. Paths are relative to the folder. A file over 400 lines or 32 KB needs a line range; one call shows at most 400 lines.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path relative to the folder"},
                        "start_line": {"type": "integer", "minimum": 1, "description": "First line to show (from 1)"},
                        "end_line": {"type": "integer", "minimum": 1, "description": "Last line to show"}
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search",
                "description": "Search the folder with ripgrep. Mode `text` finds lines matching a regular expression, with file and line number. Mode `files` lists files whose names match a glob such as `*.cpp`. Hidden files are skipped; so are files Git ignores, except in mode `files`. At most 100 results.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "mode": {"type": "string", "enum": ["text", "files"]},
                        "pattern": {"type": "string", "description": "Regular expression (text) or glob (files)"},
                        "path": {"type": "string", "description": "File or folder to search, relative to the folder; default: all of it"}
                    },
                    "required": ["mode", "pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "finish",
                "description": "End the run with your answer. Cite the files and line numbers that support it. If the folder doesn't contain the answer, say so.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "answer": {"type": "string"}
                    },
                    "required": ["answer"]
                }
            }
        }
    ])
}

/// A tool call, parsed and checked against its schema.
#[derive(Debug, PartialEq, Eq)]
pub enum Call {
    ViewFile {
        path: String,
        start_line: Option<usize>,
        end_line: Option<usize>,
    },
    Search {
        mode: SearchMode,
        pattern: String,
        path: Option<String>,
    },
    Finish {
        answer: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    Text,
    Files,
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
struct FinishArgs {
    answer: String,
}

impl Call {
    /// # Errors
    ///
    /// Returns a message for the model when the tool is unknown or its
    /// arguments don't fit the schema.
    pub fn parse(name: &str, arguments: &str) -> Result<Self, String> {
        // An empty argument string is how some servers send "no arguments".
        let arguments = if arguments.trim().is_empty() {
            "{}"
        } else {
            arguments
        };
        let bad = |e: serde_json::Error| format!("bad arguments for {name}: {e}");
        match name {
            "view_file" => {
                let a: ViewArgs = serde_json::from_str(arguments).map_err(bad)?;
                Ok(Self::ViewFile {
                    path: a.path,
                    start_line: a.start_line,
                    end_line: a.end_line,
                })
            }
            "search" => {
                let a: SearchArgs = serde_json::from_str(arguments).map_err(bad)?;
                Ok(Self::Search {
                    mode: a.mode,
                    pattern: a.pattern,
                    path: a.path,
                })
            }
            "finish" => {
                let a: FinishArgs = serde_json::from_str(arguments).map_err(bad)?;
                Ok(Self::Finish { answer: a.answer })
            }
            _ => Err(format!(
                "unknown tool {name:?}; the tools are view_file, search and finish"
            )),
        }
    }
}

pub struct Tools {
    root: Root,
    ripgrep: PathBuf,
    limits: Limits,
}

impl Tools {
    pub fn new(root: Root, ripgrep: PathBuf, limits: Limits) -> Self {
        Self {
            root,
            ripgrep,
            limits,
        }
    }

    /// Shows lines of a file. Errors are messages for the model.
    pub fn view_file(
        &self,
        path: &str,
        start: Option<usize>,
        end: Option<usize>,
    ) -> Result<String, String> {
        let (full, relative) = self.root.resolve(path)?;
        if full.is_dir() {
            return Err(format!(
                "{path} is a folder; use search with mode `files` to list it"
            ));
        }
        let size = fs::metadata(&full).map_err(|e| describe_io(&e))?.len();
        if size > MAX_FILE_BYTES {
            return Err(format!("{path} is too large to show ({size} bytes)"));
        }
        let mut bytes = Vec::new();
        fs::File::open(&full)
            .and_then(|f| f.take(MAX_FILE_BYTES).read_to_end(&mut bytes))
            .map_err(|e| format!("{path}: {}", describe_io(&e)))?;
        format_view(
            &relative.display().to_string(),
            path,
            &bytes,
            size,
            (start, end),
            &self.limits,
        )
    }

    /// Runs ripgrep. Errors are messages for the model.
    pub fn search(
        &self,
        mode: SearchMode,
        pattern: &str,
        path: Option<&str>,
    ) -> Result<String, String> {
        let relative = match path {
            Some(p) => self.root.resolve(p)?.1,
            None => PathBuf::new(),
        };
        // The root itself resolves to an empty path, which ripgrep can't take.
        let relative = if relative.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            relative
        };
        let mut command = Command::new(&self.ripgrep);
        command
            .current_dir(self.root.path())
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(search_args(mode, pattern, relative.as_os_str()));
        let output = run_capped(command, &self.limits)?;
        format_search(mode, &output, &self.limits)
    }
}

/// Ripgrep's arguments for a search of `relative`, which must already be
/// checked; `.` is the whole folder.
pub fn search_args(mode: SearchMode, pattern: &str, relative: &OsStr) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--no-config", "--color=never", "--no-messages"]
        .map(OsString::from)
        .to_vec();
    match mode {
        SearchMode::Text => {
            args.extend(
                [
                    "--line-number",
                    "--with-filename",
                    "--no-heading",
                    SEARCH_COLUMNS,
                    "--max-columns-preview",
                    "-e",
                    pattern,
                ]
                .map(OsString::from),
            );
        }
        SearchMode::Files => {
            // A glob is an override in ripgrep, so it would also list
            // hidden files. The last matching glob wins, so this one keeps
            // every hidden path out, whatever the pattern says.
            args.push("--files".into());
            args.push(format!("--iglob={pattern}").into());
            args.push("--iglob=!.*".into());
        }
    }
    args.push("--".into());
    args.push(relative.to_owned());
    args
}

/// Formats ripgrep's results for the model.
///
/// # Errors
///
/// Returns a message for the model when ripgrep failed.
pub fn format_search(
    mode: SearchMode,
    output: &Captured,
    limits: &Limits,
) -> Result<String, String> {
    // ripgrep: 0 found something, 1 found nothing, 2 an error.
    if output.status == Some(2) && output.lines.is_empty() {
        let message = output.stderr.trim();
        return Err(if message.is_empty() {
            "search failed".to_owned()
        } else {
            format!("search failed: {message}")
        });
    }
    if output.lines.is_empty() {
        return Ok(if output.timed_out {
            format!(
                "no results within {} seconds; narrow the search",
                limits.search_time.as_secs()
            )
        } else {
            "no results".to_owned()
        });
    }
    // A second guard: no listed path may have a hidden part.
    let lines = output
        .lines
        .iter()
        .map(|l| l.strip_prefix("./").unwrap_or(l))
        .filter(|l| mode == SearchMode::Text || !has_hidden_part(Path::new(l)))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return Ok("no results".to_owned());
    }
    let mut out = lines.join("\n");
    out.push('\n');
    if output.cut {
        out.push_str(&format!(
            "[cut at {} results or {} KB; narrow the search]\n",
            limits.search_results,
            limits.search_bytes / 1024
        ));
    } else if output.timed_out {
        out.push_str(&format!(
            "[stopped after {} seconds; results may be missing]\n",
            limits.search_time.as_secs()
        ));
    }
    Ok(out)
}

/// What a capped run of ripgrep printed.
pub struct Captured {
    pub lines: Vec<String>,
    pub stderr: String,
    pub status: Option<i32>,
    pub cut: bool,
    pub timed_out: bool,
}

/// Runs a command, collecting at most the result and byte limits of its
/// output lines, and killing it once it has enough or runs out of time.
/// Runs ripgrep (`command`, with stdout and stderr piped) and keeps at most
/// the result limits, stopping it at the time limit.
///
/// # Errors
///
/// Fails if it can't be started or waited for.
pub fn run_capped(mut command: Command, limits: &Limits) -> Result<Captured, String> {
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run ripgrep: {e}"))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let deadline = Instant::now() + limits.search_time;

    let (lines_tx, lines_rx) = mpsc::channel();
    let max_line = (limits.search_bytes as u64).max(1);
    let out_reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            match (&mut reader).take(max_line).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                    if lines_tx.send(text).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let err_reader = thread::spawn(move || {
        let mut text = Vec::new();
        // A read error only loses the error message, which is optional.
        let _ = stderr.take(MAX_STDERR_BYTES).read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });

    let mut lines = Vec::new();
    let mut bytes = 0;
    let mut cut = false;
    let mut timed_out = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match lines_rx.recv_timeout(left) {
            Ok(line) => {
                if lines.len() == limits.search_results
                    || bytes + line.len() + 1 > limits.search_bytes
                {
                    cut = true;
                    break;
                }
                bytes += line.len() + 1;
                lines.push(line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Stopping early: the process may still be running. Killing a process
    // that has already exited returns an error, which is ignored.
    if cut || timed_out {
        let _ = child.kill();
    }
    drop(lines_rx);
    let status = child
        .wait()
        .map_err(|e| format!("ripgrep did not exit cleanly: {e}"))?;
    let _ = out_reader.join();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(Captured {
        lines,
        stderr,
        status: status.code(),
        cut,
        timed_out,
    })
}

/// Finds a program on `PATH`, because the tools run it with an empty
/// environment.
pub fn find_program(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path_var?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Scratch, ripgrep};
    use std::os::unix::fs::symlink;

    /// A tree with a root folder inside a scratch folder, so tests can
    /// place files just outside the root.
    fn tree() -> (Scratch, Tools) {
        let scratch = Scratch::new();
        scratch.write("root/src/main.cpp", "int main() {\n  return 0;\n}\n");
        scratch.write("root/notes.txt", "alpha\nbeta\n-v flag\n");
        scratch.write("root/.git/config", "secret\n");
        scratch.write("root/.env", "KEY=secret\n");
        scratch.write("outside.txt", "secret\n");
        let root = Root::new(&scratch.path().join("root"), None).unwrap();
        let tools = Tools::new(root, ripgrep(), Limits::default());
        (scratch, tools)
    }

    fn view(tools: &Tools, path: &str) -> Result<String, String> {
        tools.view_file(path, None, None)
    }

    #[test]
    fn reads_a_file_inside_the_root() {
        let (_s, tools) = tree();
        let out = view(&tools, "src/main.cpp").unwrap();
        assert!(out.starts_with("src/main.cpp (lines 1-3 of 3)\n"), "{out}");
        assert!(out.contains("2\t  return 0;\n"));
        assert!(view(&tools, "./src/../src/main.cpp").is_err());
    }

    #[test]
    fn rejects_paths_outside_the_root() {
        let (scratch, tools) = tree();
        assert!(view(&tools, "../outside.txt").is_err());
        assert!(view(&tools, "src/../../outside.txt").is_err());
        let absolute = scratch.path().join("outside.txt");
        assert!(view(&tools, absolute.to_str().unwrap()).is_err());
        assert!(view(&tools, "/etc/passwd").is_err());
    }

    #[test]
    fn rejects_symbolic_links_that_leave_the_root_or_reach_hidden_files() {
        let (scratch, tools) = tree();
        let root = scratch.path().join("root");
        symlink(scratch.path().join("outside.txt"), root.join("out.txt")).unwrap();
        symlink("/etc", root.join("etc")).unwrap();
        symlink(root.join(".git/config"), root.join("config")).unwrap();
        symlink(root.join("src/main.cpp"), root.join("inside.cpp")).unwrap();
        assert!(view(&tools, "out.txt").unwrap_err().contains("outside"));
        assert!(view(&tools, "etc/passwd").is_err());
        assert!(view(&tools, "config").unwrap_err().contains("'.'"));
        assert!(view(&tools, "inside.cpp").is_ok());
    }

    #[test]
    fn rejects_hidden_paths() {
        let (_s, tools) = tree();
        assert!(view(&tools, ".git/config").is_err());
        assert!(view(&tools, ".env").is_err());
        assert!(view(&tools, "src/../.env").is_err());
        let found = tools.search(SearchMode::Text, "secret", None).unwrap();
        assert_eq!(found, "no results");
        assert!(tools.search(SearchMode::Text, "x", Some(".git")).is_err());
    }

    #[test]
    fn rejects_special_files() {
        let (scratch, tools) = tree();
        let fifo = scratch.path().join("root/pipe");
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success());
        assert!(view(&tools, "pipe").unwrap_err().contains("not a regular"));
        symlink("/dev/null", scratch.path().join("root/null")).unwrap();
        assert!(view(&tools, "null").is_err());
    }

    #[test]
    fn refuses_unsafe_roots() {
        assert!(Root::new(Path::new("/"), None).is_err());
        let scratch = Scratch::new();
        scratch.write("home/user/file", "x");
        let home = scratch.path().join("home/user");
        assert!(Root::new(&home, Some(&home)).is_err());
        assert!(Root::new(&scratch.path().join("home"), Some(&home)).is_err());
        assert!(Root::new(&scratch.path().join("nope"), None).is_err());
    }

    #[test]
    fn large_files_need_a_range_and_results_are_cut() {
        let (scratch, tools) = tree();
        let text: String = (1..=1000).map(|n| format!("line {n}\n")).collect();
        scratch.write("root/big.txt", &text);
        let err = view(&tools, "big.txt").unwrap_err();
        assert!(err.contains("1000 lines"), "{err}");
        let out = tools.view_file("big.txt", Some(10), Some(900)).unwrap();
        assert!(out.contains("10\tline 10\n"));
        assert!(out.contains("409\tline 409\n"));
        assert!(!out.contains("410\tline 410"));
        assert!(out.contains("continue from line 410"), "{out}");
        assert!(tools.view_file("big.txt", Some(2000), None).is_err());
        assert!(tools.view_file("big.txt", Some(9), Some(3)).is_err());
    }

    #[test]
    fn handles_binary_invalid_text_and_long_lines() {
        let (scratch, tools) = tree();
        scratch.write("root/blob.bin", b"ELF\0\x01\x02");
        assert!(view(&tools, "blob.bin").unwrap_err().contains("binary"));
        scratch.write("root/latin1.txt", b"caf\xe9\n");
        let out = view(&tools, "latin1.txt").unwrap();
        assert!(
            out.contains("caf\u{fffd}") && out.contains("valid UTF-8"),
            "{out}"
        );
        scratch.write("root/long.js", "x".repeat(5000));
        let out = view(&tools, "long.js").unwrap();
        assert!(out.contains("[line cut: 5000 characters]"));
        assert!(out.len() < 1200);
    }

    #[test]
    fn the_byte_limit_cuts_by_whole_lines() {
        let (scratch, tools) = tree();
        let text: String = (1..=300)
            .map(|_| format!("{}\n", "y".repeat(900)))
            .collect();
        scratch.write("root/wide.txt", &text);
        let out = tools.view_file("wide.txt", Some(1), Some(300)).unwrap();
        assert!(out.len() < 33 * 1024);
        assert!(
            out.contains("continue from line"),
            "{}",
            &out[out.len() - 80..]
        );
    }

    #[test]
    fn searches_text_and_file_names() {
        let (_s, tools) = tree();
        let found = tools.search(SearchMode::Text, "return", None).unwrap();
        assert_eq!(found, "src/main.cpp:2:  return 0;\n");
        let files = tools.search(SearchMode::Files, "*.cpp", None).unwrap();
        assert_eq!(files, "src/main.cpp\n");
        let within = tools
            .search(SearchMode::Text, "alpha", Some("notes.txt"))
            .unwrap();
        assert_eq!(within, "notes.txt:1:alpha\n");
        for whole in [".", "./", ""] {
            let found = tools.search(SearchMode::Text, "alpha", Some(whole));
            assert_eq!(found.as_deref(), Ok("notes.txt:1:alpha\n"), "{whole:?}");
        }
    }

    #[test]
    fn listing_files_never_shows_hidden_paths() {
        let (scratch, tools) = tree();
        scratch.write("root/src/.secret.cpp", "x\n");
        for glob in [
            "*",
            "**",
            ".*",
            "*.cpp",
            ".git/*",
            "**/.git/**",
            "{.git,src}/**",
            "[.]env",
            "**/config",
            "!*.txt",
        ] {
            let out = tools.search(SearchMode::Files, glob, None).unwrap();
            for line in out.lines() {
                assert!(!has_hidden_part(Path::new(line)), "{glob}: {out}");
            }
        }
        let all = tools.search(SearchMode::Files, "*", None).unwrap();
        let mut all: Vec<_> = all.lines().collect();
        all.sort_unstable();
        assert_eq!(all, ["notes.txt", "src/main.cpp"]);
    }

    #[test]
    fn a_pattern_starting_with_a_dash_is_not_an_option() {
        let (_s, tools) = tree();
        let found = tools.search(SearchMode::Text, "-v", None).unwrap();
        assert_eq!(found, "notes.txt:3:-v flag\n");
        let files = tools.search(SearchMode::Files, "--files", None).unwrap();
        assert_eq!(files, "no results");
    }

    #[test]
    fn a_bad_pattern_is_an_error_for_the_model() {
        let (_s, tools) = tree();
        let err = tools
            .search(SearchMode::Text, "(unclosed", None)
            .unwrap_err();
        assert!(err.starts_with("search failed"), "{err}");
    }

    #[test]
    fn search_results_are_capped() {
        let (scratch, tools) = tree();
        let text: String = (1..=500).map(|n| format!("match {n}\n")).collect();
        scratch.write("root/many.txt", &text);
        let out = tools.search(SearchMode::Text, "match", None).unwrap();
        assert_eq!(
            out.lines().filter(|l| l.starts_with("many.txt:")).count(),
            100
        );
        assert!(out.contains("[cut at 100 results"));
    }

    #[test]
    fn search_stops_at_its_time_limit() {
        let (_s, mut tools) = tree();
        tools.limits.search_time = Duration::ZERO;
        let out = tools.search(SearchMode::Text, "alpha", None).unwrap();
        assert!(out.contains("seconds"), "{out}");
    }

    #[test]
    fn parses_calls_and_rejects_bad_ones() {
        assert_eq!(
            Call::parse("view_file", r#"{"path":"a","start_line":3}"#),
            Ok(Call::ViewFile {
                path: "a".to_owned(),
                start_line: Some(3),
                end_line: None
            })
        );
        assert!(Call::parse("view_file", r#"{"path":"a","extra":1}"#).is_err());
        assert!(Call::parse("view_file", r#"{"path":"a""#).is_err());
        assert!(Call::parse("view_file", "").is_err());
        assert!(Call::parse("search", r#"{"mode":"regex","pattern":"x"}"#).is_err());
        assert!(Call::parse("view_file", r#"{"path":"a","start_line":-1}"#).is_err());
        assert!(
            Call::parse("shell", "{}")
                .unwrap_err()
                .contains("unknown tool")
        );
        assert_eq!(
            Call::parse("finish", r#"{"answer":"42"}"#),
            Ok(Call::Finish {
                answer: "42".to_owned()
            })
        );
    }
}
