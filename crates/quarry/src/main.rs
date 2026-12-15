//! Quarry's command line. It only reads the arguments and hands each
//! command to the part that does the work; `docs/components.md` lists them.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use foreman::{queue, task_cli};
use ledger::screen;
use mason::agent;
use model::chat;

const USAGE: &str = "\
usage: quarry chat [options]
       quarry agent --root DIR [options] \"QUESTION\"
       quarry sandbox run|check [options]
       quarry task run --task FILE [options]
       quarry task recheck --task FILE --diff FILE [options]
       quarry task admit --draft FILE --repo DIR --fix COMMIT --source DIR --out DIR
       quarry queue run --intake DIR --slots DIR [options]
       quarry queue results --status DIR

chat options:
  --url URL         model server (default: $QUARRY_BASE_URL or http://127.0.0.1:8000/v1)
  --model ID        model to use (default: the first one the server lists)
  --effort LEVEL    reasoning effort: off, low, high, or xhigh (default: high)
  --system TEXT     system prompt
  --hide-reasoning  do not print the model's reasoning

agent options (also --url, --model and --effort):
  --root DIR          the folder Qwen may read; not / or the home folder
  --seed N            sampling seed (default: a new one, recorded in the log)
  --max-requests N    requests to the model per run (default: 40)
  --max-tokens N      prompt and reply tokens per run (default: 500000)
  --max-minutes N     time per run (default: 15)
  --reply-tokens N    length of one reply, including reasoning (default: 16384)

The agent prints one line per tool call to stderr and the answer to stdout,
and logs every event to $XDG_STATE_HOME/quarry/runs (default ~/.local/state).
It exits with 0 only when Qwen finished with an answer.";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("chat") => chat::Options::parse(args).and_then(|options| match options {
            Some(options) => chat::run(&options).map_err(|e| e.to_string()),
            None => {
                println!("{USAGE}");
                Ok(())
            }
        }),
        Some("agent") => match agent::parse(args) {
            Ok(Some(settings)) => return run_agent(&settings),
            Ok(None) => {
                println!("{USAGE}");
                Ok(())
            }
            Err(e) => Err(e),
        },
        Some("sandbox") => match pit::cli::parse(args) {
            Ok(pit::cli::Options::Run(options)) => return pit::cli::run(options),
            Ok(pit::cli::Options::Check(options)) => return pit::cli::check(options),
            Ok(pit::cli::Options::Clean) => return pit::cli::clean(),
            Ok(pit::cli::Options::Help) => {
                println!("{}", pit::cli::USAGE);
                Ok(())
            }
            Err(e) => Err(e),
        },
        Some("queue") => match queue::cli::parse(args) {
            Ok(Some(command)) => return queue::cli::main(&command),
            Ok(None) => {
                println!("{}", queue::cli::USAGE);
                Ok(())
            }
            Err(e) => Err(e),
        },
        Some("task") => match task_cli::parse(args) {
            Ok(Some(command)) => return task_cli::main(&command),
            Ok(None) => {
                println!("{}", task_cli::USAGE);
                Ok(())
            }
            Err(e) => Err(e),
        },
        Some("-h" | "--help") => {
            println!(
                "{USAGE}\n\n{}\n\n{}\n\n{}",
                pit::cli::USAGE,
                task_cli::USAGE,
                queue::cli::USAGE
            );
            Ok(())
        }
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run_agent(settings: &agent::Settings) -> ExitCode {
    let outcome = match agent::run(settings, &mut std::io::stderr()) {
        Ok(outcome) => outcome,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("log: {}", outcome.log.display());
    match (&outcome.stop, &outcome.answer) {
        (agent::StopReason::Finished, Some(answer)) => {
            println!("{}", screen::clean(answer));
            ExitCode::SUCCESS
        }
        (stop, _) => {
            eprintln!(
                "stopped without an answer: {}",
                screen::clean(&format!("{stop:?}"))
            );
            ExitCode::FAILURE
        }
    }
}
