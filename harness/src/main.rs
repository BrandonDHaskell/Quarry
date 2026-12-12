mod chat;
mod inference;

use std::process::ExitCode;

const USAGE: &str = "\
usage: harness chat [options]

options:
  --url URL         model server (default: $QUARRY_BASE_URL or http://127.0.0.1:8000/v1)
  --model ID        model to use (default: the first one the server lists)
  --effort LEVEL    reasoning effort: off, low, high, or xhigh (default: high)
  --system TEXT     system prompt
  --hide-reasoning  do not print the model's reasoning";

fn main() -> ExitCode {
    let mut args =   std::env::args( ).skip(1);
    let result = match args.next().as_deref() {
        Some("chat") => chat::Options::parse(args).and_then(|options| match options {
            Some(options) => chat::run(&options).map_err(|e| e.to_string()),
            None => {
                println!("{USAGE}");
                Ok(())
            }
        }),
        Some("-h" | "--help") => {
            println!("{USAGE}");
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
