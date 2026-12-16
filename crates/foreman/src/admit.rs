//! `quarry task admit`: turns a past fix into a task, if it makes a fair one.
//!
//! The maintainer writes a draft: a task file without its tests. Admission
//! separates the fix from its tests, runs the tests several times on three
//! versions of the prepared source (see [`assay::admission`]), then writes
//! the task's folder and puts the developers' own fix through the same final
//! check as an agent's diff. A rejected fix leaves no folder, only a log.
//!
//! The project's own code runs here, never Qwen's.

use std::fs;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use assay::admission::{self, Results};
use assay::{Verdict, gaming, measure, verify};
use ledger::events::{EventLog, Tokens};
use ledger::record::write_private;
use pit::{Config, Podman, Sandbox};
use task::{Hidden, Task, refuse_quarry};

use crate::fix::{self, Fix, Stop, rejected};

/// Runs of the tests on each version of the source.
const RUNS: usize = 6;
/// What `stage-task.sh` replaces with the task's folder.
pub(crate) const TASK_DIR: &str = "@TASK_DIR@";
const READ_TIME: Duration = Duration::from_secs(30);
const MAX_TEST_FILE: usize = 1024 * 1024;

/// Each test file's name and contents.
type TestFiles = Vec<(String, Vec<u8>)>;

pub struct Settings {
    /// The draft, as written. The task file is this plus its tests.
    pub draft: Value,
    /// The project's clone, which is only read.
    pub repo: PathBuf,
    pub commit: String,
    /// The prepared source to check in, whatever the draft's `source` says:
    /// that is where the task will run, perhaps on another account.
    pub source: PathBuf,
    /// The task's folder is made here, named after the task.
    pub out: PathBuf,
    pub slot: PathBuf,
    pub log_dir: PathBuf,
    pub require_snapshot: bool,
}

/// How an admission ended, when nothing went wrong with the check itself.
#[derive(Debug)]
pub enum Decision {
    Accepted { folder: PathBuf, record: Value },
    Rejected(Vec<String>),
}

#[derive(Debug)]
pub struct Outcome {
    pub decision: Decision,
    pub log: PathBuf,
}

/// Admits one fix, or says why not.
///
/// # Errors
///
/// Fails if the draft, the repository or the sandbox can't be used, or a
/// file can't be written. That says nothing about the fix.
pub fn run(s: &Settings, progress: &mut dyn Write) -> Result<Outcome, String> {
    let mut task = Task::draft(s.draft.clone()).map_err(|e| format!("the draft: {e}"))?;
    task.source.clone_from(&s.source);
    refuse_quarry(&s.source)?;
    refuse_quarry(&s.repo)?;
    if task.protected.is_empty() {
        return Err("the draft must list the module's tests under protected".to_owned());
    }
    let folder = s.out.join(&task.id);
    if folder.symlink_metadata().is_ok() {
        return Err(format!("{} is already there", folder.display()));
    }
    let run_id = ledger::events::unique_run_id(SystemTime::now(), std::process::id());
    let mut log = EventLog::create(&s.log_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", s.log_dir.display()))?;
    let path = log.path().to_owned();
    write(
        &mut log,
        "admit_start",
        json!({"task": task.to_json(), "fix": s.commit, "runs": RUNS}),
    )?;
    let mut admission = Admission {
        s,
        task,
        run_id,
        log: &mut log,
        progress,
        started: Instant::now(),
    };
    let decision = match admission.decide(&folder) {
        Ok(record) => Decision::Accepted { folder, record },
        Err(Stop::Rejected(reasons)) => Decision::Rejected(reasons),
        Err(Stop::Error(e)) => {
            write(&mut log, "admit_error", json!({"error": e}))?;
            return Err(format!("{e} (log: {})", path.display()));
        }
    };
    let fields = match &decision {
        Decision::Accepted { record, .. } => json!({"accepted": true, "record": record}),
        Decision::Rejected(reasons) => json!({"accepted": false, "reasons": reasons}),
    };
    write(&mut log, "admit_result", fields)?;
    Ok(Outcome {
        decision,
        log: path,
    })
}

fn write(log: &mut EventLog, event: &str, fields: Value) -> Result<(), String> {
    log.write(0, event, Tokens::default(), fields)
        .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))
}

struct Admission<'a> {
    s: &'a Settings,
    task: Task,
    run_id: String,
    log: &'a mut EventLog,
    progress: &'a mut dyn Write,
    started: Instant,
}

impl Admission<'_> {
    fn decide(&mut self, folder: &Path) -> Result<Value, Stop> {
        let fix = fix::read(&self.s.repo, &self.s.commit, &self.task.protected)?;
        write(
            self.log,
            "admit_fix",
            json!({
                "commit": fix.commit,
                "parent": fix.parent,
                "files": fix.files,
                "test_files": fix.test_files,
            }),
        )?;
        let flags = gaming::scan_diff(&String::from_utf8_lossy(&fix.patch), &self.task.protected);
        if !flags.is_empty() {
            return Err(rejected(format!(
                "the cheating scan flags the developers' own fix, so it would flag Qwen's too: {}",
                json!(flags)
            )));
        }

        let podman = Podman::find()?;
        let slot = pit::slots::Slot::new(0, &self.s.slot, &self.task.source)?;
        let limits = crate::sandbox_limits(&self.task.resources);
        let agent = crate::container(&self.task, &slot, self.s.require_snapshot, &limits);
        // As in the final check, nothing is read-only once tests are added.
        let mut check = agent.clone();
        check.protected.clear();

        let visible = self.visible(&podman, &agent)?;
        let (before, files) = self.before(&podman, &check, &fix)?;
        let mut hidden = Hidden {
            dir: folder.join("hidden"),
            files,
            install_at: fix.test_dir.clone(),
            register: None,
            tests: Vec::new(),
        };
        let after = self.after(&podman, &check, &fix, &hidden)?;
        let split = admission::judge(&visible, &before, &after).map_err(Stop::Rejected)?;
        hidden.tests.clone_from(&split.hidden);

        let mut partial = Partial::create(&self.s.out, &self.task.id)?;
        self.write_task(&partial.dir, &fix, &hidden, &split.expected)?;
        // Read back as a run would, with its paths where they are now.
        let mut task = load(&partial.dir)?;
        task.source.clone_from(&self.s.source);
        self.say("the developers' fix, through the final check");
        let found = verify::run(&podman, &check, &task, &fix.patch, &self.run_id, self.log)?;
        if found.verdict != Verdict::VerifiedSuccess || found.rerun {
            return Err(rejected(format!(
                "the final check doesn't pass the developers' own fix: {}{}",
                crate::recheck::verdict_text(found.verdict),
                if found.rerun {
                    format!(", and only after rerunning {}", found.flaky.join(", "))
                } else {
                    format!(" ({})", found.detail)
                }
            )));
        }
        let image_id = podman
            .call(["image", "inspect", "--format", "{{.Id}}", &self.task.image])?
            .trim()
            .to_owned();
        let record = json!({
            "task": self.task.id,
            "fix": fix.commit,
            "parent": fix.parent,
            "fix_files": fix.files,
            "test_files": fix.test_files,
            "fix_lines": measure::changed_lines(&fix.patch),
            "runs_per_version": RUNS,
            "fails_first": split.fails_first,
            "hidden_tests": split.hidden,
            "expected_tests": split.expected.len(),
            "removed_tests": split.removed,
            "image": self.task.image,
            "image_id": image_id,
            "harness_commit": ledger::record::BUILD_COMMIT,
            "run": self.run_id,
            "seconds": self.started.elapsed().as_secs(),
        });
        write_json(&partial.dir.join("admission.json"), &record)?;
        partial.keep(folder)?;
        Ok(record)
    }

    /// The source as the agent gets it, its tests read-only. The build must
    /// also leave nothing behind that a diff would show.
    fn visible(&mut self, podman: &Podman, config: &Config) -> Result<Vec<Results>, Stop> {
        let mut sandbox = self.start(podman, config, "visible")?;
        let runs = self.runs(&mut sandbox, "as the agent gets it")?;
        let diff = sandbox.diff(self.log)?;
        sandbox.remove(self.log)?;
        if diff.bytes == 0 {
            return Ok(runs);
        }
        let names: Vec<String> = diff
            .patch
            .iter()
            .flat_map(|p| p.split(|b| *b == b'\n'))
            .filter_map(|line| line.strip_prefix(b"diff --git "))
            .take(10)
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        Err(rejected(format!(
            "building and testing changes files that build_output doesn't list, so they would \
             be in every diff: {}",
            names.join(", ")
        )))
    }

    /// The fix's tests without the fix. Returns the test files too, whole,
    /// as they are on this source.
    fn before(
        &mut self,
        podman: &Podman,
        config: &Config,
        fix: &Fix,
    ) -> Result<(Vec<Results>, TestFiles), Stop> {
        let mut sandbox = self.start(podman, config, "before")?;
        verify::apply(&sandbox, &fix.test_patch, &[], self.log)?.map_err(|e| {
            rejected(format!(
                "the fix's tests don't apply to the prepared source: {e}"
            ))
        })?;
        let mut files = Vec::new();
        for path in &fix.test_files {
            let argv = ["cat", "--", path].map(str::to_owned);
            let read = sandbox.exec(&argv, None, READ_TIME, MAX_TEST_FILE)?;
            if !read.success() || read.stdout_cut {
                return Err(Stop::Error(format!(
                    "cannot read the test file {path}, or it's over {MAX_TEST_FILE} bytes: {}",
                    read.stderr.trim()
                )));
            }
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            files.push((name, read.stdout));
        }
        let runs = self.runs(&mut sandbox, "before the fix")?;
        sandbox.remove(self.log)?;
        Ok((runs, files))
    }

    fn after(
        &mut self,
        podman: &Podman,
        config: &Config,
        fix: &Fix,
        hidden: &Hidden,
    ) -> Result<Vec<Results>, Stop> {
        let mut sandbox = self.start(podman, config, "after")?;
        verify::apply(&sandbox, &fix.patch, &[], self.log)?
            .map_err(|e| rejected(format!("the fix doesn't apply to the prepared source: {e}")))?;
        verify::add_tests(&sandbox, hidden, "fix's tests")??;
        let runs = self.runs(&mut sandbox, "after the fix")?;
        sandbox.remove(self.log)?;
        Ok(runs)
    }

    fn start(&mut self, podman: &Podman, config: &Config, name: &str) -> Result<Sandbox, Stop> {
        let id = format!("{}-{name}", self.run_id);
        Ok(Sandbox::start(
            podman.clone(),
            config.clone(),
            &id,
            self.log,
        )?)
    }

    /// Builds once, then runs every test [`RUNS`] times. A test program that
    /// doesn't build rejects the fix: a test that needs a name the fix adds
    /// can't be passed from a description of the symptom.
    fn runs(&mut self, sandbox: &mut Sandbox, version: &str) -> Result<Vec<Results>, Stop> {
        self.say(&format!("building {version}"));
        verify::build(sandbox, &self.task, self.log)?
            .map_err(|e| rejected(format!("it doesn't build {version}: {e}")))?;
        let mut runs = Vec::new();
        for n in 1..=RUNS {
            self.say(&format!("testing {version}, {n} of {RUNS}"));
            let ran = verify::run_tests(sandbox, &self.task, None, self.log)?;
            if !ran.problems.is_empty() {
                return Err(Stop::Rejected(
                    ran.problems
                        .iter()
                        .map(|p| format!("{version}: {p}"))
                        .collect(),
                ));
            }
            runs.push(ran.results);
        }
        Ok(runs)
    }

    /// The task's folder, in the form `stage-task.sh` takes. `fix.patch` and
    /// `admission.json` are the maintainer's: staging leaves them behind.
    fn write_task(
        &self,
        dir: &Path,
        fix: &Fix,
        hidden: &Hidden,
        expected: &[String],
    ) -> Result<(), String> {
        for (name, bytes) in &hidden.files {
            write_private(&dir.join("hidden").join(name), bytes)?;
        }
        write_private(&dir.join("fix.patch"), &fix.patch)?;
        let mut file = self.s.draft.clone();
        file["expected_tests"] = json!(expected);
        file["hidden"] = json!({
            "dir": format!("{TASK_DIR}/hidden"),
            "install_at": hidden.install_at,
            "tests": hidden.tests,
        });
        write_json(&dir.join("task.json"), &file)
    }

    fn say(&mut self, what: &str) {
        let _ = writeln!(
            self.progress,
            "admit: {:>4}s {what}",
            self.started.elapsed().as_secs()
        ); // progress only
    }
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let mut text = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    text.push(b'\n');
    write_private(path, &text)
}

/// Reads an admitted task where it is, without staging it.
fn load(dir: &Path) -> Result<Task, Stop> {
    let path = dir.join("task.json");
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    value["hidden"]["dir"] = json!(dir.join("hidden"));
    // What the sources' own names can break, such as a test's name.
    Task::from_value(value).map_err(|e| rejected(format!("Quarry can't use the task: {e}")))
}

/// The task's folder while it's being made, removed unless it's kept.
struct Partial {
    dir: PathBuf,
    kept: bool,
}

impl Partial {
    fn create(out: &Path, id: &str) -> Result<Self, String> {
        let dir = out.join(format!(".{id}.partial"));
        let failed = |e| format!("cannot make {}: {e}", dir.display());
        // Left by an admission that was killed.
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(failed)?;
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.join("hidden"))
            .map_err(failed)?;
        Ok(Self { dir, kept: false })
    }

    fn keep(&mut self, folder: &Path) -> Result<(), String> {
        fs::rename(&self.dir, folder)
            .map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
        self.kept = true;
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.kept {
            let _ = fs::remove_dir_all(&self.dir); // the next admission retries
        }
    }
}
