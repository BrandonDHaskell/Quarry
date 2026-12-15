//! `quarry queue run` and `quarry queue results`: options, and the host
//! the queue runs on.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use super::{Ended, Host, Options, Queue, results};
use pit::{self, Podman};

pub const USAGE: &str = "\
queue options:
  quarry queue run --intake DIR --slots DIR [options]
    --intake DIR      one folder per task (see stage-task.sh --queue)
    --slots DIR       slot N's writable folder is DIR/N
    --control DIR     stop requests: stop-RUN, stop-all (default: none)
    --jobs N          agents at once, 1 to 4 (default 1)
    --out DIR         each run's log, diff, report and progress
                      (default: $XDG_STATE_HOME/quarry/tasks)
    --export DIR      also copy each run's files to DIR/TASK/RUN
    --status DIR      status.json and status.txt (default: the state folder)
    --prepare FILE    run as FILE TASK_DIR SLOT before each task
    --max-minutes N   time limit for a task that doesn't set its own
                      (default 120)
    --url URL         model server (default: $QUARRY_BASE_URL or
                      http://127.0.0.1:8000/v1)
  The queue's state and lock are in $XDG_STATE_HOME/quarry/queue. It exits
  with 0 when every task has run, 1 when it stopped starting tasks. A task
  folder's `attempts` file (a number, 1 to 8) asks for that many attempts,
  each with its own seed and slot.

  quarry queue results --status DIR
    lists, for each task, the attempts that passed the final check with no
    cheating flags, smallest diff first, from DIR/status.json";

pub enum Command {
    Run(Box<Options>),
    Results(PathBuf),
}

/// Reads a `quarry queue` command. Returns `None` when help was
/// requested.
///
/// # Errors
///
/// Returns a message for a bad option.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Command>, String> {
    match args.next().as_deref() {
        Some("run") => Ok(parse_run(args)?.map(|o| Command::Run(Box::new(o)))),
        Some("results") => {
            let mut status = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--status" => {
                        status = Some(PathBuf::from(args.next().ok_or("--status needs a value")?));
                    }
                    "-h" | "--help" => return Ok(None),
                    _ => return Err(format!("unknown option: {arg}")),
                }
            }
            Ok(Some(Command::Results(
                status.ok_or("--status DIR is required")?,
            )))
        }
        Some("-h" | "--help") | None => Ok(None),
        Some(other) => Err(format!("unknown queue command: {other}\n\n{USAGE}")),
    }
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let state = pit::cli::state_dir()?;
    let mut intake = None;
    let mut slots_root = None;
    let mut control = None;
    let mut jobs = 1;
    let mut out = state.join("tasks");
    let mut export = None;
    let mut status = None;
    let mut prepare = None;
    let mut max_minutes = 120;
    let mut url =
        std::env::var("QUARRY_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_owned());
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--intake" => intake = Some(PathBuf::from(value()?)),
            "--slots" => slots_root = Some(PathBuf::from(value()?)),
            "--control" => control = Some(PathBuf::from(value()?)),
            "--jobs" => {
                let text = value()?;
                jobs = text
                    .parse()
                    .ok()
                    .filter(|n| (1..=pit::slots::MAX_SLOTS).contains(n))
                    .ok_or(format!("--jobs needs 1 to 4, not {text:?}"))?;
            }
            "--out" => out = PathBuf::from(value()?),
            "--export" => export = Some(PathBuf::from(value()?)),
            "--status" => status = Some(PathBuf::from(value()?)),
            "--prepare" => prepare = Some(PathBuf::from(value()?)),
            "--max-minutes" => {
                let text = value()?;
                max_minutes = text
                    .parse()
                    .ok()
                    .filter(|n| (1..=24 * 60).contains(n))
                    .ok_or(format!("--max-minutes needs 1 to 1440, not {text:?}"))?;
            }
            "--url" => url = value()?,
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let state_dir = state.join("queue");
    let harness =
        std::env::current_exe().map_err(|e| format!("cannot find the harness itself: {e}"))?;
    Ok(Some(Options {
        intake: intake.ok_or("--intake DIR is required")?,
        // With no control folder, a path that never exists.
        control: control.unwrap_or_else(|| state_dir.join("no-control")),
        slots_root: slots_root.ok_or("--slots DIR is required")?,
        jobs,
        out,
        export,
        status_dir: status.unwrap_or_else(|| state_dir.clone()),
        state_dir,
        harness,
        prepare,
        url,
        max_minutes,
        agent_memory: pit::Limits::default().memory,
        spare_memory: 8 << 30,
        stop_grace: Duration::from_secs(10 * 60),
        poll: Duration::from_secs(2),
    }))
}

pub fn main(command: &Command) -> ExitCode {
    match command {
        Command::Run(options) => run(options),
        Command::Results(dir) => match results::load(&dir.join("status.json")) {
            Ok(jobs) => {
                print!("{}", results::render(&jobs));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run(options: &Options) -> ExitCode {
    let mut host = match RealHost::new() {
        Ok(host) => host,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut log = std::io::stderr();
    let result = Queue::open(options, &mut host, &mut log).and_then(|mut q| q.run());
    match result {
        Ok(Ended::Empty) => ExitCode::SUCCESS,
        Ok(Ended::Halted(_)) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

struct RealHost {
    podman: Podman,
}

impl RealHost {
    fn new() -> Result<Self, String> {
        Ok(Self {
            podman: Podman::find()?,
        })
    }
}

impl Host for RealHost {
    fn mem_available(&mut self) -> Result<u64, String> {
        let text = std::fs::read_to_string("/proc/meminfo")
            .map_err(|e| format!("cannot read /proc/meminfo: {e}"))?;
        mem_available(&text).ok_or_else(|| "no MemAvailable in /proc/meminfo".to_owned())
    }

    fn run_memory(&mut self, run: &str) -> u64 {
        pit::run_memory(&self.podman, run)
    }

    fn model_up(&mut self, url: &str) -> bool {
        model::inference::Client::new(url, Duration::from_secs(10), Duration::from_secs(10))
            .model(None)
            .is_ok()
    }

    fn model_metrics(&mut self, url: &str) -> Option<model::metrics::ServerMetrics> {
        // Read every poll, so a server that hangs mustn't hold the queue up.
        model::metrics::read(url, Duration::from_secs(2)).ok()
    }

    fn clean(&mut self) -> Result<usize, String> {
        pit::clean(&self.podman)
    }
}

/// Reads `MemAvailable:  N kB` from `/proc/meminfo` text, in bytes.
fn mem_available(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let mut fields = line.split_whitespace().skip(1);
    let n: u64 = fields.next()?.parse().ok()?;
    match fields.next() {
        Some("kB") => n.checked_mul(1024),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_mem_available() {
        let text =
            "MemTotal:       97000000 kB\nMemFree:        1000 kB\nMemAvailable:   44040192 kB\n";
        assert_eq!(super::mem_available(text), Some(44_040_192 * 1024));
        assert_eq!(super::mem_available("MemAvailable: 5\n"), None);
        assert_eq!(super::mem_available("MemFree: 5 kB\n"), None);
    }
}
