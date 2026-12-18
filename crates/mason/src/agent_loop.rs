//! The agent loop shared by `quarry agent` and `quarry task`: ask the
//! model, run the tools it calls, and repeat until it finishes or a limit
//! stops it. The tools themselves come from a [`Toolbox`].

use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use ledger::events::{EventLog, Tokens};
use ledger::screen;
use model::inference::{self, Client, Message, Reply, Request, Role, Sampling};
pub use model::{Limits, Model, seconds};

pub use ledger::record::BUILD_COMMIT as HARNESS_COMMIT;

pub const NO_TOOL_REMINDER: &str = "No tool call. Call a tool or `finish`.";
/// Qwen sometimes leaves out the tag that opens a call, mostly for tools with
/// no arguments. The server then passes the rest on as text.
pub const BROKEN_CALL_REMINDER: &str = "Your reply held a tool call written as text, so it wasn't \
run. The tag that opens the call was missing or misplaced. Make the same call again, complete \
from its opening tag.";
/// Replies in a row with no tool call before the run stops as `gave_up`.
const MAX_NO_ACTION: u32 = 3;
const MAX_ATTEMPTS: u32 = 3;
/// Requests the agent gets after being asked to stop.
pub const STOP_GRACE_REQUESTS: u64 = 2;
pub const STOP_NOTE: &str = "The operator has asked you to stop now. Don't start new work: \
call `finish` with a summary of what you changed, what you checked, and what remains.";
/// With this many requests left, the agent is told to finish now.
const LAST_REQUESTS: u64 = 5;
/// A rough upper bound on tokens per byte of new text, for the context check.
const BYTES_PER_TOKEN: u64 = 3;
/// How much of a cut-off reply's reasoning, and of its text, stays in the
/// conversation, in characters. A reply cut off while looping would
/// otherwise add the whole loop for the model to copy.
const KEPT_AFTER_CUT_OFF: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Budget {
    Steps,
    Tokens,
    WallClock,
    /// CPU time used by the commands the agent ran.
    ToolCpu,
    /// The next request might not fit in the model's context.
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    Finished,
    GaveUp,
    BudgetExhausted(Budget),
    /// The agent kept repeating itself; the text says how.
    Stuck(String),
    /// The operator asked the agent to stop (see [`Settings::stop_file`]).
    Stopped,
    HarnessError(String),
}

impl StopReason {
    /// The stop reason's fields for the log, with the design's names.
    pub fn fields(&self) -> Value {
        match self {
            Self::Finished => json!({"stop_reason": "finished"}),
            Self::GaveUp => json!({"stop_reason": "gave_up"}),
            Self::BudgetExhausted(budget) => {
                json!({"stop_reason": "budget_exhausted", "budget": budget})
            }
            Self::Stuck(how) => json!({"stop_reason": "stuck", "stuck": how}),
            Self::Stopped => json!({"stop_reason": "stopped", "by": "operator"}),
            Self::HarnessError(error) => json!({"stop_reason": "harness_error", "error": error}),
        }
    }
}

/// What a tool call produced.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolResult {
    /// A result for the model; `ok` is false for an error message.
    Done { ok: bool, text: String },
    /// `finish`, with the model's answer or summary.
    Finish(String),
}

/// Lets a toolbox write events into the run's log at the current step.
pub struct Context<'a> {
    log: &'a mut EventLog,
    pub step: u64,
    pub tokens: Tokens,
}

impl Context<'_> {
    /// # Errors
    ///
    /// Fails if the log can't be written.
    pub fn event(&mut self, event: &str, fields: Value) -> Result<(), String> {
        self.log
            .write(self.step, event, self.tokens, fields)
            .map_err(|e| format!("cannot write the log {}: {e}", self.log.path().display()))
    }

    pub fn log(&mut self) -> &mut EventLog {
        self.log
    }
}

/// The tools one kind of run offers the model.
pub trait Toolbox {
    /// The tool definitions sent with every request.
    fn definitions(&self) -> Value;

    /// Runs one call. The arguments are the model's, unchecked.
    ///
    /// # Errors
    ///
    /// Returns a message for a failure of the harness itself, which ends the
    /// run as `harness_error`. Mistakes in the call are results.
    fn call(&mut self, name: &str, arguments: &str, cx: &mut Context)
    -> Result<ToolResult, String>;

    /// A short description of a call for the progress lines.
    fn describe(&self, name: &str, arguments: &str) -> String;

    /// Checked after every tool call, for stops the toolbox tracks itself.
    ///
    /// # Errors
    ///
    /// As for [`Toolbox::call`].
    fn stop(&mut self, _cx: &mut Context) -> Result<Option<StopReason>, String> {
        Ok(None)
    }
}

pub struct Settings<'a> {
    pub instructions: &'a str,
    /// The question or task, sent as the first user message.
    pub prompt: &'a str,
    pub url: &'a str,
    pub model: Option<&'a str>,
    pub effort: &'a str,
    pub seed: u64,
    pub limits: Limits,
    /// The first retry waits this long, the second twice as long.
    pub retry_delay: Duration,
    /// Logged in the `settings` event, beside the loop's own settings.
    pub settings_fields: Value,
    /// Replies from a replay instead of the server at `url`.
    pub replay: Option<&'a model::replay::Replay>,
    /// When this file appears, the agent is asked to stop and report, and
    /// the run ends after at most [`STOP_GRACE_REQUESTS`] more requests.
    /// Only its existence counts; it isn't read.
    pub stop_file: Option<&'a std::path::Path>,
}

/// How the loop ended, and the answer or summary if the model finished.
pub struct End {
    pub stop: StopReason,
    pub answer: Option<String>,
    pub steps: u64,
    pub tokens: Tokens,
    pub model_time: ModelTime,
}

/// Time spent on the model's replies, from the replies that arrived whole.
/// The wait for first data includes time queued behind other agents'
/// requests, so it shows when agents share the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct ModelTime {
    pub replies: u64,
    pub total_seconds: f64,
    pub longest_seconds: f64,
    pub first_data_total_seconds: f64,
    pub first_data_longest_seconds: f64,
}

impl ModelTime {
    fn add(&mut self, t: &inference::Timing) {
        self.replies += 1;
        self.total_seconds += t.total_seconds;
        self.longest_seconds = self.longest_seconds.max(t.total_seconds);
        self.first_data_total_seconds += t.first_data_seconds;
        self.first_data_longest_seconds = self.first_data_longest_seconds.max(t.first_data_seconds);
    }
}

/// Runs the loop to its end, printing one line per tool call to `progress`.
///
/// # Errors
///
/// Fails only if the log can't be written; every other problem ends the run
/// with a stop reason.
pub fn run(
    settings: &Settings,
    toolbox: &mut dyn Toolbox,
    log: &mut EventLog,
    progress: &mut dyn Write,
) -> Result<End, String> {
    let client = Client::new(
        settings.url,
        settings.limits.first_data_timeout,
        settings.limits.idle_timeout,
    );
    let model: &dyn Model = match settings.replay {
        Some(replay) => replay,
        None => &client,
    };
    let mut run = Run {
        settings,
        client: model,
        toolbox,
        log,
        progress,
        deadline: Instant::now() + settings.limits.max_time,
        step: 0,
        tokens: Tokens::default(),
        messages: Vec::new(),
        sent: 0,
        last_usage: None,
        model_time: ModelTime::default(),
        lower_effort: false,
    };
    let (stop, answer) = run.go()?;
    Ok(End {
        stop,
        answer,
        steps: run.step,
        tokens: run.tokens,
        model_time: run.model_time,
    })
}

/// How near the run is to the first limit it will reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    Plenty,
    /// Over four fifths of some limit is used.
    Little,
    /// Room for about [`LAST_REQUESTS`] more requests.
    Last,
}

/// What the next request leaves of each limit.
struct Room {
    requests: u64,
    max_requests: u64,
    tokens: u64,
    max_tokens: u64,
    /// The next request's own size, which later ones will at least match.
    prompt: u64,
    time: Duration,
    max_time: Duration,
    /// The model's context, less what a reply may use.
    context: Option<u64>,
    reply: u64,
    /// How many requests the conversation took to reach its size.
    steps: u64,
}

impl Room {
    /// How near the end is, and about how many requests still fit.
    fn left(&self) -> (Left, u64) {
        let spare = self.context.map(|c| c.saturating_sub(self.prompt));
        // The conversation grows by about as much each time as it has so far.
        let growth = (self.prompt / self.steps.max(1)).max(1);
        let requests = self
            .requests
            .min(self.tokens / self.prompt.max(1))
            .min(spare.map_or(u64::MAX, |s| s / growth));
        let fifth = |part: u64, whole: u64| part.saturating_mul(5) < whole;
        let twentieth = |part: u64, whole: u64| part.saturating_mul(20) < whole;
        // A few long replies can fill what's left of the context, so it's
        // judged by their size as well.
        let context_low = |replies: u64, part: u64| {
            spare.zip(self.context).is_some_and(|(spare, whole)| {
                spare < self.reply.saturating_mul(replies) && spare.saturating_mul(part) < whole
            })
        };
        let seconds = (self.time.as_secs(), self.max_time.as_secs());
        let left =
            if requests <= LAST_REQUESTS || twentieth(seconds.0, seconds.1) || context_low(2, 5) {
                Left::Last
            } else if fifth(self.requests, self.max_requests)
                || fifth(self.tokens, self.max_tokens)
                || fifth(seconds.0, seconds.1)
                || context_low(4, 4)
            {
                Left::Little
            } else {
                Left::Plenty
            };
        (left, requests)
    }
}

struct Run<'a> {
    settings: &'a Settings<'a>,
    client: &'a dyn Model,
    toolbox: &'a mut dyn Toolbox,
    log: &'a mut EventLog,
    progress: &'a mut dyn Write,
    deadline: Instant,
    step: u64,
    tokens: Tokens,
    messages: Vec<Message>,
    /// How many messages earlier requests already logged.
    sent: usize,
    last_usage: Option<inference::Usage>,
    model_time: ModelTime,
    /// Ask for less reasoning in the next request, after a cut-off reply.
    lower_effort: bool,
}

type Stop = (StopReason, Option<String>);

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

    fn go(&mut self) -> Result<Stop, String> {
        let s = self.settings;
        let tool_definitions = self.toolbox.definitions();
        let mut fields = s.settings_fields.clone();
        if !fields.is_object() {
            fields = json!({});
        }
        for (key, value) in [
            ("url", json!(s.url)),
            ("requested_model", json!(s.model)),
            ("effort", json!(s.effort)),
            ("sampling", json!(self.sampling())),
            ("limits", json!(s.limits)),
            ("harness_commit", json!(HARNESS_COMMIT)),
            ("instructions", json!(s.instructions)),
            ("tools", tool_definitions.clone()),
            ("replay", json!(s.replay.map(|r| r.name.clone()))),
        ] {
            fields[key] = value;
        }
        self.event("settings", fields)?;

        let model = match self.with_retries(|client| client.model(s.model))? {
            Ok(model) => model,
            Err(e) => return Ok(self.failed(&e)),
        };
        self.event(
            "model",
            json!({"model": model.id, "max_model_len": model.max_model_len}),
        )?;

        self.messages
            .push(Message::new(Role::System, s.instructions));
        self.messages.push(Message::new(Role::User, s.prompt));
        let mut no_action = 0;
        let mut warned = Left::Plenty;
        // The step at which the agent was asked to stop.
        let mut asked_to_stop: Option<u64> = None;
        loop {
            if let Some(end) = self.check_budgets(model.max_model_len)? {
                return Ok(end);
            }
            match asked_to_stop {
                Some(at) if self.step >= at.saturating_add(STOP_GRACE_REQUESTS) => {
                    return Ok((StopReason::Stopped, None));
                }
                Some(_) => {}
                None => {
                    if s.stop_file.is_some_and(std::path::Path::exists) {
                        self.event("stop_requested", json!({"text": STOP_NOTE}))?;
                        self.messages.push(Message::new(Role::User, STOP_NOTE));
                        asked_to_stop = Some(self.step);
                    }
                }
            }
            if self.step > 0 && asked_to_stop.is_none() {
                warned = self.warn_if_low(warned, model.max_model_len)?;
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
            self.model_time.add(&reply.timing);
            self.event(
                "response",
                json!({
                    "finish_reason": reply.finish_reason,
                    "reasoning": reply.reasoning,
                    "content": reply.content,
                    "tool_calls": reply.tool_calls,
                    "usage": usage,
                    "timing": reply.timing,
                }),
            )?;
            let cut_off = reply.finish_reason.as_deref() == Some("length");
            let calls = reply.tool_calls.clone();
            let wasted = cut_off && calls.is_empty();
            self.lower_effort = wasted;
            // The whole reply is in the log; the conversation keeps only the
            // end of a wasted one.
            let (reasoning, content) = if wasted {
                (
                    tail(&reply.reasoning, KEPT_AFTER_CUT_OFF),
                    tail(&reply.content, KEPT_AFTER_CUT_OFF),
                )
            } else {
                (reply.reasoning, reply.content)
            };
            self.messages.push(Message {
                reasoning,
                tool_calls: reply.tool_calls,
                ..Message::new(Role::Assistant, content)
            });

            if calls.is_empty() {
                if cut_off {
                    // Not drift: the reply ran out of room, possibly partway
                    // through a call the server then dropped.
                    let note = format!(
                        "Your reply was cut off at the {}-token limit before it made a tool call, \
                         so only its end was kept. Reason more briefly, then call a tool or `finish`.",
                        s.limits.reply_tokens
                    );
                    self.event(
                        "cut_off_reminder",
                        json!({"text": note, "kept_chars": KEPT_AFTER_CUT_OFF}),
                    )?;
                    self.messages.push(Message::new(Role::User, note));
                    continue;
                }
                no_action += 1;
                self.event("no_action_response", json!({"in_a_row": no_action}))?;
                if no_action >= MAX_NO_ACTION {
                    return Ok((StopReason::GaveUp, None));
                }
                let broken = self.messages.last().is_some_and(|m| {
                    ["<function=", "</tool_call>"]
                        .iter()
                        .any(|tag| m.content.contains(tag))
                });
                let text = if broken {
                    BROKEN_CALL_REMINDER
                } else {
                    NO_TOOL_REMINDER
                };
                self.event("no_action_reminder", json!({"text": text}))?;
                self.messages.push(Message::new(Role::User, text));
                continue;
            }
            no_action = 0;
            for call in &calls {
                if let Some(stop) = self.tool_call(call)? {
                    // Finishing when asked to is still a stop by the operator.
                    return Ok(match stop {
                        (StopReason::Finished, answer) if asked_to_stop.is_some() => {
                            (StopReason::Stopped, answer)
                        }
                        other => other,
                    });
                }
            }
        }
    }

    /// Tells the agent once when a limit comes near, and once more when it
    /// has only a few requests left. Without this it doesn't know, and is cut
    /// off with the work done but not reported.
    fn warn_if_low(&mut self, warned: Left, max_model_len: Option<u64>) -> Result<Left, String> {
        let limits = &self.settings.limits;
        let room = Room {
            requests: u64::from(limits.max_requests).saturating_sub(self.step),
            max_requests: u64::from(limits.max_requests),
            tokens: limits.max_tokens.saturating_sub(self.tokens.total()),
            max_tokens: limits.max_tokens,
            prompt: self.next_prompt(),
            time: self.deadline.saturating_duration_since(Instant::now()),
            max_time: limits.max_time,
            context: max_model_len.map(|max| max.saturating_sub(u64::from(limits.reply_tokens))),
            reply: u64::from(limits.reply_tokens),
            steps: self.step,
        };
        let (left, requests) = room.left();
        if left <= warned {
            return Ok(warned);
        }
        let text = match left {
            Left::Last => {
                "Your budget is almost used up. Leave nothing broken or half done, then call \
                 `finish`, or the run ends without your summary."
                    .to_owned()
            }
            _ => format!(
                "Most of your budget is used: at most {requests} more requests, perhaps fewer. \
                 Stop exploring. If the work isn't done, do the essential part now. Then check it \
                 and call `finish`."
            ),
        };
        self.event(
            "budget_warning",
            json!({"last": left == Left::Last, "requests_left": requests, "text": text}),
        )?;
        self.messages.push(Message::new(Role::User, text));
        Ok(left)
    }

    /// About how many tokens the next request will send.
    fn next_prompt(&self) -> u64 {
        // The last reply is already in the server's count.
        let new_bytes: usize = self.messages[self.sent..]
            .iter()
            .filter(|m| m.role != Role::Assistant)
            .map(|m| serde_json::to_vec(m).map_or(0, |v| v.len()))
            .sum();
        let earlier = self
            .last_usage
            .map_or(0, |u| u.prompt_tokens.saturating_add(u.completion_tokens));
        earlier.saturating_add(new_bytes as u64 / BYTES_PER_TOKEN)
    }

    /// Checks the limits before the next request.
    fn check_budgets(&mut self, max_model_len: Option<u64>) -> Result<Option<Stop>, String> {
        let limits = &self.settings.limits;
        let budget = |b| Ok(Some((StopReason::BudgetExhausted(b), None)));
        if self.step >= u64::from(limits.max_requests) {
            return budget(Budget::Steps);
        }
        if Instant::now() >= self.deadline {
            return budget(Budget::WallClock);
        }
        let prompt = self.next_prompt();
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
        let effort = if self.lower_effort {
            lowered(self.settings.effort)
        } else {
            self.settings.effort
        }
        .to_owned();
        let new: Vec<&Message> = self.messages[self.sent..].iter().collect();
        self.event(
            "request",
            json!({
                "model": model,
                "effort": effort,
                "new_messages": new,
            }),
        )?;
        self.sent = self.messages.len();
        let messages = self.messages.clone();
        let sampling = self.sampling();
        let deadline = self.deadline;
        self.with_retries(|client| {
            client.chat(&Request {
                model,
                messages: &messages,
                effort: &effort,
                tools: Some(tools),
                sampling: Some(sampling),
                deadline: Some(deadline),
            })
        })
    }

    /// Retries failures that happened before any reply arrived.
    fn with_retries<T>(
        &mut self,
        mut attempt: impl FnMut(&dyn Model) -> Result<T, inference::Error>,
    ) -> Result<Result<T, inference::Error>, String> {
        let mut delay = self.settings.retry_delay;
        for number in 1.. {
            match attempt(self.client) {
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
    fn failed(&self, error: &inference::Error) -> Stop {
        if Instant::now() >= self.deadline {
            (StopReason::BudgetExhausted(Budget::WallClock), None)
        } else {
            (StopReason::HarnessError(error.to_string()), None)
        }
    }

    /// Runs one tool call. Returns a stop if the call ended the run.
    fn tool_call(&mut self, call: &inference::ToolCall) -> Result<Option<Stop>, String> {
        let name = call.function.name.as_str();
        let arguments = call.function.arguments.as_str();
        self.event(
            "tool_call",
            json!({"id": call.id, "name": name, "arguments": arguments}),
        )?;
        let mut cx = Context {
            log: self.log,
            step: self.step,
            tokens: self.tokens,
        };
        let result = match self.toolbox.call(name, arguments, &mut cx) {
            Ok(result) => result,
            Err(e) => return Ok(Some((StopReason::HarnessError(e), None))),
        };
        let (ok, text) = match result {
            ToolResult::Finish(answer) => return Ok(Some((StopReason::Finished, Some(answer)))),
            ToolResult::Done { ok, text } => (ok, text),
        };
        self.show(name, arguments, ok);
        self.event(
            "tool_result",
            json!({"id": call.id, "ok": ok, "text": text}),
        )?;
        self.messages.push(Message::tool_result(&call.id, text));
        let mut cx = Context {
            log: self.log,
            step: self.step,
            tokens: self.tokens,
        };
        match self.toolbox.stop(&mut cx) {
            Ok(Some(stop)) => Ok(Some((stop, None))),
            Ok(None) => Ok(None),
            Err(e) => Ok(Some((StopReason::HarnessError(e), None))),
        }
    }

    fn show(&mut self, name: &str, arguments: &str, ok: bool) {
        let detail = self.toolbox.describe(name, arguments);
        let status = if ok { "" } else { "  (error)" };
        let line = screen::one_line(&format!("{name} {detail}"), 160);
        // Progress lines are a courtesy; the log is the record.
        let _ = writeln!(self.progress, "  {line}{status}");
    }
}

/// The last `max` characters of `text`, marked as cut when shortened.
fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let start = text
        .char_indices()
        .nth(count - max)
        .map_or(text.len(), |(i, _)| i);
    format!("[earlier part removed]\n{}", &text[start..])
}

/// The effort to ask for after a cut-off reply: high reasoning drops to low.
fn lowered(effort: &str) -> &str {
    match effort {
        "high" | "xhigh" => "low",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> Room {
        Room {
            requests: 150,
            max_requests: 200,
            tokens: 15_000_000,
            max_tokens: 20_000_000,
            prompt: 60_000,
            time: Duration::from_secs(9_000),
            max_time: Duration::from_secs(14_400),
            context: Some(245_760),
            reply: 16_384,
            steps: 50,
        }
    }

    #[test]
    fn tail_keeps_the_end_of_long_text_on_a_character_boundary() {
        assert_eq!(tail("short", 10), "short");
        assert_eq!(tail("0123456789", 10), "0123456789");
        let kept = tail(&"é".repeat(30), 10);
        assert_eq!(kept, format!("[earlier part removed]\n{}", "é".repeat(10)));
    }

    #[test]
    fn only_high_reasoning_is_lowered() {
        assert_eq!(lowered("xhigh"), "low");
        assert_eq!(lowered("high"), "low");
        assert_eq!(lowered("low"), "low");
        assert_eq!(lowered("off"), "off");
    }

    #[test]
    fn each_limit_gives_its_own_warning() {
        let left = |change: fn(&mut Room)| {
            let mut near = room();
            change(&mut near);
            near.left()
        };
        assert_eq!(left(|_| ()), (Left::Plenty, 150));
        assert_eq!(left(|r| r.requests = 39), (Left::Little, 39));
        assert_eq!(left(|r| r.requests = 5), (Left::Last, 5));
        // Tokens for 33 more requests of this size, then for 4.
        assert_eq!(left(|r| r.tokens = 2_000_000), (Left::Little, 33));
        assert_eq!(left(|r| r.tokens = 240_000), (Left::Last, 4));
        assert_eq!(
            left(|r| r.time = Duration::from_secs(2_800)).0,
            Left::Little
        );
        assert_eq!(left(|r| r.time = Duration::from_secs(700)).0, Left::Last);
        // A server that doesn't say how long its context is.
        assert_eq!(left(|r| r.context = None), (Left::Plenty, 150));
    }

    #[test]
    fn a_long_conversation_is_warned_by_its_own_growth() {
        // Like a real run that reached 196,000 tokens in 64 requests and was
        // told it had 72 left. Its long replies filled the rest in two.
        let mut near = room();
        (near.prompt, near.steps) = (196_000, 64);
        assert_eq!(near.left(), (Left::Little, 16));
        (near.prompt, near.steps) = (214_000, 66);
        assert_eq!(near.left(), (Left::Last, 9));
        // A short conversation in a small context isn't near its end.
        (near.prompt, near.steps, near.context) = (8_000, 2, Some(40_000));
        assert_eq!(near.left(), (Left::Plenty, 8));
    }
}
