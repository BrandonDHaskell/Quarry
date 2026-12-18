//! `quarry task run`, `recheck`, `admit` and `index`: options and the summary
//! printed at the end.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use assay::Verdict;
use task::Task;

use crate::{Settings, admit, index, recheck};
use ledger::screen;

pub const USAGE: &str = "\
task options:
  quarry task run --task FILE [options]
    --out DIR         folder for the log, diff and report
                      (default: $XDG_STATE_HOME/quarry/tasks)
    --slot DIR        folder for the run's lock and writable layer
                      (default: $XDG_STATE_HOME/quarry/slots/N)
    --slot-number N   0 to 3 (default 0): the agent runs as container user
                      10001 + N, on the source copy SOURCE-u<user> when N > 0
    --plain-source    allow a source that isn't a read-only btrfs snapshot
    --export DIR      also copy the log, diff and report to DIR/TASK/RUN,
                      readable by DIR's group
    --replay FILE     scripted replies instead of a model (checks only)
    --run-id ID       the run's ID (default: a new one); letters, digits, -_.
    --stop-file FILE  when FILE appears, ask the agent to stop and report
    --max-minutes N   the agent's time limit, replacing the task's
    --without-symbol  don't give the agent the `symbol` tool, to compare
    --tests-read-only keep the task's test files read-only. By default the
                      agent may change them; its changes are left out of the
                      judged diff and saved apart as RUN.tests.diff
  A run that uses the model refuses to start while graphical.target is
  active or an account other than the harness's own has lingering on.
    --url URL, --model ID, --effort LEVEL, --seed N   as for agent
  Prints one line per tool call, then the stop reason, verdict and report.
  Exits with 0 when the run completed, whatever the verdict.

  quarry task recheck --task FILE --diff FILE [--diff FILE ...] [options]
    reruns only the final check for each diff, each in a fresh container,
    against the task's source (the commit with the accepted change). Takes
    --out, --slot, --slot-number, --plain-source and --export as above, and
    --known-diffs   people wrote the diffs, not Qwen: record the session
                    state but don't refuse to start
    --expect FILE   an answer key: each diff's file name and the verdict it
                    must get; exits with 1 on any other verdict
  Verdicts as for run, plus does_not_apply for a diff that no longer
  applies. Exits with 0 when every diff was rechecked, whatever the verdicts.

  quarry task admit --draft FILE --repo DIR --fix COMMIT --source DIR --out DIR
    makes a task from a past fix, if it's a fair one: a test of the fix
    fails before it and passes after it, every other test passes, and six
    runs of each version agree. It runs the project's own code only.
    --draft FILE    a task file without expected_tests or hidden
    --repo DIR      the project's Git clone, which is only read
    --fix COMMIT    the fix and its tests, as one commit
    --source DIR    the prepared source to check in
    --out DIR       where to make the task's folder, named after its id
    --slot DIR and --plain-source as for run
  Exits with 0 when the fix is accepted, 1 when it's rejected (it says why,
  and makes no folder), and 2 when it couldn't be checked.

  quarry task index --task-dir DIR --module FOLDER --source DIR [options]
    gives an admitted task the `symbol` tool: makes clangd's index of one
    module of the prepared source, and adds it to the task's folder. It runs
    the project's own code only. So far, only for tasks that use gbuild.
    --module FOLDER the module to index, such as svl
    --source DIR, --slot DIR and --plain-source as for admit";

pub enum Command {
    Run(Box<Settings>),
    Recheck(Box<recheck::Settings>),
    Admit(Box<admit::Settings>),
    Index(Box<index::Settings>),
}

/// Reads a `quarry task` command. Returns `None` when help was requested.
///
/// # Errors
///
/// Returns a message for a bad option or task file.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Command>, String> {
    match args.next().as_deref() {
        Some("run") => Ok(parse_run(args)?.map(|s| Command::Run(Box::new(s)))),
        Some("recheck") => Ok(parse_recheck(args)?.map(|s| Command::Recheck(Box::new(s)))),
        Some("admit") => Ok(parse_admit(args)?.map(|s| Command::Admit(Box::new(s)))),
        Some("index") => Ok(parse_index(args)?.map(|s| Command::Index(Box::new(s)))),
        Some("-h" | "--help") | None => Ok(None),
        Some(other) => Err(format!("unknown task command: {other}\n\n{USAGE}")),
    }
}

fn slot_number_arg(text: &str) -> Result<u32, String> {
    let n = text
        .parse()
        .map_err(|_| format!("--slot-number needs 0 to 3, not {text:?}"))?;
    pit::slots::uid(n)?;
    Ok(n)
}

fn parse_recheck(
    mut args: impl Iterator<Item = String>,
) -> Result<Option<recheck::Settings>, String> {
    let mut task = None;
    let mut diffs = Vec::new();
    let mut out = None;
    let mut slot = None;
    let mut slot_number = 0;
    let mut plain = false;
    let mut export = None;
    let mut known = false;
    let mut expect = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--task" => task = Some(PathBuf::from(value()?)),
            "--diff" => diffs.push(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--slot-number" => slot_number = slot_number_arg(&value()?)?,
            "--plain-source" => plain = true,
            "--export" => export = Some(PathBuf::from(value()?)),
            "--known-diffs" => known = true,
            "--expect" => expect = Some(PathBuf::from(value()?)),
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let task = Task::load(&task.ok_or("--task FILE is required")?)?;
    if diffs.is_empty() {
        return Err("at least one --diff FILE is required".to_owned());
    }
    let expect = expect
        .map(|path| {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            assay::answer_key::AnswerKey::parse(&text)
        })
        .transpose()?;
    let state = pit::cli::state_dir()?;
    let sandbox_limits = crate::sandbox_limits(&task.resources);
    Ok(Some(recheck::Settings {
        task,
        diffs,
        slot: slot.unwrap_or_else(|| state.join(format!("slots/{slot_number}"))),
        slot_number,
        out_dir: out.unwrap_or_else(|| state.join("tasks")),
        export,
        require_snapshot: !plain,
        sandbox_limits,
        session: if known {
            crate::session::Policy::RecordOnly
        } else {
            crate::session::Policy::Enforce
        },
        expect,
    }))
}

fn parse_admit(mut args: impl Iterator<Item = String>) -> Result<Option<admit::Settings>, String> {
    let mut draft = None;
    let mut repo = None;
    let mut fix = None;
    let mut source = None;
    let mut out = None;
    let mut slot = None;
    let mut plain = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--draft" => draft = Some(PathBuf::from(value()?)),
            "--repo" => repo = Some(PathBuf::from(value()?)),
            "--fix" => fix = Some(value()?),
            "--source" => source = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--plain-source" => plain = true,
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let draft = draft.ok_or("--draft FILE is required")?;
    let text = std::fs::read_to_string(&draft)
        .map_err(|e| format!("cannot read {}: {e}", draft.display()))?;
    let absolute =
        |path: PathBuf| std::path::absolute(&path).map_err(|e| format!("{}: {e}", path.display()));
    let state = pit::cli::state_dir()?;
    Ok(Some(admit::Settings {
        draft: serde_json::from_str(&text).map_err(|e| format!("{}: {e}", draft.display()))?,
        repo: repo.ok_or("--repo DIR is required")?,
        commit: fix.ok_or("--fix COMMIT is required")?,
        source: absolute(source.ok_or("--source DIR is required")?)?,
        out: absolute(out.ok_or("--out DIR is required")?)?,
        slot: slot.unwrap_or_else(|| state.join("slots/0")),
        log_dir: state.join("tasks"),
        require_snapshot: !plain,
    }))
}

fn parse_index(mut args: impl Iterator<Item = String>) -> Result<Option<index::Settings>, String> {
    let mut folder = None;
    let mut module = None;
    let mut source = None;
    let mut slot = None;
    let mut plain = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--task-dir" => folder = Some(PathBuf::from(value()?)),
            "--module" => module = Some(value()?),
            "--source" => source = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--plain-source" => plain = true,
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let module = module.ok_or("--module FOLDER is required")?;
    let source = source.ok_or("--source DIR is required")?;
    let state = pit::cli::state_dir()?;
    Ok(Some(index::Settings {
        folder: folder.ok_or("--task-dir DIR is required")?,
        module: module.trim_end_matches('/').to_owned(),
        source: std::path::absolute(&source).map_err(|e| format!("{}: {e}", source.display()))?,
        slot: slot.unwrap_or_else(|| state.join("slots/0")),
        log_dir: state.join("tasks"),
        require_snapshot: !plain,
    }))
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<Option<Settings>, String> {
    let mut task = None;
    let mut out = None;
    let mut slot = None;
    let mut slot_number = 0;
    let mut plain = false;
    let mut url =
        std::env::var("QUARRY_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_owned());
    let mut model = None;
    let mut effort = "high".to_owned();
    let mut seed = None;
    let mut export = None;
    let mut replay = None;
    let mut run_id = None;
    let mut stop_file = None;
    let mut max_minutes: Option<u64> = None;
    let mut without_symbol = false;
    let mut tests_read_only = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--task" => task = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--slot" => slot = Some(PathBuf::from(value()?)),
            "--slot-number" => slot_number = slot_number_arg(&value()?)?,
            "--plain-source" => plain = true,
            "--export" => export = Some(PathBuf::from(value()?)),
            "--replay" => replay = Some(model::replay::Replay::load(&PathBuf::from(value()?))?),
            "--run-id" => {
                let id = value()?;
                if id.is_empty()
                    || id.len() > 100
                    || !id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    || id.starts_with(['-', '.'])
                {
                    return Err(format!("bad --run-id: {id:?}"));
                }
                run_id = Some(id);
            }
            "--without-symbol" => without_symbol = true,
            "--tests-read-only" => tests_read_only = true,
            "--stop-file" => stop_file = Some(PathBuf::from(value()?)),
            "--max-minutes" => {
                let text = value()?;
                max_minutes = Some(
                    text.parse()
                        .ok()
                        .filter(|n| (1..=24 * 60).contains(n))
                        .ok_or(format!("--max-minutes needs 1 to 1440, not {text:?}"))?,
                );
            }
            "--url" => url = value()?,
            "--model" => model = Some(value()?),
            "--effort" => effort = model::chat::parse_effort(&value()?)?,
            "--seed" => {
                let text = value()?;
                seed = Some(
                    text.parse()
                        .map_err(|_| format!("--seed needs a whole number, not {text:?}"))?,
                );
            }
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let mut task = Task::load(&task.ok_or("--task FILE is required")?)?;
    if let Some(minutes) = max_minutes {
        task.limits.agent.max_time = Duration::from_secs(minutes * 60);
    }
    if without_symbol {
        task.symbol = None;
    }
    task.tests_writable = !tests_read_only;
    let state = pit::cli::state_dir()?;
    let sandbox_limits = crate::sandbox_limits(&task.resources);
    Ok(Some(Settings {
        task,
        url,
        model,
        effort,
        seed: seed.unwrap_or_else(default_seed),
        slot: slot.unwrap_or_else(|| state.join(format!("slots/{slot_number}"))),
        slot_number,
        out_dir: out.unwrap_or_else(|| state.join("tasks")),
        require_snapshot: !plain,
        tool_limits: mason::tools::Limits::default(),
        sandbox_limits,
        retry_delay: Duration::from_secs(1),
        // Scripted replies are fixed, so only a run that uses Qwen is held
        // to the session rules.
        session: if replay.is_some() {
            crate::session::Policy::RecordOnly
        } else {
            crate::session::Policy::Enforce
        },
        replay,
        export,
        run_id,
        stop_file,
    }))
}

fn default_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (u64::from(nanos) << 20) ^ u64::from(std::process::id())
}

pub fn main(command: &Command) -> ExitCode {
    match command {
        Command::Run(settings) => run(settings),
        Command::Recheck(settings) => run_recheck(settings),
        Command::Admit(settings) => run_admit(settings),
        Command::Index(settings) => run_index(settings),
    }
}

fn run_admit(settings: &admit::Settings) -> ExitCode {
    let outcome = match admit::run(settings, &mut std::io::stderr()) {
        Ok(outcome) => outcome,
        Err(e) => {
            eprintln!("not checked: {}", screen::clean(&e));
            return ExitCode::from(2);
        }
    };
    let code = match &outcome.decision {
        admit::Decision::Accepted { folder, record } => {
            eprintln!("accepted: {}", folder.display());
            for (name, how) in record["fails_first"].as_object().into_iter().flatten() {
                eprintln!(
                    "  {} before the fix: {}",
                    screen::clean(name),
                    screen::clean(how.as_str().unwrap_or_default())
                );
            }
            eprintln!(
                "  {} other tests must keep passing",
                record["expected_tests"]
            );
            ExitCode::SUCCESS
        }
        admit::Decision::Rejected(reasons) => {
            eprintln!("rejected:");
            for reason in reasons {
                eprintln!("  {}", screen::clean(reason));
            }
            ExitCode::FAILURE
        }
    };
    eprintln!("log: {}", outcome.log.display());
    code
}

fn run_index(settings: &index::Settings) -> ExitCode {
    match index::run(settings, &mut std::io::stderr()) {
        Ok(made) => {
            eprintln!(
                "indexed {} files: {} ({} bytes)\nlog: {}",
                made.files,
                made.archive.display(),
                made.bytes,
                made.log.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("no index made: {}", screen::clean(&e));
            ExitCode::FAILURE
        }
    }
}

fn run_recheck(settings: &recheck::Settings) -> ExitCode {
    let results = match recheck::run(settings, &mut std::io::stderr()) {
        Ok(results) => results,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    for r in &results {
        eprintln!(
            "{}: {} (run {}, report {})",
            r.diff.display(),
            recheck::verdict_text(r.verdict),
            r.run,
            r.report.display()
        );
        if let Some(dir) = &r.exported {
            eprintln!("  exported: {}", dir.display());
        }
    }
    let waiting = results
        .iter()
        .filter(|r| r.verdict != Verdict::VerifiedSuccess)
        .count();
    if let Some(key) = &settings.expect {
        let wrong = recheck::grade(settings, &results);
        eprintln!(
            "answer key: {} of {} diff(s) got the expected verdict",
            key.len() - wrong.len(),
            key.len()
        );
        for m in &wrong {
            eprintln!(
                "  {}: expected {}, got {}",
                m.diff,
                recheck::verdict_text(m.expected),
                recheck::verdict_text(m.got)
            );
        }
        // An answer key checks the checker: a wrong verdict is a failure.
        return if wrong.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if waiting > 0 {
        eprintln!(
            "{waiting} diff(s) no longer apply or pass: run their tasks again on the new commit."
        );
    }
    ExitCode::SUCCESS
}

fn run(settings: &Settings) -> ExitCode {
    let outcome = match crate::run(settings, &mut std::io::stderr()) {
        Ok(outcome) => outcome,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let stop = outcome.stop.fields();
    eprintln!("stop: {}", screen::clean(&stop.to_string()));
    eprintln!(
        "verdict: {}",
        serde_json::to_value(outcome.verdict).map_or_else(|_| "?".to_owned(), |v| v.to_string())
    );
    if let Some(diff) = &outcome.diff {
        eprintln!("diff: {}", diff.display());
    }
    eprintln!("report: {}", outcome.report.display());
    eprintln!("log: {}", outcome.log.display());
    if let Some(dir) = &outcome.exported {
        eprintln!("exported: {}", dir.display());
    }
    if outcome.verdict == Verdict::VerifiedSuccess {
        eprintln!("The diff passed the final check. Read it before using it anywhere.");
    }
    ExitCode::SUCCESS
}
