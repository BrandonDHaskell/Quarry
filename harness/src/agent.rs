//! `harness agent`: Qwen answers one question by reading one folder.

use std::io::Write;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::{Value, json};

use crate::events::{EventLog, Tokens};
use crate::inference::{self, Client, Message, Reply, Request, Role, Sampling};
use crate::screen;
use crate::tools::{self, Call, SearchMode, Tools};

/// The instructions to Qwen. They live in a file so they can be read and
/// changed as text; the log records the full text of each run's copy.
pub const INSTRUCTIONS: &str = include_str!("../prompts/agent.md");
pub const HARNESS_COMMIT: &str = env!("QUARRY_HARNESS_COMMIT");

const NO_TOOL_REMINDER: &str = "No tool call. Call a tool or `finish`.";
/// Replies in a row with no tool call before the run stops as `gave_up`.
const MAX_NO_ACTION: u32 = 3;
const MAX_ATTEMPTS: u32 = 3;
/// A rough upper bound on tokens per byte of new text, for the context check.
const BYTES_PER_TOKEN: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub max_requests: u32,
    pub max_tokens: u64,
    #[serde(serialize_with = "seconds")]
    pub max_time: Duration,
    pub reply_tokens: u32,
    #[serde(serialize_with = "seconds")]
    pub idle_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_requests: 40,
            max_tokens: 500_000,
            max_time: Duration::from_secs(15 * 60),
            reply_tokens: 16_384,
            idle_timeout: crate::chat::IDLE_TIMEOUT,
        }
    }
}

fn seconds<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(d.as_secs_f64())
}

pub struct Settings {
    pub question: String,
    pub root: tools::Root,
    pub url: String,
    pub model: Option<String>,
    pub effort: String,
    pub seed: u64,
    pub limits: Limits,
    pub tool_limits: tools::Limits,
    pub ripgrep: PathBuf,
    pub log_dir: PathBuf,
    /// The first retry waits this long, the second twice as long.
    pub retry_delay: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Budget {
    Steps,
    Tokens,
    WallClock,
    /// The next request might not fit in the model's context.
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    Finished,
    GaveUp,
    BudgetExhausted(Budget),
    HarnessError(String),
}

impl StopReason {
    fn fields(&self) -> Value {
        match self {
            Self::Finished => json!({"stop_reason": "finished"}),
            Self::GaveUp => json!({"stop_reason": "gave_up"}),
            Self::BudgetExhausted(budget) => {
                json!({"stop_reason": "budget_exhausted", "budget": budget})
            }
            Self::HarnessError(error) => json!({"stop_reason": "harness_error", "error": error}),
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub stop: StopReason,
    pub answer: Option<String>,
    pub log: PathBuf,
}

/// Runs one question to its end, printing one line per tool call to
/// `progress`.
///
/// # Errors
///
/// Fails only if the log can't be created or written; every other problem
/// ends the run with a stop reason in the log.
pub fn run(settings: &Settings, progress: &mut dyn Write) -> Result<Outcome, String> {
    let run_id = crate::events::run_id(SystemTime::now(), std::process::id());
    let log = EventLog::create(&settings.log_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", settings.log_dir.display()))?;
    let mut run = Run {
        settings,
        client: Client::new(&settings.url, settings.limits.idle_timeout),
        tools: Tools::new(
            settings.root.clone(),
            settings.ripgrep.clone(),
            settings.tool_limits,
        ),
        log,
        progress,
        deadline: Instant::now() + settings.limits.max_time,
        step: 0,
        tokens: Tokens::default(),
        messages: Vec::new(),
        sent: 0,
        last_usage: None,
    };
    let (stop, answer) = run.go()?;
    let mut fields = stop.fields();
    if let Some(answer) = &answer {
        fields["answer"] = json!(answer);
    }
    run.event("stop", fields)?;
    Ok(Outcome {
        stop,
        answer,
        log: run.log.path().to_path_buf(),
    })
}

struct Run<'a> {
    settings: &'a Settings,
    client: Client,
    tools: Tools,
    log: EventLog,
    progress: &'a mut dyn Write,
    deadline: Instant,
    step: u64,
    tokens: Tokens,
    messages: Vec<Message>,
    /// How many messages earlier requests already logged.
    sent: usize,
    last_usage: Option<inference::Usage>,
}

/// Why the loop ended, and the answer if Qwen finished.
type End = (StopReason, Option<String>);

impl Run<'_> {
    fn event(&mut self, event: &str, fields: Value) -> Result<(), String> {
        self.log
            .write(self.step, event, self.tokens, fields)
            .map_err(|e| format!("cannot write the log {}: {e}", self.log.path().display()))
    }

    fn sampling(&self) -> Sampling {
        // Qwen4's recommended settings for thinking mode.
        Sampling {
            temperature: 1.0,
            top_p: 0.95,
            top_k: 20,
            min_p: 0.0,
            seed: self.settings.seed,
            max_tokens: self.settings.limits.reply_tokens,
        }
    }

    fn go(&mut self) -> Result<End, String> {
        let s = self.settings;
        let tool_definitions = tools::definitions();
        self.event(
            "settings",
            json!({
                "question": s.question,
                "root": s.root.path(),
                "url": s.url,
                "requested_model": s.model,
                "effort": s.effort,
                "sampling": self.sampling(),
                "limits": s.limits,
                "tool_limits": {
                    "view_lines": s.tool_limits.view_lines,
                    "view_bytes": s.tool_limits.view_bytes,
                    "search_results": s.tool_limits.search_results,
                    "search_bytes": s.tool_limits.search_bytes,
                    "search_seconds": s.tool_limits.search_time.as_secs_f64(),
                },
                "ripgrep": s.ripgrep,
                "harness_commit": HARNESS_COMMIT,
                "instructions": INSTRUCTIONS,
                "tools": tool_definitions,
            }),
        )?;

        let model = match self.with_retries(|client| client.model(s.model.as_deref()))? {
            Ok(model) => model,
            Err(e) => return Ok(self.failed(&e)),
        };
        self.event(
            "model",
            json!({"model": model.id, "max_model_len": model.max_model_len}),
        )?;

        self.messages.push(Message::new(Role::System, INSTRUCTIONS));
        self.messages
            .push(Message::new(Role::User, s.question.as_str()));
        let mut no_action = 0;
        loop {
            if let Some(end) = self.check_budgets(model.max_model_len)? {
                return Ok(end);
            }
            self.step += 1;
            let reply = match self.request(&model.id, &tool_definitions)? {
                Ok(reply) => reply,
                Err(e) => return Ok(self.failed(&e)),
            };
            let Some(usage) = reply.usage else {
                return Ok((
                    StopReason::HarnessError("the server reported no token counts".to_owned()),
                    None,
                ));
            };
            self.tokens.prompt = self.tokens.prompt.saturating_add(usage.prompt_tokens);
            self.tokens.completion = self
                .tokens
                .completion
                .saturating_add(usage.completion_tokens);
            self.last_usage = Some(usage);
            self.event(
                "response",
                json!({
                    "finish_reason": reply.finish_reason,
                    "reasoning": reply.reasoning,
                    "content": reply.content,
                    "tool_calls": reply.tool_calls,
                    "usage": usage,
                }),
            )?;
            let cut_off = reply.finish_reason.as_deref() == Some("length");
            let calls = reply.tool_calls.clone();
            self.messages.push(Message {
                reasoning: reply.reasoning,
                tool_calls: reply.tool_calls,
                ..Message::new(Role::Assistant, reply.content)
            });

            if calls.is_empty() {
                if cut_off {
                    // Not drift: the reply ran out of room, possibly partway
                    // through a call the server then dropped.
                    let note = format!(
                        "Your reply was cut off at the {}-token limit before it made a tool call. \
                         Reason more briefly, then call a tool or `finish`.",
                        s.limits.reply_tokens
                    );
                    self.event("cut_off_reminder", json!({"text": note}))?;
                    self.messages.push(Message::new(Role::User, note));
                    continue;
                }
                no_action += 1;
                self.event("no_action_response", json!({"in_a_row": no_action}))?;
                if no_action >= MAX_NO_ACTION {
                    return Ok((StopReason::GaveUp, None));
                }
                self.event("no_action_reminder", json!({"text": NO_TOOL_REMINDER}))?;
                self.messages
                    .push(Message::new(Role::User, NO_TOOL_REMINDER));
                continue;
            }
            no_action = 0;
            for call in &calls {
                if let Some(answer) = self.tool_call(call)? {
                    return Ok((StopReason::Finished, Some(answer)));
                }
            }
        }
    }

    /// Checks the limits before the next request.
    fn check_budgets(&mut self, max_model_len: Option<u64>) -> Result<Option<End>, String> {
        let limits = &self.settings.limits;
        let budget = |b| Ok(Some((StopReason::BudgetExhausted(b), None)));
        if self.step >= u64::from(limits.max_requests) {
            return budget(Budget::Steps);
        }
        if Instant::now() >= self.deadline {
            return budget(Budget::WallClock);
        }
        let new_bytes: usize = self.messages[self.sent..]
            .iter()
            .map(|m| serde_json::to_vec(m).map_or(0, |v| v.len()))
            .sum();
        let earlier = self
            .last_usage
            .map_or(0, |u| u.prompt_tokens.saturating_add(u.completion_tokens));
        let prompt = earlier.saturating_add(new_bytes as u64 / BYTES_PER_TOKEN);
        if self.tokens.total().saturating_add(prompt) > limits.max_tokens {
            return budget(Budget::Tokens);
        }
        if let Some(max) = max_model_len
            && prompt.saturating_add(u64::from(limits.reply_tokens)) > max
        {
            self.event(
                "context_check",
                json!({"estimated_prompt_tokens": prompt, "max_model_len": max}),
            )?;
            return budget(Budget::Context);
        }
        Ok(None)
    }

    fn request(
        &mut self,
        model: &str,
        tools: &Value,
    ) -> Result<Result<Reply, inference::Error>, String> {
        let new: Vec<&Message> = self.messages[self.sent..].iter().collect();
        self.event(
            "request",
            json!({
                "model": model,
                "effort": self.settings.effort,
                "new_messages": new,
            }),
        )?;
        self.sent = self.messages.len();
        let messages = self.messages.clone();
        let sampling = self.sampling();
        let effort = self.settings.effort.clone();
        let deadline = self.deadline;
        self.with_retries(|client| {
            client.chat(
                &Request {
                    model,
                    messages: &messages,
                    effort: &effort,
                    tools: Some(tools),
                    sampling: Some(sampling),
                    deadline: Some(deadline),
                },
                |_| {},
            )
        })
    }

    /// Retries failures that happened before any reply arrived.
    fn with_retries<T>(
        &mut self,
        mut attempt: impl FnMut(&Client) -> Result<T, inference::Error>,
    ) -> Result<Result<T, inference::Error>, String> {
        let mut delay = self.settings.retry_delay;
        for number in 1.. {
            match attempt(&self.client) {
                Err(e) if e.is_retryable() && number < MAX_ATTEMPTS => {
                    if Instant::now() + delay >= self.deadline {
                        return Ok(Err(e));
                    }
                    self.event(
                        "retry",
                        json!({
                            "attempt": number,
                            "error": e.to_string(),
                            "delay_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        }),
                    )?;
                    thread::sleep(delay);
                    delay *= 2;
                }
                result => return Ok(result),
            }
        }
        unreachable!("the loop returns by the last attempt")
    }

    /// The stop reason for a failed request.
    fn failed(&self, error: &inference::Error) -> End {
        if Instant::now() >= self.deadline {
            (StopReason::BudgetExhausted(Budget::WallClock), None)
        } else {
            (StopReason::HarnessError(error.to_string()), None)
        }
    }

    /// Runs one tool call. Returns the answer if it was `finish`.
    fn tool_call(&mut self, call: &inference::ToolCall) -> Result<Option<String>, String> {
        let name = call.function.name.as_str();
        self.event(
            "tool_call",
            json!({"id": call.id, "name": name, "arguments": call.function.arguments}),
        )?;
        let parsed = Call::parse(name, &call.function.arguments);
        let result = match &parsed {
            Err(message) => Err(message.clone()),
            Ok(Call::Finish { answer }) => return Ok(Some(answer.clone())),
            Ok(Call::ViewFile {
                path,
                start_line,
                end_line,
            }) => self.tools.view_file(path, *start_line, *end_line),
            Ok(Call::Search {
                mode,
                pattern,
                path,
            }) => self.tools.search(*mode, pattern, path.as_deref()),
        };
        self.show(name, parsed.as_ref().ok(), result.is_ok());
        let (ok, text) = match result {
            Ok(text) => (true, text),
            Err(message) => (false, format!("error: {message}")),
        };
        self.event(
            "tool_result",
            json!({"id": call.id, "ok": ok, "text": text}),
        )?;
        self.messages.push(Message::tool_result(&call.id, text));
        Ok(None)
    }

    fn show(&mut self, name: &str, call: Option<&Call>, ok: bool) {
        let detail = match call {
            Some(Call::ViewFile {
                path,
                start_line,
                end_line,
            }) => match (start_line, end_line) {
                (None, None) => path.clone(),
                (start, end) => format!(
                    "{path} {}-{}",
                    start.unwrap_or(1),
                    end.map_or_else(|| "end".to_owned(), |e| e.to_string())
                ),
            },
            Some(Call::Search {
                mode,
                pattern,
                path,
            }) => {
                let mode = match mode {
                    SearchMode::Text => "text",
                    SearchMode::Files => "files",
                };
                let within = path
                    .as_deref()
                    .map(|p| format!(" in {p}"))
                    .unwrap_or_default();
                format!("{mode} {pattern:?}{within}")
            }
            Some(Call::Finish { .. }) | None => String::new(),
        };
        let status = if ok { "" } else { "  (error)" };
        let line = screen::one_line(&format!("{name} {detail}"), 160);
        // Progress lines are a courtesy; the log is the record.
        let _ = writeln!(self.progress, "  {line}{status}");
    }
}

/// Reads `harness agent` options. Returns `None` when help was requested.
///
/// # Errors
///
/// Returns a message for a bad option, a missing question, an unsafe root
/// or a missing ripgrep.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Settings>, String> {
    let mut root = None;
    let mut question = None;
    let mut url =
        std::env::var("QUARRY_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_owned());
    let mut model = None;
    let mut effort = "high".to_owned();
    let mut seed = None;
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--root" => root = Some(PathBuf::from(value()?)),
            "--url" => url = value()?,
            "--model" => model = Some(value()?),
            "--effort" => effort = crate::chat::parse_effort(&value()?)?,
            "--seed" => seed = Some(number(&arg, &value()?)?),
            "--max-requests" => limits.max_requests = number(&arg, &value()?)?,
            "--max-tokens" => limits.max_tokens = number(&arg, &value()?)?,
            "--max-minutes" => {
                limits.max_time =
                    Duration::from_secs(number::<u64>(&arg, &value()?)?.saturating_mul(60));
            }
            "--reply-tokens" => limits.reply_tokens = number(&arg, &value()?)?,
            "-h" | "--help" => return Ok(None),
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ if question.is_none() => question = Some(arg),
            _ => return Err("give the question as one argument, in quotes".to_owned()),
        }
    }
    let root = root.ok_or("--root DIR is required")?;
    let question = question
        .filter(|q| !q.trim().is_empty())
        .ok_or("a question is required")?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let root = tools::Root::new(&root, home.as_deref())?;
    let ripgrep = tools::find_program("rg", std::env::var_os("PATH").as_deref())
        .ok_or("ripgrep (rg) is not installed or not on PATH")?;
    let log_dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local/state")))
        .ok_or("cannot find a folder for logs: set HOME or XDG_STATE_HOME")?
        .join("quarry/runs");
    Ok(Some(Settings {
        question,
        root,
        url,
        model,
        effort,
        seed: seed.unwrap_or_else(default_seed),
        limits,
        tool_limits: tools::Limits::default(),
        ripgrep,
        log_dir,
        retry_delay: Duration::from_secs(1),
    }))
}

fn number<T: std::str::FromStr>(option: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{option} needs a whole number, not {text:?}"))
}

/// A seed that differs between runs; it is recorded, so any run can be
/// repeated with `--seed`.
fn default_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (u64::from(nanos) << 20) ^ u64::from(std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeServer, Scratch, Scripted, call, content, end, ripgrep};

    struct Setup {
        _scratch: Scratch,
        server: FakeServer,
        settings: Settings,
    }

    fn setup(script: Vec<Scripted>, max_model_len: u64) -> Setup {
        let scratch = Scratch::new();
        scratch.write("code/src/main.cpp", "int main() {\n  return 0;\n}\n");
        let server = FakeServer::start(script, max_model_len);
        let settings = Settings {
            question: "What does main return?".to_owned(),
            root: tools::Root::new(&scratch.path().join("code"), None).unwrap(),
            url: server.url.clone(),
            model: None,
            effort: "high".to_owned(),
            seed: 7,
            limits: Limits {
                idle_timeout: Duration::from_secs(5),
                ..Limits::default()
            },
            tool_limits: tools::Limits::default(),
            ripgrep: ripgrep(),
            log_dir: scratch.path().join("runs"),
            retry_delay: Duration::from_millis(10),
        };
        Setup {
            _scratch: scratch,
            server,
            settings,
        }
    }

    fn reply(chunks: impl IntoIterator<Item = Value>, reason: &str) -> Scripted {
        let mut all: Vec<Value> = chunks.into_iter().collect();
        all.extend(end(reason, 100, 10));
        Scripted::Stream(all)
    }

    fn finish(answer: &str) -> Scripted {
        reply(
            [call(0, "finish", &json!({"answer": answer}))],
            "tool_calls",
        )
    }

    fn go(setup: &Setup) -> (Outcome, Vec<Value>, String) {
        let mut progress = Vec::new();
        let outcome = run(&setup.settings, &mut progress).unwrap();
        let log = std::fs::read_to_string(&outcome.log).unwrap();
        let events = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (outcome, events, String::from_utf8(progress).unwrap())
    }

    fn names(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn reads_a_file_then_finishes() {
        let s = setup(
            vec![
                reply(
                    [
                        json!({"choices": [{"delta": {"reasoning": "look"}}]}),
                        call(0, "view_file", &json!({"path": "src/main.cpp"})),
                    ],
                    "tool_calls",
                ),
                finish("It returns 0 (src/main.cpp:2)."),
            ],
            100_000,
        );
        let (outcome, events, progress) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        assert_eq!(
            outcome.answer.as_deref(),
            Some("It returns 0 (src/main.cpp:2).")
        );
        assert_eq!(
            names(&events),
            [
                "settings",
                "model",
                "request",
                "response",
                "tool_call",
                "tool_result",
                "request",
                "response",
                "tool_call",
                "stop"
            ]
        );
        assert_eq!(events[9]["stop_reason"], "finished");
        assert_eq!(events[9]["tokens"]["prompt"], 200);
        assert!(progress.contains("view_file src/main.cpp"));

        let requests = s.server.requests();
        assert_eq!(requests[0]["seed"], 7);
        assert_eq!(requests[0]["max_tokens"], 16_384);
        assert_eq!(requests[0]["tools"].as_array().unwrap().len(), 3);
        let second = requests[1]["messages"].as_array().unwrap();
        assert_eq!(second[2]["reasoning"], "look");
        assert_eq!(second[2]["tool_calls"][0]["function"]["name"], "view_file");
        assert_eq!(second[3]["role"], "tool");
        assert_eq!(second[3]["tool_call_id"], "call-0");
        assert!(
            second[3]["content"]
                .as_str()
                .unwrap()
                .contains("2\t  return 0;")
        );
    }

    #[test]
    fn runs_several_calls_from_one_reply_and_reports_bad_ones() {
        let s = setup(
            vec![
                reply(
                    [
                        call(0, "search", &json!({"mode": "text", "pattern": "return"})),
                        call(1, "view_file", &json!({"path": "../secret"})),
                        call(2, "shell", &json!({"command": "ls"})),
                        json!({"choices": [{"delta": {"tool_calls": [{
                            "index": 3, "id": "bad", "function": {"name": "search", "arguments": "{\"mode\":"}
                        }]}}]}),
                    ],
                    "tool_calls",
                ),
                finish("done"),
            ],
            100_000,
        );
        let (outcome, _, progress) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        let messages = s.server.requests()[1]["messages"].clone();
        let results: Vec<&str> = messages
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(results.len(), 4);
        assert!(results[0].contains("src/main.cpp:2:"));
        assert!(results[1].starts_with("error: ") && results[1].contains("'.'"));
        assert!(results[2].contains("unknown tool"));
        assert!(results[3].contains("bad arguments"));
        assert_eq!(progress.matches("(error)").count(), 3);
    }

    #[test]
    fn gives_up_after_three_replies_without_a_tool_call() {
        let idle = || reply([content("thinking about it")], "stop");
        let s = setup(vec![idle(), idle(), idle()], 100_000);
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::GaveUp);
        assert_eq!(
            names(&events)
                .iter()
                .filter(|n| **n == "no_action_reminder")
                .count(),
            2
        );
        let last = s.server.requests()[2]["messages"].clone();
        assert_eq!(
            last.as_array().unwrap().last().unwrap()["content"],
            NO_TOOL_REMINDER
        );
    }

    #[test]
    fn a_cut_off_reply_is_not_counted_as_giving_up() {
        let cut = || reply([content("very long reasoning")], "length");
        let s = setup(vec![cut(), cut(), cut(), finish("ok")], 100_000);
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        assert!(names(&events).contains(&"cut_off_reminder"));
        assert!(!names(&events).contains(&"no_action_response"));
        let note = s.server.requests()[1]["messages"][3]["content"].clone();
        assert!(note.as_str().unwrap().contains("cut off"));
    }

    #[test]
    fn stops_at_the_request_limit() {
        let look = || {
            reply(
                [call(0, "search", &json!({"mode": "files", "pattern": "*"}))],
                "tool_calls",
            )
        };
        let mut s = setup(vec![look(), look(), look()], 100_000);
        s.settings.limits.max_requests = 2;
        let (outcome, _, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::BudgetExhausted(Budget::Steps));
        assert_eq!(s.server.requests().len(), 2);
    }

    #[test]
    fn stops_at_the_token_limit() {
        // Each reply reports a 400-token prompt. After two, 800 tokens are
        // used and the next prompt would be over 400 more.
        let look = || {
            let mut chunks = vec![call(0, "search", &json!({"mode": "files", "pattern": "*"}))];
            chunks.extend(end("tool_calls", 400, 0));
            Scripted::Stream(chunks)
        };
        let mut s = setup(vec![look(), look(), look()], 100_000);
        s.settings.limits.max_tokens = 1000;
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::BudgetExhausted(Budget::Tokens));
        assert_eq!(events.last().unwrap()["budget"], "tokens");
        assert_eq!(s.server.requests().len(), 2);
    }

    #[test]
    fn stops_before_a_request_that_would_not_fit() {
        let s = setup(vec![finish("never sent")], 16_000);
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::BudgetExhausted(Budget::Context));
        assert!(names(&events).contains(&"context_check"));
        assert!(s.server.requests().is_empty());
    }

    #[test]
    fn a_silent_server_is_a_harness_error() {
        let mut s = setup(vec![Scripted::Silent], 100_000);
        s.settings.limits.idle_timeout = Duration::from_millis(200);
        let (outcome, events, _) = go(&s);
        assert!(
            matches!(outcome.stop, StopReason::HarnessError(_)),
            "{:?}",
            outcome.stop
        );
        assert_eq!(events.last().unwrap()["event"], "stop");
    }

    #[test]
    fn running_out_of_time_mid_request_is_a_wall_clock_stop() {
        let mut s = setup(vec![Scripted::Silent], 100_000);
        s.settings.limits.max_time = Duration::from_millis(300);
        let (outcome, _, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::BudgetExhausted(Budget::WallClock));
    }

    #[test]
    fn retries_connection_failures_then_gives_up() {
        let s = setup(
            vec![Scripted::Close, Scripted::Close, finish("ok")],
            100_000,
        );
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        assert_eq!(names(&events).iter().filter(|n| **n == "retry").count(), 2);
        // The retried request is identical, seed included.
        let requests = s.server.requests();
        assert_eq!(requests[0], requests[2]);

        let s = setup(
            vec![Scripted::Close, Scripted::Close, Scripted::Close],
            100_000,
        );
        let (outcome, _, _) = go(&s);
        assert!(matches!(outcome.stop, StopReason::HarnessError(e) if e.contains("cannot reach")));
    }

    #[test]
    fn a_reply_cut_mid_stream_is_not_retried() {
        let s = setup(
            vec![Scripted::Cut(vec![content("par")]), finish("unused")],
            100_000,
        );
        let (outcome, _, _) = go(&s);
        assert!(matches!(outcome.stop, StopReason::HarnessError(e) if e.contains("ended before")));
        assert_eq!(s.server.requests().len(), 1);
    }

    #[test]
    fn a_server_error_status_is_a_harness_error() {
        let s = setup(vec![Scripted::Status(400, "context too long")], 100_000);
        let (outcome, _, _) = go(&s);
        assert!(
            matches!(outcome.stop, StopReason::HarnessError(e) if e.contains("context too long"))
        );
    }
}
