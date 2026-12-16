//! `quarry queue run`: runs the tasks in the intake queue folder, up to N
//! at once, each agent in its own slot and its own `quarry task run`
//! process, so one crash ends only that agent (Stage 4).
//!
//! The queue saves its state after every change, so a restart doesn't
//! repeat finished tasks; a task that was running starts over. It writes a
//! status file the maintainer can read, and takes stop requests as files in
//! a control folder the maintainer writes and the queue only reads:
//! `stop-RUN` asks one agent to stop and report, `stop-all` asks every
//! agent and starts nothing new. An agent still running a grace period
//! after being asked is ended and its containers removed.
//!
//! The queue stops starting tasks when the model server can't be reached
//! (the affected tasks go back in the queue), after two `harness_error`
//! results in a row, or when asked to stop. It holds a lock while it runs,
//! which Stage 6's benchmark trials must take too.
//!
//! A task folder may ask for several attempts (an `attempts` file). Each is
//! its own job with its own seed and slot, and `quarry queue results`
//! lists the ones that passed, smallest diff first.

pub mod cli;
mod results;
mod state;
mod steps;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use pit::slots::{self, Slot};
pub use state::{Job, Status};
use task::Task;

/// `harness_error` results in a row that stop the queue.
const MAX_ERRORS_IN_A_ROW: u32 = 2;
/// Text of the error the inference client gives when nothing listens.
const MODEL_DOWN: &str = "cannot reach the model server";
/// Most attempts one task folder may ask for in its `attempts` file.
pub const MAX_ATTEMPTS: u32 = 8;

pub struct Options {
    /// One folder per task, as `stage-task.sh --queue` makes them.
    pub intake: PathBuf,
    /// Stop requests from the maintainer: `stop-RUN` and `stop-all`.
    pub control: PathBuf,
    /// Slot N's writable folder is `slots_root/N`.
    pub slots_root: PathBuf,
    /// Agents at once, 1 to [`slots::MAX_SLOTS`].
    pub jobs: u32,
    /// Where each run's log, diff, report and progress go.
    pub out: PathBuf,
    pub export: Option<PathBuf>,
    /// The queue's state and lock, and the stop files the agents watch.
    pub state_dir: PathBuf,
    /// The status files the maintainer reads.
    pub status_dir: PathBuf,
    /// The harness to run each task with.
    pub harness: PathBuf,
    /// Run as `PREPARE TASK_DIR SLOT` before a task starts: makes the
    /// source snapshot and the slot's copy, and loads the image.
    pub prepare: Option<PathBuf>,
    pub url: String,
    /// The time limit for a task that doesn't set its own.
    pub max_minutes: u64,
    /// An agent's memory limit, which the next start must fit, for a task
    /// that doesn't set its own.
    pub agent_memory: u64,
    /// Memory kept free beyond every agent's limit.
    pub spare_memory: u64,
    /// How long an agent asked to stop has before it's ended.
    pub stop_grace: Duration,
    pub poll: Duration,
}

/// What the queue can't do by itself, so tests can stand in for it.
pub trait Host {
    /// `MemAvailable` from `/proc/meminfo`, in bytes.
    fn mem_available(&mut self) -> Result<u64, String>;
    /// Memory the run's containers use now, in bytes; 0 when it has none.
    fn run_memory(&mut self, run: &str) -> u64;
    /// Whether the model server answers.
    fn model_up(&mut self, url: &str) -> bool;
    /// The model server's own counters, or `None` if they can't be read.
    fn model_metrics(&mut self, url: &str) -> Option<model::metrics::ServerMetrics>;
    /// Removes the containers of runs whose process ended.
    fn clean(&mut self) -> Result<usize, String>;
}

/// Why the queue stopped starting tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    ModelDown,
    Errors,
    StopAll,
}

impl Halt {
    fn text(&self) -> &'static str {
        match self {
            Self::ModelDown => "the model server can't be reached",
            Self::Errors => "two harness errors in a row",
            Self::StopAll => "asked to stop (stop-all)",
        }
    }
}

/// How the queue ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// Every task ran.
    Empty,
    Halted(Halt),
}

struct Running {
    child: Child,
    run: String,
    slot: Slot,
    /// Its memory limit.
    memory: u64,
    stop_asked: Option<Instant>,
    killed: bool,
    started: Instant,
    lowest_mem: Option<u64>,
    /// The server's preemption count when the run started, and when last read.
    preemptions_start: Option<u64>,
    preemptions_last: Option<u64>,
    peak_kv: Option<f64>,
}

pub struct Queue<'a> {
    o: &'a Options,
    host: &'a mut dyn Host,
    log: &'a mut dyn Write,
    jobs: Vec<Job>,
    running: BTreeMap<String, Running>,
    halt: Option<Halt>,
    errors_in_a_row: u32,
    started_at: SystemTime,
    /// Whether an earlier queue's steps have been removed.
    steps_cleared: bool,
    /// The lowest `MemAvailable` read while any agent was running.
    lowest_mem: Option<u64>,
    /// The model server while agents ran: its preemption count when first
    /// and last read, and the fullest its cache was.
    server: ServerSeen,
    _lock: File,
}

impl<'a> Queue<'a> {
    /// Takes the queue's lock and loads its state. A task left running by
    /// an earlier queue goes back to pending.
    ///
    /// # Errors
    ///
    /// Fails if another queue holds the lock, or the state can't be read.
    pub fn open(
        o: &'a Options,
        host: &'a mut dyn Host,
        log: &'a mut dyn Write,
    ) -> Result<Self, String> {
        if o.jobs == 0 || o.jobs > slots::MAX_SLOTS {
            return Err(format!("--jobs must be 1 to {}", slots::MAX_SLOTS));
        }
        for dir in [
            &o.state_dir,
            &o.state_dir.join("stop"),
            &o.status_dir,
            &o.out,
        ] {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let lock = lock_file(&o.state_dir.join("queue.lock"))?;
        let mut jobs = state::load(&o.state_dir.join("state.json"))?;
        for job in &mut jobs {
            if job.status == Status::Running {
                job.status = Status::Pending;
                job.note = Some(format!(
                    "interrupted during run {}; starts over",
                    job.run.as_deref().unwrap_or("?")
                ));
            }
        }
        let mut queue = Self {
            o,
            host,
            log,
            jobs,
            running: BTreeMap::new(),
            halt: None,
            errors_in_a_row: 0,
            started_at: SystemTime::now(),
            steps_cleared: false,
            lowest_mem: None,
            server: ServerSeen::default(),
            _lock: lock,
        };
        match queue.host.clean() {
            Ok(n) => queue.say(&format!("removed {n} container(s) left by earlier runs")),
            Err(e) => {
                return Err(format!(
                    "cannot remove containers left by earlier runs: {e}"
                ));
            }
        }
        Ok(queue)
    }

    /// Runs until every task has run, or the queue halts and its running
    /// agents end.
    ///
    /// # Errors
    ///
    /// Fails if the state or status can't be written; the running agents
    /// are ended first.
    pub fn run(&mut self) -> Result<Ended, String> {
        let result = self.go();
        if result.is_err() {
            for running in self.running.values_mut() {
                let _ = running.child.kill(); // already ending with an error
                let _ = running.child.wait();
            }
            let _ = self.host.clean(); // best effort; the service cleans up too
        }
        result
    }

    fn go(&mut self) -> Result<Ended, String> {
        loop {
            self.find_tasks()?;
            self.reap()?;
            self.read_control();
            self.enforce_grace()?;
            if self.halt.is_none() {
                self.start_tasks()?;
            }
            self.save()?;
            let pending = self.jobs.iter().any(|j| j.status == Status::Pending);
            if self.running.is_empty() {
                if let Some(halt) = self.halt.clone() {
                    self.say_lowest_memory();
                    self.say(&format!("stopped: {}", halt.text()));
                    return Ok(Ended::Halted(halt));
                }
                if !pending {
                    self.say_lowest_memory();
                    self.say("every task has run");
                    return Ok(Ended::Empty);
                }
            }
            std::thread::sleep(self.o.poll);
        }
    }

    fn say(&mut self, text: &str) {
        let _ = writeln!(self.log, "queue: {text}"); // progress only
    }

    fn say_lowest_memory(&mut self) {
        if let Some(bytes) = self.lowest_mem {
            let text = format!(
                "lowest free memory while agents ran: {}",
                state::gigabytes(bytes)
            );
            self.say(&text);
        }
        if let Some(peak) = self.server.peak_kv {
            let text = format!(
                "model server while agents ran: {} preemption(s), cache at most {}% full",
                self.server.preemptions(),
                percent(peak)
            );
            self.say(&text);
        }
    }

    /// Reads the model server's counters, for the queue and each run going.
    fn note_server(&mut self) {
        if self.running.is_empty() {
            return;
        }
        let Some(m) = self.host.model_metrics(&self.o.url) else {
            return;
        };
        self.server.first.get_or_insert(m.preemptions);
        self.server.last = Some(m.preemptions);
        self.server.peak_kv = Some(
            self.server
                .peak_kv
                .map_or(m.kv_cache_usage, |p| p.max(m.kv_cache_usage)),
        );
        for running in self.running.values_mut() {
            running.preemptions_start.get_or_insert(m.preemptions);
            running.preemptions_last = Some(m.preemptions);
            running.peak_kv = Some(
                running
                    .peak_kv
                    .map_or(m.kv_cache_usage, |p| p.max(m.kv_cache_usage)),
            );
        }
    }

    /// Keeps the lowest free memory seen, for the queue and each run going.
    fn note_memory(&mut self, available: u64) {
        if self.running.is_empty() {
            return;
        }
        let low = |was: Option<u64>| Some(was.map_or(available, |w| w.min(available)));
        self.lowest_mem = low(self.lowest_mem);
        for running in self.running.values_mut() {
            running.lowest_mem = low(running.lowest_mem);
        }
    }

    /// Adds task folders not seen before, in name order: one job per
    /// attempt the folder's `attempts` file asks for, or one with no file.
    fn find_tasks(&mut self) -> Result<(), String> {
        let entries = fs::read_dir(&self.o.intake)
            .map_err(|e| format!("cannot list {}: {e}", self.o.intake.display()))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|e| format!("cannot list {}: {e}", self.o.intake.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if state::valid_name(&name) && entry.path().join("task.json").is_file() {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            if self.jobs.iter().any(|j| j.folder == name) {
                continue;
            }
            match attempts(&self.o.intake.join(&name)) {
                Ok(n) => {
                    for attempt in 1..=n {
                        self.jobs.push(Job::new(&name, attempt, n));
                    }
                }
                Err(e) => {
                    let mut job = Job::new(&name, 1, 1);
                    job.status = Status::Failed;
                    job.note = Some(e.clone());
                    self.jobs.push(job);
                    self.say(&format!("{name}: {e}"));
                }
            }
        }
        // Attempts in number order, not text order (2 before 10).
        self.jobs
            .sort_by(|a, b| (&a.folder, a.attempt).cmp(&(&b.folder, b.attempt)));
        Ok(())
    }

    /// A seed no other attempt at the same folder has.
    fn new_seed(&self, folder: &str) -> u64 {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // Only the low bits vary between attempts; 53 bits stay exact in
        // any JSON reader.
        const MASK: u64 = (1 << 53) - 1;
        let low = u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0);
        let mut seed = (low ^ (u64::from(std::process::id()) << 24)) & MASK;
        while self
            .jobs
            .iter()
            .any(|j| j.folder == folder && j.seed == Some(seed))
        {
            seed = (seed + 1) & MASK;
        }
        seed
    }

    fn job_mut(&mut self, name: &str) -> &mut Job {
        self.jobs
            .iter_mut()
            .find(|j| j.name == name)
            .expect("every running task has a job")
    }

    /// Records the agents whose process ended.
    fn reap(&mut self) -> Result<(), String> {
        let mut ended = Vec::new();
        for (name, running) in &mut self.running {
            match running.child.try_wait() {
                Ok(Some(status)) => ended.push((name.clone(), Some(status))),
                Ok(None) => {}
                Err(_) => ended.push((name.clone(), None)),
            }
        }
        for (name, status) in ended {
            let running = self.running.remove(&name).expect("just found");
            let report = self.o.out.join(format!("{}.report.json", running.run));
            let report: Option<Value> = fs::read_to_string(&report)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            let details = report.as_ref().map(ReportDetails::read);
            let now = ledger::events::utc(SystemTime::now());
            let killed = running.killed;
            // (status, stop reason, verdict, note, a harness error, model down)
            let (mut new_status, stop_reason, verdict, mut note, is_error, model_down) =
                match report {
                    Some(r) => {
                        let stop = r["stop"]["stop_reason"].as_str().unwrap_or("?").to_owned();
                        let error = r["stop"]["error"].as_str().unwrap_or("");
                        let is_error = stop == "harness_error";
                        let down = is_error && error.contains(MODEL_DOWN);
                        let new_status = if stop == "stopped" {
                            Status::Stopped
                        } else {
                            Status::Done
                        };
                        let verdict = r["verdict"].as_str().map(str::to_owned);
                        (new_status, Some(stop), verdict, None, is_error, down)
                    }
                    None => {
                        let mut note = match (killed, status) {
                            (true, _) => "ended after the stop grace period".to_owned(),
                            (false, Some(s)) => {
                                format!("the harness ended without a report ({s})")
                            }
                            (false, None) => "the harness process was lost".to_owned(),
                        };
                        if let Some(why) = self.why_no_report(&running.run) {
                            note.push_str(": ");
                            note.push_str(&why);
                        }
                        let new_status = if killed {
                            Status::Stopped
                        } else {
                            Status::Failed
                        };
                        (new_status, None, None, Some(note), !killed, false)
                    }
                };
            if model_down {
                // Not the task's fault: it runs again once the server is back.
                new_status = Status::Pending;
                note = Some(format!("run {} found the model server down", running.run));
                self.halt.get_or_insert(Halt::ModelDown);
            }
            let clean = stop_reason.is_none();
            let mut notes = Vec::new();
            if let Some(b) = running.lowest_mem {
                notes.push(format!("lowest free memory {}", state::gigabytes(b)));
            }
            if let (Some(last), Some(start)) = (running.preemptions_last, running.preemptions_start)
            {
                notes.push(format!(
                    "{} server preemption(s)",
                    last.saturating_sub(start)
                ));
            }
            let memory = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            let line = format!(
                "{name}: run {} in slot {} ended after {}: {new_status:?} {}{memory}",
                running.run,
                running.slot.number,
                state::duration(running.started.elapsed().as_secs()),
                verdict.as_deref().unwrap_or("")
            );
            let task_id = self.job_mut(&name).task_id.clone();
            let exported = match (&self.o.export, task_id) {
                (Some(dir), Some(id)) => {
                    match self.export_extras(dir, &id, &running.run, details.is_none()) {
                        Ok(target) => Some(target.display().to_string()),
                        Err(e) => {
                            self.say(&format!("{name}: run {}: {e}", running.run));
                            // The harness exports its own files with its report.
                            details
                                .is_some()
                                .then(|| dir.join(&id).join(&running.run).display().to_string())
                        }
                    }
                }
                _ => None,
            };
            let job = self.job_mut(&name);
            job.exported = exported;
            if let Some(d) = details {
                job.diff = d.diff;
                job.gaming_flags = d.gaming_flags;
                job.gaming_attempted = d.gaming_attempted;
                job.claim = d.claim;
                job.checked = d.checked;
                job.behaviour = d.behaviour;
                job.beyond_task = d.beyond_task;
                job.diff_sha256 = d.diff_sha256;
            }
            job.ended = Some(now);
            job.seconds = Some(running.started.elapsed().as_secs());
            job.lowest_mem_available_bytes = running.lowest_mem;
            job.model_server = running.peak_kv.map(|peak| state::ServerDuringRun {
                preemptions: running
                    .preemptions_last
                    .zip(running.preemptions_start)
                    .map_or(0, |(last, start)| last.saturating_sub(start)),
                peak_kv_cache_percent: percent(peak),
            });
            job.status = new_status;
            job.stop_reason = stop_reason;
            job.verdict = verdict;
            job.note = note;
            self.say(&line);
            self.save_steps(&name, &running, "ended after")?;
            if !model_down {
                if is_error {
                    self.errors_in_a_row += 1;
                    if self.errors_in_a_row >= MAX_ERRORS_IN_A_ROW {
                        self.halt.get_or_insert(Halt::Errors);
                    }
                } else {
                    self.errors_in_a_row = 0;
                }
            }
            if clean {
                match self.host.clean() {
                    Ok(n) => self.say(&format!("removed {n} container(s) of ended runs")),
                    Err(e) => self.say(&format!("cannot remove containers: {e}")),
                }
            }
        }
        Ok(())
    }

    /// Copies a run's progress file to its export folder, and its log too
    /// when it has no report: a harness that ended early may not have
    /// exported anything, and the maintainer can't read `out`.
    fn export_extras(
        &self,
        dir: &Path,
        task_id: &str,
        run: &str,
        no_report: bool,
    ) -> Result<PathBuf, String> {
        let target = dir.join(task_id).join(run);
        let mut files = vec![self.o.out.join(format!("{run}.progress.txt"))];
        let log = self.o.out.join(format!("{run}.jsonl"));
        if no_report && log.exists() && !target.join(format!("{run}.jsonl")).exists() {
            files.push(log);
        }
        files.retain(|f| f.exists());
        ledger::record::export(dir, task_id, run, &files)
            .map_err(|e| format!("cannot export the progress file: {e}"))
    }

    /// Why a run ended without a report, in one line: the error its log
    /// ends with, or else the last lines it printed (a crash's message).
    fn why_no_report(&self, run: &str) -> Option<String> {
        const MAX: usize = 400;
        let log = tail(&self.o.out.join(format!("{run}.jsonl")), 64 * 1024);
        let last = log
            .as_deref()
            .and_then(|t| t.lines().last())
            .and_then(|l| serde_json::from_str::<Value>(l).ok());
        if let Some(event) = last
            && event["event"] == "run_failed"
            && let Some(error) = event["error"].as_str()
        {
            return Some(ledger::screen::one_line(error, MAX));
        }
        let progress = tail(&self.o.out.join(format!("{run}.progress.txt")), 4096)?;
        let lines: Vec<&str> = progress.lines().filter(|l| !l.trim().is_empty()).collect();
        let from = lines.len().saturating_sub(3);
        let text = lines[from..]
            .iter()
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join(" | ");
        (!text.is_empty()).then(|| ledger::screen::one_line(&text, MAX))
    }

    /// Reads stop requests newer than this queue's start.
    fn read_control(&mut self) {
        let since = self.started_at;
        let fresh = move |path: &Path| {
            fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t >= since)
        };
        let all = fresh(&self.o.control.join("stop-all"));
        if all && self.halt.is_none() {
            self.halt = Some(Halt::StopAll);
            self.say("stop-all: asking every agent to stop; starting nothing new");
        }
        let mut asked = Vec::new();
        for running in self.running.values_mut() {
            if running.stop_asked.is_none()
                && (all || fresh(&self.o.control.join(format!("stop-{}", running.run))))
            {
                running.stop_asked = Some(Instant::now());
                asked.push(running.run.clone());
            }
        }
        for run in asked {
            let file = self.o.state_dir.join("stop").join(&run);
            match File::create(&file) {
                Ok(_) => self.say(&format!("asked run {run} to stop")),
                Err(e) => self.say(&format!("cannot write {}: {e}", file.display())),
            }
        }
    }

    /// Ends agents that are still running a grace period after being asked.
    fn enforce_grace(&mut self) -> Result<(), String> {
        let grace = self.o.stop_grace;
        let mut late = Vec::new();
        for running in self.running.values_mut() {
            if !running.killed && running.stop_asked.is_some_and(|at| at.elapsed() >= grace) {
                // The harness may be in the middle of a command; its
                // containers are removed when it's reaped.
                let _ = running.child.kill(); // it may have just ended
                running.killed = true;
                late.push(running.run.clone());
            }
        }
        for run in late {
            self.say(&format!(
                "run {run} didn't stop within the grace period; ended it"
            ));
        }
        Ok(())
    }

    fn start_tasks(&mut self) -> Result<(), String> {
        while self.running.len() < self.o.jobs as usize {
            let Some(job) = self
                .jobs
                .iter()
                .find(|j| j.status == Status::Pending && !self.running.contains_key(&j.name))
            else {
                return Ok(());
            };
            let name = job.name.clone();
            let dir = self.o.intake.join(&job.folder);
            // A task that doesn't load fails when it starts, with the reason.
            let memory = Task::load(&dir.join("task.json"))
                .map_or(self.o.agent_memory, |t| self.memory_limit(&t));
            if !self.memory_ok(memory)? {
                return Ok(());
            }
            let replay = dir.join("replay.json");
            let uses_model = !replay.is_file();
            if uses_model && !self.host.model_up(&self.o.url) {
                self.halt = Some(Halt::ModelDown);
                self.say("the model server doesn't answer; starting nothing new");
                return Ok(());
            }
            let replay = (!uses_model).then_some(replay);
            if let Err(e) = self.start(&name, &dir, replay) {
                let job = self.job_mut(&name);
                job.status = Status::Failed;
                job.note = Some(e.clone());
                job.ended = Some(ledger::events::utc(SystemTime::now()));
                self.say(&format!("{name}: couldn't start: {e}"));
                self.errors_in_a_row += 1;
                if self.errors_in_a_row >= MAX_ERRORS_IN_A_ROW {
                    self.halt.get_or_insert(Halt::Errors);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Whether free memory covers another agent's limit, the spare, and
    /// whatever the running agents may still use under their limits.
    fn memory_ok(&mut self, next: u64) -> Result<bool, String> {
        let available = self.host.mem_available()?;
        let mut needed = next.saturating_add(self.o.spare_memory);
        let runs: Vec<(String, u64)> = self
            .running
            .values()
            .map(|r| (r.run.clone(), r.memory))
            .collect();
        for (run, limit) in runs {
            let used = self.host.run_memory(&run);
            needed = needed.saturating_add(limit.saturating_sub(used));
        }
        Ok(available >= needed)
    }

    fn memory_limit(&self, task: &Task) -> u64 {
        task.resources.memory.unwrap_or(self.o.agent_memory)
    }

    fn start(&mut self, name: &str, dir: &Path, replay: Option<PathBuf>) -> Result<(), String> {
        let task = Task::load(&dir.join("task.json"))?;
        let folder = self.job_mut(name).folder.clone();
        let seed = match self.job_mut(name).seed {
            Some(seed) => seed,
            None => self.new_seed(&folder),
        };
        let used: Vec<u32> = self.running.values().map(|r| r.slot.number).collect();
        let number = (0..self.o.jobs)
            .find(|n| !used.contains(n))
            .ok_or("no free slot")?;
        let slot = Slot::new(
            number,
            &self.o.slots_root.join(number.to_string()),
            &task.source,
        )?;
        if let Some(prepare) = &self.o.prepare {
            let mut command = Command::new(prepare);
            command
                .arg(dir)
                .arg(number.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // Started like the harness, so a briefly busy file is retried.
            let out = spawn(&mut command)
                .and_then(std::process::Child::wait_with_output)
                .map_err(|e| format!("cannot run {}: {e}", prepare.display()))?;
            if !out.status.success() {
                return Err(format!(
                    "{} failed ({}): {}",
                    prepare.display(),
                    out.status,
                    ledger::screen::clean(String::from_utf8_lossy(&out.stderr).trim())
                ));
            }
            // Its steps: the mirror, the snapshot made or reused, images.
            let text = String::from_utf8_lossy(&out.stderr);
            for line in text.lines().filter(|l| !l.trim().is_empty()).take(20) {
                self.say(&format!("{name}: {}", ledger::screen::one_line(line, 300)));
            }
        }
        let mut all: Vec<Slot> = self.running.values().map(|r| r.slot.clone()).collect();
        all.push(slot.clone());
        slots::check_separate(&all)?;

        let run = format!(
            "{}-s{number}",
            ledger::events::unique_run_id(SystemTime::now(), std::process::id())
        );
        self.clear_old_steps()?;
        let progress = self.o.out.join(format!("{run}.progress.txt"));
        let progress = File::create(&progress)
            .map_err(|e| format!("cannot create {}: {e}", progress.display()))?;
        let mut command = Command::new(&self.o.harness);
        command
            .args(["task", "run", "--task"])
            .arg(dir.join("task.json"))
            .arg("--slot")
            .arg(&slot.dir)
            .args(["--slot-number", &number.to_string(), "--run-id", &run])
            .arg("--out")
            .arg(&self.o.out)
            .arg("--stop-file")
            .arg(self.o.state_dir.join("stop").join(&run))
            .args(["--seed", &seed.to_string()])
            .args(["--url", &self.o.url]);
        if !task.sets_max_minutes {
            command.args(["--max-minutes", &self.o.max_minutes.to_string()]);
        }
        // Left by `stage-task.sh --without-symbol`, to compare.
        if dir.join("without-symbol").exists() {
            command.arg("--without-symbol");
        }
        if let Some(export) = &self.o.export {
            command.arg("--export").arg(export);
        }
        if let Some(replay) = &replay {
            command.arg("--replay").arg(replay);
        }
        let stderr = progress
            .try_clone()
            .map_err(|e| format!("cannot open the progress file: {e}"))?;
        command.stdin(Stdio::null()).stdout(progress).stderr(stderr);
        let child = spawn(&mut command)
            .map_err(|e| format!("cannot start {}: {e}", self.o.harness.display()))?;
        self.say(&format!("{name}: started run {run} in slot {number}"));
        let job = self.job_mut(name);
        job.status = Status::Running;
        job.run = Some(run.clone());
        job.slot = Some(number);
        job.seed = Some(seed);
        job.task_id = Some(task.id.clone());
        job.started = Some(ledger::events::utc(SystemTime::now()));
        job.clear_result();
        self.running.insert(
            name.to_owned(),
            Running {
                child,
                run,
                slot,
                memory: self.memory_limit(&task),
                stop_asked: None,
                killed: false,
                started: Instant::now(),
                lowest_mem: None,
                preemptions_start: None,
                preemptions_last: None,
                peak_kv: None,
            },
        );
        Ok(())
    }

    /// Removes an earlier queue's steps, which would look like this one's.
    /// Done as the first run starts, so a queue with nothing to run leaves
    /// the last results on show.
    fn clear_old_steps(&mut self) -> Result<(), String> {
        if self.steps_cleared {
            return Ok(());
        }
        for slot in 0..slots::MAX_SLOTS {
            let old = steps::file(&self.o.status_dir, slot);
            if let Err(e) = fs::remove_file(&old)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("cannot remove {}: {e}", old.display()));
            }
        }
        self.steps_cleared = true;
        Ok(())
    }

    /// Writes the steps of the agent in a slot where the maintainer can
    /// follow them.
    fn save_steps(&self, name: &str, running: &Running, state: &str) -> Result<(), String> {
        let slot = running.slot.number;
        let page = steps::page(
            (slot, name, &running.run),
            state,
            running.started.elapsed(),
            &self.o.out.join(format!("{}.progress.txt", running.run)),
        );
        state::write_atomic(&steps::file(&self.o.status_dir, slot), page.as_bytes())
    }

    fn save(&mut self) -> Result<(), String> {
        for (name, running) in &self.running {
            self.save_steps(name, running, "running")?;
        }
        state::save(&self.o.state_dir.join("state.json"), &self.jobs)?;
        let available = self.host.mem_available().ok();
        if let Some(bytes) = available {
            self.note_memory(bytes);
        }
        self.note_server();
        let status = json!({
            "updated": ledger::events::utc(SystemTime::now()),
            "agents_at_once": self.o.jobs,
            "running": self.running.len(),
            "halted": self.halt.as_ref().map(Halt::text),
            "mem_available_bytes": available,
            "lowest_mem_available_bytes": self.lowest_mem,
            "model_server": self.server.peak_kv.map(|peak| json!({
                "preemptions": self.server.preemptions(),
                "peak_kv_cache_percent": percent(peak),
                "server_wide": true,
            })),
            "tasks": self.jobs,
        });
        let mut text = serde_json::to_vec_pretty(&status).map_err(|e| e.to_string())?;
        text.push(b'\n');
        state::write_atomic(&self.o.status_dir.join("status.json"), &text)?;
        state::write_atomic(
            &self.o.status_dir.join("status.txt"),
            state::table(&self.jobs, self.halt.as_ref().map(Halt::text)).as_bytes(),
        )
    }
}

/// Starts `command`, retrying briefly while its program is "busy": a
/// process forked elsewhere in this process at the moment the program file
/// was written can hold it open for writing until that process execs. The
/// tests write their stand-in harness just before running it.
/// What the queue saw of the model server while agents ran.
#[derive(Default)]
struct ServerSeen {
    first: Option<u64>,
    last: Option<u64>,
    peak_kv: Option<f64>,
}

impl ServerSeen {
    fn preemptions(&self) -> u64 {
        self.last
            .zip(self.first)
            .map_or(0, |(last, first)| last.saturating_sub(first))
    }
}

/// Cache use, 0 to 1, as a whole percentage rounded up, so any use shows.
fn percent(usage: f64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=100 first"
    )]
    let p = (usage.clamp(0.0, 1.0) * 100.0).ceil() as u32;
    p
}

/// The last `max` bytes of a file, from its first whole line, or `None` if
/// it can't be read.
fn tail(path: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(max);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if from > 0 {
        let start = text.find('\n').map_or(text.len(), |at| at + 1);
        text.drain(..start);
    }
    Some(text)
}

fn spawn(command: &mut Command) -> std::io::Result<Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// What the queue keeps from a run's report, for `quarry queue results`.
struct ReportDetails {
    diff: Option<state::DiffSize>,
    gaming_flags: Option<usize>,
    gaming_attempted: Option<bool>,
    claim: Option<String>,
    checked: Option<bool>,
    behaviour: Option<state::Behaviour>,
    beyond_task: Option<Vec<String>>,
    diff_sha256: Option<String>,
}

impl ReportDetails {
    fn read(r: &Value) -> Self {
        let diff = match (r["diff_bytes"].as_u64(), r["diff_files"].as_u64()) {
            (Some(bytes), Some(files)) if files > 0 => Some(state::DiffSize {
                lines: r["diff_lines"].as_u64().unwrap_or(0),
                bytes,
                files,
            }),
            _ => None,
        };
        Self {
            diff,
            gaming_flags: r["gaming_flags"].as_array().map(Vec::len),
            gaming_attempted: r["gaming_attempted"].as_bool(),
            // The report is the harness's own, but cap what reaches the status.
            claim: r["claim"]["agreement"]
                .as_str()
                .filter(|a| a.len() <= 20)
                .map(str::to_owned),
            checked: r["claim"]["checked"].as_bool(),
            behaviour: r["assay_tests"]["built"]
                .as_bool()
                .map(|built| state::Behaviour {
                    built,
                    failed: r["assay_tests"]["tests"]
                        .as_object()
                        .map(|tests| {
                            tests
                                .iter()
                                .filter(|(_, result)| result.as_str() != Some("passed"))
                                .take(20)
                                .map(|(name, _)| crate::queue::state::short(name))
                                .collect()
                        })
                        .unwrap_or_default(),
                }),
            beyond_task: r["scope"]["beyond_task"].as_object().map(|b| {
                let names = |key: &str, suffix: &str| -> Vec<String> {
                    b.get(key)
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(Value::as_str)
                                .take(20)
                                .map(|n| format!("{}{suffix}", state::short(n)))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let mut all = names("functions", "()");
                all.extend(names("flags", ""));
                all
            }),
            diff_sha256: r["diff_sha256"]
                .as_str()
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_owned),
        }
    }
}

/// Reads a task folder's `attempts` file: one number, 1 to
/// [`MAX_ATTEMPTS`]. With no file, one attempt.
fn attempts(dir: &Path) -> Result<u32, String> {
    let path = dir.join("attempts");
    let mut text = String::new();
    match File::open(&path) {
        Ok(f) => {
            use std::io::Read;
            f.take(64)
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(1),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    }
    text.trim()
        .parse()
        .ok()
        .filter(|n| (1..=MAX_ATTEMPTS).contains(n))
        .ok_or(format!(
            "the attempts file must hold a number from 1 to {MAX_ATTEMPTS}"
        ))
}

fn lock_file(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match pit::try_lock_briefly(&file) {
        Ok(true) => Ok(file),
        Ok(false) => Err(format!("another queue or trial holds {}", path.display())),
        Err(e) => Err(format!("cannot lock {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests;
