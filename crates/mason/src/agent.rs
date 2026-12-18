//! `quarry agent`: Qwen answers one question by reading one folder.

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::agent_loop::{self, Context, ToolResult, Toolbox};
pub use crate::agent_loop::{HARNESS_COMMIT, Limits, StopReason};
use crate::tools::{self, Call, SearchMode, Tools};
use ledger::events::EventLog;

/// The instructions to Qwen. They live in a file so they can be read and
/// changed as text; the log records the full text of each run's copy.
pub const INSTRUCTIONS: &str = include_str!("../prompts/agent.md");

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
    /// See `agent_loop::Settings::stop_file`.
    pub stop_file: Option<PathBuf>,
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
    let run_id = ledger::events::run_id(SystemTime::now(), std::process::id());
    let mut log = EventLog::create(&settings.log_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", settings.log_dir.display()))?;
    let s = settings;
    let loop_settings = agent_loop::Settings {
        instructions: INSTRUCTIONS,
        prompt: &s.question,
        url: &s.url,
        model: s.model.as_deref(),
        effort: &s.effort,
        seed: s.seed,
        limits: s.limits,
        retry_delay: s.retry_delay,
        settings_fields: json!({
            "question": s.question,
            "root": s.root.path(),
            "tool_limits": {
                "view_lines": s.tool_limits.view_lines,
                "view_bytes": s.tool_limits.view_bytes,
                "search_results": s.tool_limits.search_results,
                "search_bytes": s.tool_limits.search_bytes,
                "search_seconds": s.tool_limits.search_time.as_secs_f64(),
            },
            "ripgrep": s.ripgrep,
        }),
        replay: None,
        stop_file: s.stop_file.as_deref(),
    };
    let mut toolbox = ReadOnly(Tools::new(s.root.clone(), s.ripgrep.clone(), s.tool_limits));
    let end = agent_loop::run(&loop_settings, &mut toolbox, &mut log, progress)?;
    let mut fields = end.stop.fields();
    if let Some(answer) = &end.answer {
        fields["answer"] = json!(answer);
    }
    log.write(end.steps, "stop", end.tokens, fields)
        .map_err(|e| format!("cannot write the log {}: {e}", log.path().display()))?;
    Ok(Outcome {
        stop: end.stop,
        answer: end.answer,
        log: log.path().to_path_buf(),
    })
}

/// The read-only tools, over one folder on the host.
struct ReadOnly(Tools);

impl Toolbox for ReadOnly {
    fn definitions(&self) -> Value {
        tools::definitions()
    }

    fn call(
        &mut self,
        name: &str,
        arguments: &str,
        _cx: &mut Context,
    ) -> Result<ToolResult, String> {
        let result = match Call::parse(name, arguments) {
            Err(message) => Err(message),
            Ok(Call::Finish { answer }) => return Ok(ToolResult::Finish(answer)),
            Ok(Call::ViewFile {
                path,
                start_line,
                end_line,
            }) => self.0.view_file(&path, start_line, end_line),
            Ok(Call::Search {
                mode,
                pattern,
                path,
            }) => self.0.search(mode, &pattern, path.as_deref()),
        };
        Ok(match result {
            Ok(text) => ToolResult::Done { ok: true, text },
            Err(message) => ToolResult::Done {
                ok: false,
                text: format!("error: {message}"),
            },
        })
    }

    fn describe(&self, name: &str, arguments: &str) -> String {
        match Call::parse(name, arguments) {
            Ok(Call::ViewFile {
                path,
                start_line,
                end_line,
            }) => match (start_line, end_line) {
                (None, None) => path,
                (start, end) => format!(
                    "{path} {}-{}",
                    start.unwrap_or(1),
                    end.map_or_else(|| "end".to_owned(), |e| e.to_string())
                ),
            },
            Ok(Call::Search {
                mode,
                pattern,
                path,
            }) => {
                let mode = match mode {
                    SearchMode::Text => "text",
                    SearchMode::Files => "files",
                };
                let within = path.map(|p| format!(" in {p}")).unwrap_or_default();
                format!("{mode} {pattern:?}{within}")
            }
            Ok(Call::Finish { .. }) | Err(_) => String::new(),
        }
    }
}

/// Reads `quarry agent` options. Returns `None` when help was requested.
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
            "--effort" => effort = model::chat::parse_effort(&value()?)?,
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
        stop_file: None,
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
    use crate::agent_loop::{BROKEN_CALL_REMINDER, Budget, NO_TOOL_REMINDER};
    use testkit::{FakeServer, Scratch, Scripted, call, content, end, ripgrep};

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
            stop_file: None,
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
    fn a_call_written_as_text_gets_its_own_reminder() {
        // As Qwen writes it, without the opening tag.
        let broken = "\n<function=build>\n</function>\n</function>\n</tool_call>";
        let s = setup(
            vec![reply([content(broken)], "stop"), finish("ok")],
            100_000,
        );
        let (outcome, _, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        let sent = s.server.requests()[1]["messages"].clone();
        assert_eq!(
            sent.as_array().unwrap().last().unwrap()["content"],
            BROKEN_CALL_REMINDER
        );
    }

    #[test]
    fn the_last_reply_is_counted_once() {
        // 20,000 tokens of reasoning, which the server has counted. Counted
        // again, the next request wouldn't seem to fit in 66,384.
        let long = json!({"choices": [{"delta": {"reasoning": "x".repeat(90_000)}}]});
        let mut chunks = vec![
            long,
            call(0, "search", &json!({"mode": "files", "pattern": "*"})),
        ];
        chunks.extend(end("tool_calls", 5_000, 20_000));
        let s = setup(vec![Scripted::Stream(chunks), finish("ok")], 66_384);
        let (outcome, _, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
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
    fn a_cut_off_reply_keeps_only_its_end_and_lowers_the_next_effort() {
        let looping = "I'm going to make the tool call now.\n".repeat(200);
        let cut = reply(
            [
                json!({"choices": [{"delta": {"reasoning": format!("{looping}LAST LINE")}}]}),
                content(&"x".repeat(3000)),
            ],
            "length",
        );
        let look = reply(
            [call(0, "search", &json!({"mode": "files", "pattern": "*"}))],
            "tool_calls",
        );
        let s = setup(vec![cut, look, finish("ok")], 100_000);
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        let requests = s.server.requests();
        let effort = |n: usize| requests[n]["chat_template_kwargs"]["reasoning_effort"].clone();
        // High, then low after the cut-off reply, then high again.
        assert_eq!([effort(0), effort(1), effort(2)], ["high", "low", "high"]);
        let kept = &requests[1]["messages"][2];
        let reasoning = kept["reasoning"].as_str().unwrap();
        assert!(
            reasoning.starts_with("[earlier part removed]\n"),
            "{reasoning}"
        );
        assert!(reasoning.ends_with("LAST LINE"));
        assert!(reasoning.chars().count() < 2100, "{}", reasoning.len());
        assert!(kept["content"].as_str().unwrap().chars().count() < 2100);
        // The log keeps the whole reply.
        let logged = events.iter().find(|e| e["event"] == "response").unwrap();
        assert!(logged["reasoning"].as_str().unwrap().len() > looping.len());
        let asked: Vec<&Value> = events
            .iter()
            .filter(|e| e["event"] == "request")
            .map(|e| &e["effort"])
            .collect();
        assert_eq!(asked, ["high", "low", "high"]);
    }

    #[test]
    fn a_stop_request_asks_for_a_summary_then_stops() {
        let look = || {
            reply(
                [call(0, "search", &json!({"mode": "files", "pattern": "*"}))],
                "tool_calls",
            )
        };
        // Asked before the first request: the agent finishes with a summary.
        let mut s = setup(vec![finish("Changed nothing yet.")], 100_000);
        let stop = s._scratch.path().join("stop");
        std::fs::write(&stop, "").unwrap();
        s.settings.stop_file = Some(stop.clone());
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Stopped);
        assert_eq!(outcome.answer.as_deref(), Some("Changed nothing yet."));
        assert!(names(&events).contains(&"stop_requested"));
        let sent = serde_json::to_string(&s.server.requests()).unwrap();
        assert!(sent.contains("asked you to stop"), "{sent}");

        // An agent that keeps working gets two more requests, then stops.
        let mut s = setup(vec![look(), look(), look(), look()], 100_000);
        s.settings.stop_file = Some(stop);
        let (outcome, _, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Stopped);
        assert_eq!(outcome.answer, None);
        assert_eq!(s.server.requests().len(), 2);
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
    fn warns_once_when_a_limit_is_near_and_once_at_the_end() {
        let look = || {
            reply(
                [call(0, "search", &json!({"mode": "files", "pattern": "*"}))],
                "tool_calls",
            )
        };
        let mut script: Vec<Scripted> = (0..39).map(|_| look()).collect();
        script.push(finish("done"));
        let mut s = setup(script, 100_000);
        s.settings.limits.max_requests = 40;
        let (outcome, events, _) = go(&s);
        assert_eq!(outcome.stop, StopReason::Finished);
        let warnings: Vec<_> = events
            .iter()
            .filter(|e| e["event"] == "budget_warning")
            .map(|e| {
                (
                    e["step"].as_u64(),
                    e["last"].as_bool(),
                    e["requests_left"].as_u64(),
                )
            })
            .collect();
        assert_eq!(
            warnings,
            [
                (Some(33), Some(false), Some(7)),
                (Some(35), Some(true), Some(5))
            ]
        );
        let sent = s.server.requests().pop().unwrap()["messages"].to_string();
        assert_eq!(sent.matches("Stop exploring").count(), 1);
        assert_eq!(sent.matches("almost used up").count(), 1);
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
        s.settings.limits.first_data_timeout = Duration::from_millis(200);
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
