//! Interactive terminal chat with the model.

use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::time::Instant;

use crate::inference::{Client, Message, Piece, Reply, Role};

const EFFORTS: [&str; 4] = ["off", "low", "high", "xhigh"];

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    url: String,
    model: Option<String>,
    effort: String,
    system: Option<String>,
    show_reasoning: bool,
}

impl Options {
    /// Returns `None` when help was requested.
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Self>, String> {
        let mut options = Self {
            url: std::env::var("QUARRY_BASE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_owned()),
            model: None,
            effort: "high".to_owned(),
            system: None,
            show_reasoning: true,
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--url" => options.url = value()?,
                "--model" => options.model = Some(value()?),
                "--effort" => options.effort = parse_effort(&value()?)?,
                "--system" => options.system = Some(value()?),
                "--hide-reasoning" => options.show_reasoning = false,
                "-h" | "--help" => return Ok(None),
                _ => return Err(format!("unknown option: {arg}")),
            }
        }
        Ok(Some(options))
    }
}

fn parse_effort(level: &str) -> Result<String, String> {
    if EFFORTS.contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(format!("effort must be one of: {}", EFFORTS.join(", ")))
    }
}

pub fn run(options: &Options) -> Result<(), Box<dyn Error>> {
    let client = Client::new(&options.url);
    let model = match &options.model {
        Some(model) => model.clone(),
        None => client.first_model()?,
    };
    let mut effort = options.effort.clone();
    let mut history = opening(options);
    eprintln!("{model} at {} (effort: {effort})", options.url);
    eprintln!(
        "/reset clears the conversation, /effort LEVEL changes effort, /quit or Ctrl-D exits"
    );

    let interactive = io::stdin().is_terminal();
    let mut line = String::new();
    loop {
        if interactive {
            eprint!("\n> ");
        }
        line.clear();
        if io::stdin().read_line(&mut line)? == 0 {
            return Ok(());
        }
        match line.trim() {
            "" => {}
            "/quit" | "/exit" => return Ok(()),
            "/reset" => {
                history = opening(options);
                eprintln!("conversation cleared");
            }
            command if command.starts_with('/') => {
                match command
                    .strip_prefix("/effort ")
                    .map(str::trim)
                    .map(parse_effort)
                {
                    Some(Ok(level)) => {
                        effort = level;
                        eprintln!("effort: {effort}");
                    }
                    Some(Err(e)) => eprintln!("{e}"),
                    None => eprintln!("unknown command: {command}"),
                }
            }
            prompt => {
                history.push(Message::new(Role::User, prompt));
                match turn(&client, &model, &history, &effort, options.show_reasoning) {
                    Ok(reply) => history.push(Message {
                        role: Role::Assistant,
                        content: reply.content,
                        reasoning: reply.reasoning,
                    }),
                    Err(e) => {
                        // Drop the unanswered prompt so it can be sent again.
                        history.pop();
                        if !interactive {
                            return Err(e);
                        }
                        eprintln!("\nerror: {e}");
                    }
                }
            }
        }
    }
}

fn opening(options: &Options) -> Vec<Message> {
    let system = options.system.iter();
    system.map(|s| Message::new(Role::System, s)).collect()
}

/// Prints one reply as it streams: reasoning on stderr, the answer on stdout.
fn turn(
    client: &Client,
    model: &str,
    history: &[Message],
    effort: &str,
    show_reasoning: bool,
) -> Result<Reply, Box<dyn Error>> {
    let (dim, plain) = if io::stderr().is_terminal() {
        ("\x1b[2m", "\x1b[0m")
    } else {
        ("", "")
    };
    let start = Instant::now();
    let mut first_piece = None;
    let mut in_reasoning = false;
    let result = client.chat(model, history, effort, |piece| {
        first_piece.get_or_insert_with(|| start.elapsed());
        match piece {
            Piece::Reasoning(text) => {
                if show_reasoning {
                    eprint!("{dim}{text}{plain}");
                    in_reasoning = true;
                }
            }
            Piece::Content(text) => {
                if in_reasoning {
                    eprintln!("\n");
                    in_reasoning = false;
                }
                print!("{text}");
                // A closed stdout surfaces on the next print; nothing to do here.
                let _ = io::stdout().flush();
            }
        }
    });
    println!();
    let reply = result?;

    if let Some(usage) = reply.usage {
        let first = first_piece.unwrap_or_default();
        let seconds = (start.elapsed() - first).as_secs_f64();
        eprintln!(
            "{dim}[{} prompt + {} completion tokens, first token {:.2}s, {:.0} tokens/s]{plain}",
            usage.prompt_tokens,
            usage.completion_tokens,
            first.as_secs_f64(),
            usage.completion_tokens as f64 / seconds.max(0.001),
        );
    }
    if let Some(reason) = reply.finish_reason.as_deref().filter(|r| *r != "stop") {
        eprintln!("{dim}[stopped early: {reason}]{plain}");
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        Options::parse(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn parses_options() {
        let options = parse(&[
            "--url",
            "http://x/v1",
            "--effort",
            "low",
            "--hide-reasoning",
        ]);
        let options = options.unwrap().unwrap();
        assert_eq!(options.url, "http://x/v1");
        assert_eq!(options.effort, "low");
        assert!(!options.show_reasoning);
    }

    #[test]
    fn rejects_bad_options() {
        assert!(parse(&["--effort", "max"]).is_err());
        assert!(parse(&["--model"]).is_err());
        assert!(parse(&["--nope"]).is_err());
    }
}
