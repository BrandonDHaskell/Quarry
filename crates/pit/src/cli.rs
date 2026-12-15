//! `quarry sandbox run`, `check` and `clean`.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use super::check::{self, Status};
use super::slots::Slot;
use super::{Config, Kind, Podman, Sandbox};
use ledger::events::{self, EventLog};

pub const USAGE: &str = "\
sandbox options:
  quarry sandbox run --image IMAGE --source DIR [options] -- COMMAND [ARG...]
    --slot DIR        folder for the run's lock and writable layer
                      (default: $XDG_STATE_HOME/quarry/slots/0)
    --slot-number N   run as slot N's user (0 to 3; default 0), on that slot's
                      own copy of the source
    --protect PATH    keep PATH under the source read-only (repeatable)
    --exclude GLOB    leave matching paths out of the diff (repeatable;
                      default: **/build/**)
    --plain-source    allow a source that isn't a read-only btrfs snapshot
    --build           use the build time limit (10 minutes, not 2)
    --memory-mb N     memory limit (default: 8192)
    --cpus N          CPU limit (default: 4)
    --minutes N       time limit for this command
    --diff FILE       where to save the diff (default: next to the log)
  quarry sandbox check --image IMAGE [--disk-slot DIR] [--only NAME]
    runs every container check and prints PASS, FAIL or SKIP for each
  quarry sandbox clean
    removes the containers of every run that has ended, such as one whose
    service was stopped, and empties their slots";

pub struct RunOptions {
    config: Config,
    kind: Kind,
    argv: Vec<String>,
    diff: Option<PathBuf>,
    log_dir: PathBuf,
}

pub struct CheckOptions {
    image: String,
    disk_slot: Option<PathBuf>,
    only: Option<String>,
}

pub enum Options {
    Run(Box<RunOptions>),
    Check(CheckOptions),
    Clean,
    Help,
}

pub fn state_dir() -> Result<PathBuf, String> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("quarry"))
        .ok_or_else(|| "cannot find a state folder: set HOME or XDG_STATE_HOME".to_owned())
}

fn number<T: std::str::FromStr>(option: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{option} needs a whole number, not {text:?}"))
}

/// Reads `quarry sandbox` options.
///
/// # Errors
///
/// Returns a message for a bad or missing option.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    match args.next().as_deref() {
        Some("run") => parse_run(args).map(|r| Options::Run(Box::new(r))),
        Some("check") => parse_check(args).map(Options::Check),
        Some("clean") => match args.next() {
            None => Ok(Options::Clean),
            Some(extra) => Err(format!("clean takes no options, not {extra:?}")),
        },
        Some("-h" | "--help") => Ok(Options::Help),
        _ => Err(USAGE.to_owned()),
    }
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<RunOptions, String> {
    let mut image = None;
    let mut source = None;
    let mut slot = None;
    let mut slot_number = 0;
    let mut protected = Vec::new();
    let mut exclude = Vec::new();
    let mut plain = false;
    let mut kind = Kind::Command;
    let mut memory_mb = None;
    let mut cpus = None;
    let mut minutes = None;
    let mut diff = None;
    let mut argv = Vec::new();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--image" => image = Some(value()?),
            "--source" => source = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--slot-number" => slot_number = number::<u32>(&arg, &value()?)?,
            "--protect" => protected.push(PathBuf::from(value()?)),
            "--exclude" => exclude.push(value()?),
            "--plain-source" => plain = true,
            "--build" => kind = Kind::Build,
            "--memory-mb" => memory_mb = Some(number::<u64>(&arg, &value()?)?),
            "--cpus" => cpus = Some(number::<u32>(&arg, &value()?)?),
            "--minutes" => minutes = Some(number::<u64>(&arg, &value()?)?),
            "--diff" => diff = Some(PathBuf::from(value()?)),
            "--" => {
                argv.extend(args.by_ref());
                break;
            }
            _ => return Err(format!("unknown option: {arg} (put the command after --)")),
        }
    }
    let image = image.ok_or("--image is required")?;
    let source = source.ok_or("--source DIR is required")?;
    if argv.is_empty() {
        return Err("give the command after --".to_owned());
    }
    let state = state_dir()?;
    let slot = slot.unwrap_or_else(|| state.join("slots/0"));
    let slot = Slot::new(slot_number, &slot, &source)?;
    let mut config = Config::new(&image, &slot.source, &slot.dir);
    config.uid = slot.uid;
    config.protected = protected;
    if !exclude.is_empty() {
        config.exclude = exclude;
    }
    config.require_snapshot = !plain;
    if let Some(mb) = memory_mb {
        config.limits.memory = mb
            .checked_mul(1 << 20)
            .filter(|m| *m > 0)
            .ok_or("bad --memory-mb")?;
    }
    if let Some(cpus) = cpus {
        config.limits.cpus = Some(cpus)
            .filter(|c| *c > 0)
            .ok_or("--cpus must be at least 1")?;
    }
    if let Some(minutes) = minutes {
        let limit = Duration::from_secs(minutes.saturating_mul(60));
        config.limits.command_time = limit;
        config.limits.build_time = limit;
    }
    Ok(RunOptions {
        config,
        kind,
        argv,
        diff,
        log_dir: state.join("runs"),
    })
}

fn parse_check(mut args: impl Iterator<Item = String>) -> Result<CheckOptions, String> {
    let mut image = None;
    let mut disk_slot = None;
    let mut only = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--image" => image = Some(value()?),
            "--disk-slot" => disk_slot = Some(PathBuf::from(value()?)),
            "--only" => only = Some(value()?),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    Ok(CheckOptions {
        image: image.ok_or("--image is required")?,
        disk_slot,
        only,
    })
}

/// Runs one command in a new sandbox, saves the diff and removes it.
pub fn run(options: Box<RunOptions>) -> ExitCode {
    match run_inner(*options) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run_inner(options: RunOptions) -> Result<ExitCode, String> {
    let podman = Podman::find()?;
    let run_id = events::run_id(SystemTime::now(), std::process::id());
    let mut log = EventLog::create(&options.log_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", options.log_dir.display()))?;
    eprintln!("log: {}", log.path().display());
    let mut sandbox = Sandbox::start(podman, options.config, &run_id, &mut log)?;
    let outcome = sandbox.run(&options.argv, options.kind, &mut log)?;
    // The output comes from code in the sandbox: no terminal controls.
    print!("{}", ledger::screen::clean(&outcome.output));
    let diff = sandbox.diff(&mut log)?;
    sandbox.remove(&mut log)?;

    let diff_path = options
        .diff
        .unwrap_or_else(|| log.path().with_extension("diff"));
    match &diff.patch {
        Some(patch) => {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&diff_path)
                .and_then(|mut f| f.write_all(patch))
                .map_err(|e| format!("cannot save the diff to {}: {e}", diff_path.display()))?;
            eprintln!("diff: {} ({} files)", diff_path.display(), diff.files);
        }
        None => eprintln!("diff: not saved, {} bytes is over the limit", diff.bytes),
    }
    let mut notes = Vec::new();
    for (note, hit) in [
        ("stopped at the time limit", outcome.timed_out),
        ("killed for memory", outcome.memory_killed),
        ("disk full", outcome.disk_full),
        ("background processes stopped", outcome.left_running),
        ("output cut", outcome.output_cut),
    ] {
        if hit {
            notes.push(note);
        }
    }
    eprintln!(
        "exit: {} after {:.1}s{}{}",
        outcome
            .exit_code
            .map_or("none".to_owned(), |c| c.to_string()),
        outcome.seconds,
        if notes.is_empty() { "" } else { "; " },
        notes.join(", ")
    );
    // Like `timeout`, 124 means the time limit was reached.
    let code = match outcome.exit_code {
        Some(code) => u8::try_from(code).unwrap_or(1),
        None => 124,
    };
    Ok(ExitCode::from(code))
}

/// Runs the container checks and prints one line for each.
pub fn check(options: CheckOptions) -> ExitCode {
    let podman = match Podman::find() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let env = check::Env {
        podman,
        image: options.image,
        scratch: std::env::temp_dir(),
        disk_slot: options.disk_slot,
    };
    let mut failed = 0;
    for (name, _) in check::CHECKS {
        if options.only.as_deref().is_some_and(|only| only != *name) {
            continue;
        }
        let status = check::run_one(&env, name);
        if matches!(status, Status::Fail(_)) {
            failed += 1;
        }
        println!("{name}: {}", ledger::screen::clean(&status.to_string()));
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        println!("{failed} failed");
        ExitCode::FAILURE
    }
}

pub fn clean() -> ExitCode {
    match Podman::find().and_then(|podman| super::clean(&podman)) {
        Ok(removed) => {
            eprintln!("removed {removed} container(s) of ended runs");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn reads_a_run() {
        let Options::Run(run) = parse(args(&[
            "run",
            "--image",
            "img",
            "--source",
            "/src",
            "--protect",
            "tests",
            "--build",
            "--cpus",
            "2",
            "--",
            "make",
            "--version",
        ]))
        .unwrap() else {
            panic!("not a run");
        };
        assert_eq!(run.argv, ["make", "--version"]);
        assert_eq!(run.kind, Kind::Build);
        assert_eq!(run.config.limits.cpus, 2);
        assert_eq!(run.config.protected, [PathBuf::from("tests")]);
        assert!(run.config.require_snapshot);
        assert_eq!(run.config.uid, 10001);
        assert_eq!(run.config.source, PathBuf::from("/src"));
    }

    #[test]
    fn a_slot_number_picks_its_user_and_source_copy() {
        let run = |number: &str| {
            parse(args(&[
                "run",
                "--image",
                "i",
                "--source",
                "/snap/a",
                "--slot-number",
                number,
                "--",
                "true",
            ]))
        };
        let Ok(Options::Run(two)) = run("2") else {
            panic!("not a run");
        };
        assert_eq!(two.config.uid, 10003);
        assert_eq!(two.config.source, PathBuf::from("/snap/a-u10003"));
        assert!(run("4").is_err());
    }

    #[test]
    fn refuses_bad_runs() {
        for bad in [
            &["run", "--source", "/s", "--", "true"][..],
            &["run", "--image", "i", "--", "true"],
            &["run", "--image", "i", "--source", "/s"],
            &["run", "--image", "i", "--source", "/s", "true"],
            &[
                "run", "--image", "i", "--source", "/s", "--cpus", "0", "--", "true",
            ],
            &["nothing"],
        ] {
            assert!(parse(args(bad)).is_err(), "{bad:?}");
        }
    }
}
