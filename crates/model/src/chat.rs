//! Interactive terminal chat with the model.

use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use rustyline::error::ReadlineError;
use rustyline::{Cmd, Config, DefaultEditor, KeyCode, KeyEvent, Modifiers};

use crate::inference::{Client, Message, Piece, Reply, Request, Role};
use ledger::screen;

pub const EFFORTS: [&str; 4] = ["off", "low", "high", "xhigh"];
/// Silence allowed once a reply has started.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Silence allowed before a reply's first data. With several agents sharing
/// the model, a request may wait for others' replies and prompts first.
pub const FIRST_DATA_TIMEOUT: Duration = Duration::from_secs(15 * 60);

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

pub fn parse_effort(level: &str) -> Result<String, String> {
    if EFFORTS.contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(format!("effort must be one of: {}", EFFORTS.join(", ")))
    }
}

pub fn run(options: &Options) -> Result<(), Box<dyn Error>> {
    if io::stdin().is_terminal() {
        interact(&mut Chat::start(options)?)
    } else {
        let input = io::read_to_string(io::stdin())?;
        let prompt = piped_prompt(&input)?;
        Chat::start(options)?.ask(prompt)
    }
}

/// Piped input is one prompt, however many lines it has.
fn piped_prompt(input: &str) -> Result<&str, &'static str> {
    match input.trim() {
        "" => Err("no prompt on standard input"),
        prompt => Ok(prompt),
    }
}

/// Reads prompts with a line editor, which keeps a multi-line paste together.
fn interact(chat: &mut Chat) -> Result<(), Box<dyn Error>> {
    eprintln!(
        "{} at {} (effort: {})",
        chat.model, chat.options.url, chat.effort
    );
    eprintln!(
        "/reset clears the conversation, /effort LEVEL changes effort, /quit or Ctrl-D exits"
    );
    eprintln!("Enter sends, Alt-Enter adds a line");

    let mut editor = DefaultEditor::with_config(Config::builder().bracketed_paste(true).build())?;
    editor.bind_sequence(KeyEvent(KeyCode::Enter, Modifiers::ALT), Cmd::Newline);
    loop {
        eprintln!();
        let input = match editor.readline("> ") {
            Ok(input) => input,
            Err(ReadlineError::Interrupted) => continue,
            Err(ReadlineError::Eof) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        editor.add_history_entry(&input)?;
        match Input::parse(&input) {
            Input::Empty => {}
            Input::Quit => return Ok(()),
            Input::Reset => {
                chat.history = opening(chat.options);
                eprintln!("conversation cleared");
            }
            Input::Effort(level) => match parse_effort(level) {
                Ok(level) => {
                    chat.effort = level;
                    eprintln!("effort: {}", chat.effort);
                }
                Err(e) => eprintln!("{e}"),
            },
            Input::Unknown(command) => eprintln!("unknown command: {command}"),
            Input::Prompt(prompt) => {
                if let Err(e) = chat.ask(prompt) {
                    eprintln!("\nerror: {e}");
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Input<'a> {
    Empty,
    Quit,
    Reset,
    Effort(&'a str),
    Unknown(&'a str),
    Prompt(&'a str),
}

impl<'a> Input<'a> {
    fn parse(text: &'a str) -> Self {
        let text = text.trim();
        // Pasted code can start with a slash (a comment, say), so only a
        // single line counts as a command.
        if text.contains('\n') {
            return Self::Prompt(text);
        }
        match text {
            "" => Self::Empty,
            "/quit" | "/exit" => Self::Quit,
            "/reset" => Self::Reset,
            _ => match text.strip_prefix("/effort ") {
                Some(level) => Self::Effort(level.trim()),
                None if text.starts_with('/') => Self::Unknown(text),
                None => Self::Prompt(text),
            },
        }
    }
}

struct Chat<'a> {
    client: Client,
    model: String,
    effort: String,
    history: Vec<Message>,
    options: &'a Options,
}

impl<'a> Chat<'a> {
    fn start(options: &'a Options) -> Result<Self, Box<dyn Error>> {
        let client = Client::new(&options.url, FIRST_DATA_TIMEOUT, IDLE_TIMEOUT);
        let model = client.model(options.model.as_deref())?.id;
        Ok(Self {
            client,
            model,
            effort: options.effort.clone(),
            history: opening(options),
            options,
        })
    }

    fn ask(&mut self, prompt: &str) -> Result<(), Box<dyn Error>> {
        self.history.push(Message::new(Role::User, prompt));
        let show = self.options.show_reasoning;
        match turn(&self.client, &self.model, &self.history, &self.effort, show) {
            Ok(reply) => {
                self.history.push(Message {
                    reasoning: reply.reasoning,
                    ..Message::new(Role::Assistant, reply.content)
                });
                Ok(())
            }
            Err(e) => {
                // Drop the unanswered prompt so it can be sent again.
                self.history.pop();
                Err(e)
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
    let request = Request {
        model,
        messages: history,
        effort,
        tools: None,
        sampling: None,
        deadline: None,
    };
    let result = client.chat(&request, |piece| {
        first_piece.get_or_insert_with(|| start.elapsed());
        match piece {
            Piece::Reasoning(text) => {
                if show_reasoning {
                    eprint!("{dim}{}{plain}", screen::clean(text));
                    in_reasoning = true;
                }
            }
            Piece::Content(text) => {
                if in_reasoning {
                    eprintln!("\n");
                    in_reasoning = false;
                }
                print!("{}", screen::clean(text));
                // A closed stdout surfaces on the next print; nothing to do here.
                let _ = io::stdout().flush();
            }
        }
    });
    // Ends a reasoning line that no answer followed, such as at a length limit.
    if in_reasoning {
        eprintln!();
    }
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

    #[test]
    fn a_multi_line_paste_is_one_prompt() {
        let text = "Solve this:\n\n// code\nint x;";
        assert_eq!(Input::parse(text), Input::Prompt(text));
        assert_eq!(Input::parse("/reset\nx"), Input::Prompt("/reset\nx"));
    }

    #[test]
    fn empty_piped_input_is_rejected() {
        assert_eq!(piped_prompt(" a\nb \n"), Ok("a\nb"));
        assert!(piped_prompt(" \n\t").is_err());
    }

    #[test]
    fn recognizes_commands() {
        assert_eq!(Input::parse(" /reset "), Input::Reset);
        assert_eq!(Input::parse("/effort low"), Input::Effort("low"));
        assert_eq!(Input::parse("/nope"), Input::Unknown("/nope"));
        assert_eq!(Input::parse("  "), Input::Empty);
    }
}
