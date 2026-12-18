//! The sandbox: a locked-down rootless Podman container over a read-only
//! source. Writes land in a separate layer, in a slot folder, which is saved
//! as a diff and then emptied.
//!
//! A slot is locked for the whole run. A container whose slot isn't locked
//! belongs to a run that ended without cleaning up, so the next start
//! removes it.

mod capture;
pub mod check;
pub mod cli;
mod exec;
mod podman;
pub mod slots;

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use ledger::events::{EventLog, Tokens};
pub use podman::Podman;

/// The agent's user and group inside the container. No host account uses
/// it, and on the host it maps to a sub-UID.
pub const AGENT_UID: u32 = 10001;
/// Where the source appears inside the container.
pub const WORK_DIR: &str = "/w";
pub const HOME_DIR: &str = "/home/agent";
const PATH_VAR: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

const LABEL: &str = "quarry.sandbox";
const SLOT_LABEL: &str = "quarry.slot";
const RUN_LABEL: &str = "quarry.run";

/// Folders in a slot that hold the writable layer and the diff's working
/// files. They belong to the agent's sub-UID.
const LAYERS: [&str; 4] = ["upper", "work", "work-diff", "git"];
/// Also removed when a slot is emptied: conmon's memory-kill marker.
const OOM_MARKER: &str = "oom";
/// Processes in an idle container: the init and `sleep infinity`.
const IDLE_PROCESSES: usize = 2;
/// Printed by the C library when a write fails with `ENOSPC`, or with
/// `EDQUOT`, which a btrfs quota limit returns.
const NO_SPACE: [&str; 2] = ["No space left on device", "Disk quota exceeded"];
const PROBE_TIME: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Memory in bytes, with no swap. Includes `/tmp` and the home folder.
    pub memory: u64,
    pub cpus: u32,
    pub processes: u32,
    /// Size of `/tmp`, and of the home folder, in bytes.
    pub tmp: u64,
    pub command_time: Duration,
    pub build_time: Duration,
    /// Output kept from one command: half from the start, half from the end.
    pub output: usize,
    /// Largest diff kept.
    pub diff: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 8 << 30,
            cpus: 4,
            processes: 4096,
            tmp: 1 << 30,
            command_time: Duration::from_secs(120),
            build_time: Duration::from_secs(600),
            output: 64 * 1024,
            diff: 16 << 20,
        }
    }
}

impl Limits {
    fn to_json(&self) -> Value {
        json!({
            "memory_bytes": self.memory,
            "cpus": self.cpus,
            "processes": self.processes,
            "tmp_bytes": self.tmp,
            "command_seconds": self.command_time.as_secs_f64(),
            "build_seconds": self.build_time.as_secs_f64(),
            "output_bytes": self.output,
            "diff_bytes": self.diff,
        })
    }
}

/// What a command is, which sets its time limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Command,
    Build,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Image name or ID; the run uses the ID it resolves to at start.
    pub image: String,
    /// The original source, mounted read-only under the writable layer.
    pub source: PathBuf,
    /// Folder for the run's lock and writable layer.
    pub slot: PathBuf,
    /// Paths under the source that stay read-only, such as tests.
    pub protected: Vec<PathBuf>,
    /// Git pathspec globs left out of the diff, such as build output.
    pub exclude: Vec<String>,
    /// Refuse a source that isn't a read-only btrfs snapshot.
    pub require_snapshot: bool,
    pub uid: u32,
    pub limits: Limits,
}

impl Config {
    pub fn new(image: &str, source: &Path, slot: &Path) -> Self {
        Self {
            image: image.to_owned(),
            source: source.to_owned(),
            slot: slot.to_owned(),
            protected: Vec::new(),
            exclude: vec!["**/build/**".to_owned()],
            require_snapshot: true,
            uid: AGENT_UID,
            limits: Limits::default(),
        }
    }
}

/// Every variable a command gets. Nothing comes from the host.
pub fn environment(limits: &Limits) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", HOME_DIR.to_owned()),
        // Podman sets this from --hostname anyway.
        ("HOSTNAME", "sandbox".to_owned()),
        ("PATH", PATH_VAR.to_owned()),
        ("LANG", "C.UTF-8".to_owned()),
        ("LC_ALL", "C.UTF-8".to_owned()),
        ("TZ", "UTC".to_owned()),
        ("TMPDIR", "/tmp".to_owned()),
        // A container limited to N CPUs still sees all of the host's.
        ("CMAKE_BUILD_PARALLEL_LEVEL", limits.cpus.to_string()),
        ("MAKEFLAGS", format!("-j{}", limits.cpus)),
        // LibreOffice's Makefile passes its own number, unless this is set.
        ("PARALLELISM", limits.cpus.to_string()),
        // LibreOffice's own default, plus "-o /". Some of its rules depend on
        // "/" by mistake, which is new in every container, so without this
        // over a thousand steps would run again in each one.
        ("GMAKE_OPTIONS", "-rs -o /".to_owned()),
    ]
}

/// What happened to one command.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// `None` when the command was stopped at its time limit.
    pub exit_code: Option<i32>,
    /// The kept output, with a note where the middle was left out.
    pub output: String,
    pub output_bytes: u64,
    pub output_cut: bool,
    pub seconds: f64,
    pub timed_out: bool,
    pub memory_killed: bool,
    pub disk_full: bool,
    /// The command finished but left processes running; they were stopped.
    pub left_running: bool,
    /// CPU time the container used during the command, from its cgroup;
    /// `None` if the cgroup couldn't be read (a memory kill can remove it).
    pub cpu_seconds: Option<f64>,
}

impl Outcome {
    fn to_json(&self) -> Value {
        json!({
            "exit_code": self.exit_code,
            "seconds": self.seconds,
            "timed_out": self.timed_out,
            "memory_killed": self.memory_killed,
            "disk_full": self.disk_full,
            "left_running": self.left_running,
            "cpu_seconds": self.cpu_seconds,
            "output_bytes": self.output_bytes,
            "output_cut": self.output_cut,
            "output": self.output,
        })
    }
}

/// What [`Sandbox::exec`] returned.
pub use exec::Exec;

/// The saved changes.
#[derive(Debug, Clone)]
pub struct Diff {
    /// `None` when the diff was larger than the limit.
    pub patch: Option<Vec<u8>>,
    pub bytes: u64,
    pub files: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Created,
    Running,
    Stopped,
    Removed,
}

/// A slot folder, locked while this value lives.
#[derive(Debug)]
struct Slot {
    dir: PathBuf,
    _lock: File,
}

impl Slot {
    fn acquire(dir: &Path) -> Result<Self, String> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("cannot create slot {}: {e}", dir.display()))?;
        let dir = fs::canonicalize(dir)
            .map_err(|e| format!("cannot open slot {}: {e}", dir.display()))?;
        podman::mount_path(&dir)?;
        let lock = open_lock(&dir).map_err(|e| format!("cannot lock {}: {e}", dir.display()))?;
        // Another run's start may be sweeping this slot, holding its lock
        // while it checks for leftovers; that takes seconds at most.
        if try_lock_for(&lock, OWN_SLOT_WAIT)
            .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?
        {
            Ok(Self { dir, _lock: lock })
        } else {
            Err(format!("slot {} is in use by another run", dir.display()))
        }
    }
}

/// How long a run waits for its own slot's lock.
const OWN_SLOT_WAIT: Duration = Duration::from_secs(30);

/// Locks a slot's or the queue's file, waiting up to a second. A process another thread
/// is starting can briefly hold a copy of the file, and with it the lock,
/// until it executes its program. Returns whether it got the lock.
///
/// # Errors
///
/// Fails if the file can't be locked at all.
pub fn try_lock_briefly(lock: &File) -> io::Result<bool> {
    try_lock_for(lock, Duration::from_secs(1))
}

fn try_lock_for(lock: &File, wait: Duration) -> io::Result<bool> {
    let step = Duration::from_millis(50);
    let tries = (wait.as_millis() / step.as_millis()).max(1);
    for attempt in 1..=tries {
        match lock.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if attempt < tries => std::thread::sleep(step),
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(false)
}

fn open_lock(dir: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("lock"))
}

pub struct Sandbox {
    podman: Podman,
    config: Config,
    slot: Slot,
    source: String,
    name: String,
    run_id: String,
    image_id: String,
    cgroup: Option<PathBuf>,
    commands: u64,
    state: State,
}

impl Sandbox {
    /// Checks the settings, cleans up after earlier runs, and starts the
    /// container.
    ///
    /// # Errors
    ///
    /// Returns a message if a setting is unsafe, the slot is in use, or
    /// Podman fails. Anything already created is removed.
    pub fn start(
        podman: Podman,
        config: Config,
        run_id: &str,
        log: &mut EventLog,
    ) -> Result<Self, String> {
        let source = fs::canonicalize(&config.source)
            .map_err(|e| format!("cannot open source {}: {e}", config.source.display()))?;
        if !source.is_dir() {
            return Err(format!("source {} is not a folder", source.display()));
        }
        let source_text = podman::mount_path(&source)?.to_owned();
        if source == Path::new("/") {
            return Err("the source can't be /".to_owned());
        }
        if config.require_snapshot && !is_read_only_snapshot(&source)? {
            return Err(format!(
                "source {} is not a read-only btrfs snapshot",
                source.display()
            ));
        }
        let owner = podman
            .call(["unshare", "stat", "-c", "%u:%g", "--", &source_text])?
            .trim()
            .to_owned();
        let expected = format!("{0}:{0}", config.uid);
        if owner != expected {
            return Err(format!(
                "source {} must belong to the agent's user ({expected} inside the container, \
                 owner now {owner}); on a copy run: podman unshare chown -R {expected} DIR",
                source.display()
            ));
        }
        for path in &config.protected {
            protected_path(&source, path)?;
        }
        for glob in &config.exclude {
            if glob.is_empty() || glob.starts_with([':', '/']) {
                return Err(format!("bad exclude pattern: {glob:?}"));
            }
        }
        if run_id.is_empty()
            || !run_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!("bad run ID: {run_id:?}"));
        }
        let image_id = podman
            .call(["image", "inspect", "--format", "{{.Id}}", &config.image])?
            .trim()
            .to_owned();

        let slot = Slot::acquire(&config.slot)?;
        let mut sandbox = Self {
            podman: podman.in_dir(&slot.dir),
            source: source_text,
            name: format!("quarry-{run_id}"),
            run_id: run_id.to_owned(),
            image_id,
            cgroup: None,
            commands: 0,
            state: State::Created,
            slot,
            config: Config { source, ..config },
        };
        // From here on, dropping `sandbox` on an error removes what exists.
        let own = remove_slot_containers(&sandbox.podman, &sandbox.slot.dir)?;
        clear_layers(&sandbox.podman, &sandbox.slot.dir)?;
        let others = sweep(&sandbox.podman, &sandbox.slot.dir)?;
        prepare_layers(&sandbox.podman, &sandbox.slot.dir, sandbox.config.uid)?;

        let args = run_args(
            &sandbox.config,
            &sandbox.image_id,
            &sandbox.name,
            run_id,
            &sandbox.slot.dir,
        )?;
        sandbox.state = State::Running;
        sandbox.podman.call(&args)?;
        sandbox.refresh_cgroup()?;

        let env: serde_json::Map<String, Value> = environment(&sandbox.config.limits)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), json!(v)))
            .collect();
        let c = &sandbox.config;
        write(
            log,
            0,
            "sandbox_start",
            json!({
                "harness_commit": ledger::record::BUILD_COMMIT,
                "container": sandbox.name,
                "image": c.image,
                "image_id": sandbox.image_id,
                "source": c.source,
                "slot": sandbox.slot.dir,
                "uid": c.uid,
                "require_snapshot": c.require_snapshot,
                "protected": c.protected,
                "exclude": c.exclude,
                "limits": c.limits.to_json(),
                "env": env,
                "removed_leftovers": own + others,
            }),
        )?;
        Ok(sandbox)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn limits(&self) -> &Limits {
        &self.config.limits
    }

    pub fn slot(&self) -> &Path {
        &self.slot.dir
    }

    /// Runs one command in the source folder, with no input.
    ///
    /// # Errors
    ///
    /// Fails if Podman fails or the log can't be written. Limits being
    /// reached are ordinary results.
    pub fn run(
        &mut self,
        argv: &[String],
        kind: Kind,
        log: &mut EventLog,
    ) -> Result<Outcome, String> {
        if self.state != State::Running {
            return Err("the sandbox isn't running".to_owned());
        }
        if argv.is_empty() {
            return Err("no command given".to_owned());
        }
        self.commands += 1;
        let step = self.commands;
        let limit = match kind {
            Kind::Command => self.config.limits.command_time,
            Kind::Build => self.config.limits.build_time,
        };
        write(
            log,
            step,
            "command",
            json!({
                "argv": argv,
                "kind": format!("{kind:?}").to_lowercase(),
                "time_limit_seconds": limit.as_secs_f64(),
            }),
        )?;
        let oom_before = self.oom_kills();
        let cpu_before = self.cpu_usec();
        let half = self.config.limits.output / 2;
        let mut restart_error = None;
        let mut cpu_at_timeout = None;
        let done = {
            let podman = &self.podman;
            let name = &self.name;
            let cgroup = self.cgroup.clone();
            capture::run(self.exec_command(argv), limit, half, half, || {
                // Read before the restart, which may start a new cgroup.
                cpu_at_timeout = cgroup.as_deref().and_then(cpu_usec);
                restart_error = restart(podman, name).err();
            })
            .map_err(|e| format!("cannot run podman exec: {e}"))?
        };
        let cpu_after = cpu_at_timeout.or_else(|| self.cpu_usec());
        if let Some(e) = restart_error {
            return Err(format!("cannot stop the timed-out command: {e}"));
        }
        let exit_code = done.status.and_then(|s| s.code());
        // A restart keeps the container's cgroup, so the count still compares.
        let mut memory_killed = match (oom_before, self.oom_kills()) {
            (Some(before), Some(after)) => after > before,
            _ => false,
        };
        // A memory kill can hit the container's init, which stops it.
        let (running, oom_stopped) = self.container_state()?;
        let stopped = !done.timed_out && !running;
        if stopped {
            memory_killed |= oom_stopped;
            self.podman.call(["start", &self.name])?;
        }
        let mut left_running = false;
        if !done.timed_out && !stopped && self.left_processes()? {
            restart(&self.podman, &self.name)?;
            left_running = true;
        }
        if done.timed_out || left_running || stopped {
            self.refresh_cgroup()?;
        }
        let output = done.output.text();
        let disk_full = exit_code != Some(0)
            && !done.timed_out
            && (NO_SPACE.iter().any(|m| output.contains(m)) || !self.space_left()?);
        let outcome = Outcome {
            exit_code,
            output_bytes: done.output.total(),
            output_cut: done.output.left_out() > 0,
            output,
            seconds: done.elapsed.as_secs_f64(),
            timed_out: done.timed_out,
            memory_killed,
            disk_full,
            left_running,
            cpu_seconds: cpu_before
                .zip(cpu_after)
                .map(|(before, after)| after.saturating_sub(before) as f64 / 1e6),
        };
        write(log, step, "command_result", outcome.to_json())?;
        let reached = [
            ("time", outcome.timed_out),
            ("memory", outcome.memory_killed),
            ("disk", outcome.disk_full),
            ("background_processes", outcome.left_running),
        ];
        for (limit, hit) in reached {
            if hit {
                write(log, step, "limit_reached", json!({ "limit": limit }))?;
            }
        }
        let reason = if outcome.timed_out {
            Some("time")
        } else if stopped {
            Some("container_stopped")
        } else if outcome.left_running {
            Some("background_processes")
        } else {
            None
        };
        if let Some(reason) = reason {
            write(log, step, "sandbox_restart", json!({ "reason": reason }))?;
        }

        Ok(outcome)
    }

    /// Stops the container, then saves the changes from a fresh one.
    ///
    /// # Errors
    ///
    /// Fails if Podman or Git fails, or the log can't be written.
    pub fn diff(&mut self, log: &mut EventLog) -> Result<Diff, String> {
        let mut pathspecs = vec![".".to_owned()];
        pathspecs.extend(
            self.config
                .exclude
                .iter()
                .map(|glob| format!(":(exclude,glob){glob}")),
        );
        self.diff_of(pathspecs, "diff", log)
    }

    /// Stops the container, then saves the changes under `paths` only, such
    /// as test files left out of [`Sandbox::diff`].
    ///
    /// # Errors
    ///
    /// Fails if a path isn't a plain path inside the source, if Podman or Git fails,
    /// or if the log can't be written.
    pub fn diff_paths(&mut self, paths: &[String], log: &mut EventLog) -> Result<Diff, String> {
        if paths.is_empty() {
            return Err("no paths to compare".to_owned());
        }
        let mut pathspecs = Vec::new();
        for path in paths {
            let rel = protected_path(&self.config.source, Path::new(path))?;
            pathspecs.push(format!(":(literal){rel}"));
        }
        self.diff_of(pathspecs, "diff_paths", log)
    }

    fn diff_of(
        &mut self,
        pathspecs: Vec<String>,
        event: &str,
        log: &mut EventLog,
    ) -> Result<Diff, String> {
        self.stop()?;
        let mut args = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            DIFF_SCRIPT.to_owned(),
            "sh".to_owned(),
        ];
        args.extend(pathspecs);
        let done = self.helper(&args, &[], self.config.limits.diff)?;
        if done.status.and_then(|s| s.code()) != Some(0) || done.timed_out {
            return Err(format!(
                "cannot make the diff: {}",
                ledger::screen::one_line(&done.output.text(), 400)
            ));
        }
        let patch = done.output.whole();
        let files = patch.as_ref().map_or(0, |p| count_files(p));
        let diff = Diff {
            bytes: done.output.total(),
            files,
            patch,
        };
        write(
            log,
            self.commands,
            event,
            json!({
                "bytes": diff.bytes,
                "files": diff.files,
                "too_large": diff.patch.is_none(),
            }),
        )?;
        Ok(diff)
    }

    /// Removes the container and empties the slot.
    ///
    /// # Errors
    ///
    /// Fails if Podman fails or the log can't be written.
    pub fn remove(mut self, log: &mut EventLog) -> Result<(), String> {
        let result = self.remove_quietly();
        write(
            log,
            self.commands,
            "sandbox_remove",
            json!({ "ok": result.is_ok(), "error": result.as_ref().err() }),
        )?;
        result
    }

    /// Leaves the container running and releases the slot, as a killed
    /// harness would. For testing cleanup after a crash.
    pub(crate) fn abandon(mut self) {
        self.state = State::Removed;
    }

    fn remove_quietly(&mut self) -> Result<(), String> {
        if self.state == State::Removed {
            return Ok(());
        }
        self.state = State::Removed;
        let containers = remove_slot_containers(&self.podman, &self.slot.dir);
        let layers = clear_layers(&self.podman, &self.slot.dir);
        containers.and(layers)
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.state == State::Running {
            self.podman.stop_now(&self.name)?;
            self.state = State::Stopped;
        }
        Ok(())
    }

    /// A `podman exec` of `argv` as the agent, in the source folder, for a
    /// caller that captures its output itself. The caller must bound its
    /// time, for example with the container's `timeout`.
    pub fn command(&self, argv: &[String]) -> std::process::Command {
        self.exec_command(argv)
    }

    /// As [`Sandbox::command`], for a command the caller also writes to.
    pub fn command_with_input(&self, argv: &[String]) -> std::process::Command {
        self.podman.command(self.exec_args(argv, true))
    }

    /// Runs a short helper command as the agent, with `input` on its
    /// standard input, and returns its standard output separately. The
    /// tools use it to read and write files. It is bounded by `limit`
    /// inside the container, and keeps at most `max_stdout` bytes.
    ///
    /// # Errors
    ///
    /// Fails if the sandbox isn't running or Podman can't be run.
    pub fn exec(
        &self,
        argv: &[String],
        input: Option<&[u8]>,
        limit: Duration,
        max_stdout: usize,
    ) -> Result<Exec, String> {
        if self.state != State::Running {
            return Err("the sandbox isn't running".to_owned());
        }
        let seconds = limit.as_secs().max(1).to_string();
        let mut bounded = ["timeout", "-s", "KILL", &seconds]
            .map(String::from)
            .to_vec();
        bounded.extend(argv.iter().cloned());
        let args = self.exec_args(&bounded, input.is_some());
        exec::run(self.podman.command(args), input, limit, max_stdout)
    }

    fn exec_command(&self, argv: &[String]) -> std::process::Command {
        self.podman.command(self.exec_args(argv, false))
    }

    fn exec_args(&self, argv: &[String], input: bool) -> Vec<String> {
        let mut args = vec!["exec".to_owned()];
        if input {
            args.push("--interactive".to_owned());
        }
        args.push(format!("--user={0}:{0}", self.config.uid));
        args.push(format!("--workdir={WORK_DIR}"));
        args.push(self.name.clone());
        args.extend(argv.iter().cloned());
        args
    }

    /// Runs a script in a fresh container that sees the original source at
    /// `/a`, the changed source at `/b` and a scratch folder at `/g`.
    fn helper(
        &self,
        argv: &[String],
        volumes: &[String],
        output: usize,
    ) -> Result<capture::Finished, String> {
        if self.state != State::Stopped {
            return Err("stop the sandbox first".to_owned());
        }
        let slot = podman::mount_path(&self.slot.dir)?;
        let helper_name = format!("{}-helper", self.name);
        let mut args = restricted_args(&self.config, &helper_name, &self.run_id, slot);
        args.splice(1..1, ["--rm".to_owned(), "--workdir=/".to_owned()]);
        args.push(format!("--volume={}:/a:ro", self.source));
        args.push(format!(
            "--volume={}:/b:O,upperdir={slot}/upper,workdir={slot}/work-diff",
            self.source
        ));
        args.push(format!("--volume={slot}/git:/g"));
        args.extend(volumes.iter().cloned());
        args.push(self.image_id.clone());
        args.extend(argv.iter().cloned());
        // The work folder must be empty for each overlay mount.
        clear_dirs(
            &self.podman,
            &self.slot.dir,
            &["work-diff", "git"],
            self.config.uid,
        )?;
        let podman = &self.podman;
        capture::run(
            podman.command(&args),
            self.config.limits.build_time,
            output,
            0,
            // Killing `podman run` would leave the container running. If
            // this fails too, removal finds it by its slot label.
            || drop(podman.remove_now(&[&helper_name])),
        )
        .map_err(|e| format!("cannot run podman: {e}"))
    }

    fn refresh_cgroup(&mut self) -> Result<(), String> {
        let path =
            self.podman
                .call(["inspect", "--format", "{{.State.CgroupPath}}", &self.name])?;
        let path = path.trim().trim_start_matches('/');
        self.cgroup = (!path.is_empty()).then(|| Path::new("/sys/fs/cgroup").join(path));
        Ok(())
    }

    fn cpu_usec(&self) -> Option<u64> {
        cpu_usec(self.cgroup.as_deref()?)
    }

    /// Memory kills counted for the container, which Podman doesn't report.
    fn oom_kills(&self) -> Option<u64> {
        let text = fs::read_to_string(self.cgroup.as_ref()?.join("memory.events")).ok()?;
        oom_kill_count(&text)
    }

    /// Whether the container is running, and whether a memory kill
    /// stopped it.
    fn container_state(&self) -> Result<(bool, bool), String> {
        let state = self.podman.call([
            "inspect",
            "--format",
            "{{.State.Running}} {{.State.OOMKilled}}",
            &self.name,
        ])?;
        let mut words = state.split_whitespace();
        Ok((words.next() == Some("true"), words.next() == Some("true")))
    }

    /// Whether processes outlived the command. A process that is exiting
    /// may still be listed, so look twice before restarting.
    fn left_processes(&self) -> Result<bool, String> {
        if self.process_count()? <= IDLE_PROCESSES {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
        Ok(self.process_count()? > IDLE_PROCESSES)
    }

    fn process_count(&self) -> Result<usize, String> {
        let table = self.podman.call(["top", &self.name, "pid"])?;
        Ok(table
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .count())
    }

    /// Whether a small file can still be written to the writable layer.
    fn space_left(&self) -> Result<bool, String> {
        let argv: Vec<String> = [
            "sh",
            "-c",
            "p=/w/.quarry-space-probe-$$; [ -e \"$p\" ] && exit 0; \
             head -c 65536 /dev/zero > \"$p\"; s=$?; rm -f \"$p\"; exit $s",
        ]
        .map(str::to_owned)
        .to_vec();
        let done = capture::run(self.exec_command(&argv), PROBE_TIME, 4096, 0, || {})
            .map_err(|e| format!("cannot run podman exec: {e}"))?;
        Ok(done.status.is_some_and(|s| s.success()))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Best effort after an error; the next start also cleans up.
        let _ = self.remove_quietly();
    }
}

/// The diff, made in a container. Git's repository lives in `/g`, on the
/// slot's disk, so the source isn't limited by `/tmp`. `-f` adds files a
/// `.gitignore` in the source would hide; the arguments are Git pathspecs.
const DIFF_SCRIPT: &str = r#"
export GIT_DIR=/g/repo GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
setup() {
  git init -q &&
  git config core.bare false &&
  git config core.autocrlf false &&
  git config core.filemode true &&
  git config core.symlinks true &&
  cd /a && git --work-tree=/a add -A -f -- "$@" &&
  git -c user.name=quarry -c user.email=quarry@invalid commit -q --allow-empty --no-verify -m original &&
  cd /b && git --work-tree=/b add -A -f -- "$@"
}
if ! setup "$@" > /g/setup.log 2>&1; then
  echo "diff setup failed:"; tail -c 4000 /g/setup.log; exit 3
fi
exec git diff --cached --binary -M --no-ext-diff --no-textconv --no-color
"#;

fn count_files(patch: &[u8]) -> usize {
    patch
        .split(|b| *b == b'\n')
        .filter(|line| line.starts_with(b"diff --git "))
        .count()
}

/// The cgroup's CPU time so far, in microseconds.
/// Memory used now by the containers of run `run` and its final check, in
/// bytes; 0 for a run with no container.
pub fn run_memory(podman: &Podman, run: &str) -> u64 {
    let mut total = 0u64;
    for id in [run.to_owned(), format!("{run}-check")] {
        let filter = format!("label={RUN_LABEL}={id}");
        let Ok(names) = podman.call(["ps", "--filter", &filter, "--format", "{{.Names}}"]) else {
            continue;
        };
        for name in names.lines().filter(|n| !n.is_empty()) {
            let Ok(path) = podman.call(["inspect", "--format", "{{.State.CgroupPath}}", name])
            else {
                continue;
            };
            let path = path.trim().trim_start_matches('/');
            if path.is_empty() {
                continue;
            }
            let file = Path::new("/sys/fs/cgroup")
                .join(path)
                .join("memory.current");
            if let Some(bytes) = fs::read_to_string(file)
                .ok()
                .and_then(|t| t.trim().parse::<u64>().ok())
            {
                total = total.saturating_add(bytes);
            }
        }
    }
    total
}

fn cpu_usec(cgroup: &Path) -> Option<u64> {
    let text = fs::read_to_string(cgroup.join("cpu.stat")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("usage_usec "))
        .and_then(|v| v.trim().parse().ok())
}

fn write(log: &mut EventLog, step: u64, event: &str, fields: Value) -> Result<(), String> {
    log.write(step, event, Tokens::default(), fields)
        .map_err(|e| format!("cannot write the event log: {e}"))
}

fn restart(podman: &Podman, name: &str) -> Result<(), String> {
    // Stopped first, on its own: a restart that fails because the container
    // is slow to die can't be repeated.
    podman.stop_now(name)?;
    podman.call(["restart", "--time=0", name]).map(drop)
}

/// The flags every container gets, before its mounts and image.
fn restricted_args(config: &Config, name: &str, run_id: &str, slot: &str) -> Vec<String> {
    let l = &config.limits;
    let mut args: Vec<String> = [
        "run",
        "--init",
        "--network=none",
        "--passwd=false",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--read-only",
        "--read-only-tmpfs=false",
        "--hostname=sandbox",
        "--no-hosts",
        "--log-driver=none",
        "--unsetenv-all",
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend([
        format!("--name={name}"),
        format!("--user={0}:{0}", config.uid),
        format!("--pids-limit={}", l.processes),
        format!("--memory={}", l.memory),
        format!("--memory-swap={}", l.memory),
        format!("--cpus={}", l.cpus),
        format!("--tmpfs=/tmp:rw,nosuid,nodev,size={},mode=1777", l.tmp),
        format!(
            "--tmpfs={HOME_DIR}:rw,nosuid,nodev,size={},mode=0700,U",
            l.tmp
        ),
        // Podman would copy in the host's DNS settings.
        format!("--volume={slot}/resolv.conf:/etc/resolv.conf:ro"),
        format!("--label={LABEL}=1"),
        format!("--label={SLOT_LABEL}={slot}"),
        format!("--label={RUN_LABEL}={run_id}"),
    ]);
    for (key, value) in environment(l) {
        args.push(format!("--env={key}={value}"));
    }
    args
}

/// Arguments for the long-running container commands are run in.
fn run_args(
    config: &Config,
    image_id: &str,
    name: &str,
    run_id: &str,
    slot: &Path,
) -> Result<Vec<String>, String> {
    let source = podman::mount_path(&config.source)?;
    let slot = podman::mount_path(slot)?;
    let mut args = restricted_args(config, name, run_id, slot);
    args.insert(1, "--detach".to_owned());
    args.push(format!("--workdir={WORK_DIR}"));
    args.push(format!(
        "--volume={source}:{WORK_DIR}:O,upperdir={slot}/upper,workdir={slot}/work"
    ));
    for path in &config.protected {
        let rel = protected_path(&config.source, path)?;
        args.push(format!("--volume={source}/{rel}:{WORK_DIR}/{rel}:ro"));
    }
    args.extend([
        image_id.to_owned(),
        "sleep".to_owned(),
        "infinity".to_owned(),
    ]);
    Ok(args)
}

/// Checks a protected path: relative, plain, inside the source, and not
/// reached through a symbolic link, which could mount a host folder.
fn protected_path(source: &Path, path: &Path) -> Result<String, String> {
    let shown = path.display();
    let mut current = source.to_owned();
    let mut parts = 0;
    for part in path.components() {
        let Component::Normal(name) = part else {
            return Err(format!(
                "protected path {shown} must be relative, without . or .."
            ));
        };
        current.push(name);
        let meta =
            fs::symlink_metadata(&current).map_err(|e| format!("protected path {shown}: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "protected path {shown} goes through a symbolic link"
            ));
        }
        parts += 1;
    }
    if parts == 0 {
        return Err("a protected path can't be empty".to_owned());
    }
    podman::mount_path(&current)?;
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("protected path {shown} is not valid UTF-8"))
}

fn is_read_only_snapshot(path: &Path) -> Result<bool, String> {
    let search = std::env::var_os("PATH").map_or_else(
        || "/usr/sbin:/sbin:/usr/bin:/bin".into(),
        |p| {
            let mut p = p;
            p.push(":/usr/sbin:/sbin");
            p
        },
    );
    let btrfs = crate::find_program("btrfs", Some(&search))
        .ok_or("btrfs-progs is needed to check the source snapshot")?;
    let output = std::process::Command::new(btrfs)
        .env_clear()
        .args(["property", "get", "-ts"])
        .arg(path)
        .arg("ro")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run btrfs: {e}"))?;
    Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "ro=true")
}

fn oom_kill_count(memory_events: &str) -> Option<u64> {
    memory_events
        .lines()
        .find_map(|l| l.strip_prefix("oom_kill "))
        .and_then(|n| n.trim().parse().ok())
}

fn layer_paths(slot: &Path, names: &[&str]) -> Vec<String> {
    names
        .iter()
        .map(|n| slot.join(n).to_string_lossy().into_owned())
        .collect()
}

/// Empties the slot's layers. Their files belong to the sub-UID, so this
/// runs inside Podman's user namespace.
fn clear_layers(podman: &Podman, slot: &Path) -> Result<(), String> {
    let mut args = vec![
        "unshare".to_owned(),
        "rm".to_owned(),
        "-rf".to_owned(),
        "--".to_owned(),
    ];
    args.extend(layer_paths(slot, &LAYERS));
    args.extend(layer_paths(slot, &[OOM_MARKER]));
    podman.call(args).map(drop)
}

fn clear_dirs(podman: &Podman, slot: &Path, names: &[&str], uid: u32) -> Result<(), String> {
    let paths = layer_paths(slot, names);
    let mut rm = vec![
        "unshare".to_owned(),
        "rm".to_owned(),
        "-rf".to_owned(),
        "--".to_owned(),
    ];
    rm.extend(paths.iter().cloned());
    podman.call(rm)?;
    make_dirs(podman, &paths, uid)
}

fn make_dirs(podman: &Podman, paths: &[String], uid: u32) -> Result<(), String> {
    let mut mkdir = vec!["unshare".to_owned(), "mkdir".to_owned(), "--".to_owned()];
    mkdir.extend(paths.iter().cloned());
    podman.call(mkdir)?;
    let mut chown = vec![
        "unshare".to_owned(),
        "chown".to_owned(),
        format!("{uid}:{uid}"),
        "--".to_owned(),
    ];
    chown.extend(paths.iter().cloned());
    podman.call(chown).map(drop)
}

fn prepare_layers(podman: &Podman, slot: &Path, uid: u32) -> Result<(), String> {
    make_dirs(podman, &layer_paths(slot, &LAYERS), uid)?;
    let resolv = slot.join("resolv.conf");
    fs::write(&resolv, "")
        .and_then(|()| fs::set_permissions(&resolv, Permissions::from_mode(0o644)))
        .map_err(|e| format!("cannot write {}: {e}", resolv.display()))
}

/// Removes every container labeled with this slot. Returns how many.
fn remove_slot_containers(podman: &Podman, slot: &Path) -> Result<usize, String> {
    let filter = format!("label={SLOT_LABEL}={}", slot.display());
    let ids = podman.call(["ps", "--all", "--quiet", "--filter", &filter])?;
    let ids: Vec<&str> = ids.split_whitespace().collect();
    if !ids.is_empty() {
        podman.remove_now(&ids)?;
    }
    Ok(ids.len())
}

/// Removes containers and layers left by runs that ended without cleaning
/// up: those whose slot isn't locked. Returns how many containers.
/// Removes the containers of every run that has ended: those whose slot
/// isn't locked. A run in progress holds its slot's lock and is left alone.
///
/// # Errors
///
/// Fails if Podman fails.
pub fn clean(podman: &Podman) -> Result<usize, String> {
    sweep(podman, Path::new(""))
}

fn sweep(podman: &Podman, own: &Path) -> Result<usize, String> {
    let filter = format!("label={LABEL}=1");
    let format = format!("{{{{index .Labels \"{SLOT_LABEL}\"}}}}");
    let listed = podman.call(["ps", "--all", "--filter", &filter, "--format", &format])?;
    let mut slots: Vec<PathBuf> = listed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .filter(|p| p != own)
        .collect();
    slots.sort();
    slots.dedup();
    let mut removed = 0;
    for slot in slots {
        let lock = match open_lock_existing(&slot) {
            Some(lock) => lock,
            None => {
                removed += remove_slot_containers(podman, &slot)?;
                continue;
            }
        };
        let free =
            try_lock_briefly(&lock).map_err(|e| format!("cannot lock {}: {e}", slot.display()))?;
        if free {
            // A run that just ended has removed its containers and layers
            // and released the lock; it may be about to take it again for
            // its next container. Only a slot that still has containers was
            // left by a run that didn't clean up.
            let left = remove_slot_containers(podman, &slot)?;
            if left > 0 {
                clear_layers(podman, &slot)?;
            }
            removed += left;
        }
    }
    Ok(removed)
}

fn open_lock_existing(slot: &Path) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(slot.join("lock"))
        .ok()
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
    use testkit::Scratch;

    fn config(scratch: &Scratch) -> Config {
        let source = scratch.path().join("src");
        fs::create_dir_all(source.join("tests")).unwrap();
        Config::new("img", &source, &scratch.path().join("slot"))
    }

    #[test]
    fn containers_get_every_restriction() {
        let scratch = Scratch::new();
        let mut c = config(&scratch);
        c.protected.push(PathBuf::from("tests"));
        let slot = scratch.path().join("slot");
        let args = run_args(&c, "abc123", "quarry-r1", "r1", &slot).unwrap();
        for flag in [
            "--detach",
            "--network=none",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--read-only",
            "--read-only-tmpfs=false",
            "--passwd=false",
            "--no-hosts",
            "--unsetenv-all",
            "--user=10001:10001",
            "--pids-limit=4096",
            "--memory=8589934592",
            "--memory-swap=8589934592",
            "--cpus=4",
            "--label=quarry.sandbox=1",
            "--label=quarry.run=r1",
        ] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}: {args:?}");
        }
        let src = c.source.display();
        let slot = slot.display();
        assert!(args.contains(&format!(
            "--volume={src}:/w:O,upperdir={slot}/upper,workdir={slot}/work"
        )));
        assert!(args.contains(&format!("--volume={src}/tests:/w/tests:ro")));
        assert_eq!(&args[args.len() - 3..], ["abc123", "sleep", "infinity"]);
        // Nothing the host sets reaches the container.
        let env: Vec<_> = args.iter().filter(|a| a.starts_with("--env")).collect();
        assert_eq!(env.len(), environment(&c.limits).len());
        assert!(env.iter().all(|a| a.contains('=')));
        assert!(
            !args
                .iter()
                .any(|a| a.contains("env-host") || a.contains("--env-file"))
        );
    }

    #[test]
    fn unsafe_paths_are_refused() {
        let scratch = Scratch::new();
        let mut c = config(&scratch);
        c.source = PathBuf::from("/srv/a,upperdir=/etc");
        assert!(run_args(&c, "id", "n", "r", Path::new("/slot")).is_err());
        let c = config(&scratch);
        assert!(run_args(&c, "id", "n", "r", Path::new("/slot:x")).is_err());
    }

    #[test]
    fn protected_paths_stay_inside_the_source() {
        let scratch = Scratch::new();
        let c = config(&scratch);
        std::os::unix::fs::symlink("/home", c.source.join("link")).unwrap();
        assert!(protected_path(&c.source, Path::new("tests")).is_ok());
        for bad in ["../x", "/etc", "", "./tests", "link", "link/x", "missing"] {
            assert!(protected_path(&c.source, Path::new(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_the_memory_kill_count() {
        let events = "low 0\nhigh 0\nmax 3\noom 1\noom_kill 2\noom_group_kill 0\n";
        assert_eq!(oom_kill_count(events), Some(2));
        assert_eq!(oom_kill_count("low 0\n"), None);
    }

    #[test]
    fn a_slot_can_be_locked_once() {
        let scratch = Scratch::new();
        let dir = scratch.path().join("slot");
        let first = Slot::acquire(&dir).unwrap();
        let err = Slot::acquire(&dir).unwrap_err();
        assert!(err.contains("in use"), "{err}");
        drop(first);
        if let Err(e) = Slot::acquire(&dir) {
            panic!("{e}");
        }
    }

    #[test]
    fn counts_files_in_a_patch() {
        let patch = b"diff --git a/x b/x\n+1\ndiff --git a/y b/y\n-2\n";
        assert_eq!(count_files(patch), 2);
    }
}
