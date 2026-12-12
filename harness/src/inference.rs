//! Client for an OpenAI-compatible chat completions endpoint.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Largest streamed reply read; far above any real reply, it only stops a
/// broken server from filling memory.
const MAX_STREAM_BYTES: u64 = 64 * 1024 * 1024;
/// Longest single line in the stream, for the same reason.
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: u64 = 64 * 1024;

#[derive(Debug)]
pub enum Error {
    /// Failed before any reply data arrived, so the request can be retried.
    Connect(ureq::Error),
    Transport(ureq::Error),
    Read(io::Error),
    Status {
        code: u16,
        body: String,
    },
    Server(String),
    Malformed(String),
    Truncated,
}

impl Error {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Connect(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(e) => write!(
                f,
                "cannot reach the model server; if it was just started it may still be \
                 loading (see `scripts/serve-qwen.sh logs`): {e}"
            ),
            Self::Transport(e) => write!(f, "request to the model server failed: {e}"),
            Self::Read(e) => write!(f, "connection lost mid-response: {e}"),
            Self::Status { code, body } => write!(f, "server returned {code}: {body}"),
            Self::Server(e) => write!(f, "server error mid-response: {e}"),
            Self::Malformed(e) => write!(f, "unexpected response: {e}"),
            Self::Truncated => write!(f, "response ended before the server finished it"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        let before_reply = match &e {
            ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => true,
            ureq::Error::Io(io) => matches!(
                io.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ),
            _ => false,
        };
        if before_reply {
            Self::Connect(e)
        } else {
            Self::Transport(e)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON text as the model wrote it; it may not parse.
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// Sent back on assistant turns because Qwen4 keeps prior reasoning in context.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn tool_result(call_id: &str, content: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(call_id.to_owned()),
            ..Self::new(Role::Tool, content)
        }
    }
}

/// Sampling settings sent with every request, so results don't depend on
/// the server's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Sampling {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: u32,
    pub min_p: f64,
    pub seed: u64,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Reasoning(&'a str),
    Content(&'a str),
}

#[derive(Debug, Default)]
pub struct Reply {
    pub reasoning: String,
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<Usage>,
}

pub struct Request<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub effort: &'a str,
    /// Tool definitions in the OpenAI format, if the model may call tools.
    pub tools: Option<&'a Value>,
    pub sampling: Option<Sampling>,
    /// The whole request, including the streamed reply, must end by then.
    pub deadline: Option<Instant>,
}

impl Request<'_> {
    pub fn body(&self) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": self.messages,
            "stream": true,
            "stream_options": {"include_usage": true},
            "chat_template_kwargs": {"reasoning_effort": self.effort},
        });
        if let Some(tools) = self.tools {
            body["tools"] = tools.clone();
            body["tool_choice"] = json!("auto");
        }
        if let Some(sampling) = self.sampling {
            let Value::Object(fields) = json!(sampling) else {
                unreachable!("Sampling serializes as an object");
            };
            body.as_object_mut()
                .expect("body is an object")
                .extend(fields);
        }
        body
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    /// Context size the server reports, if it reports one.
    pub max_model_len: Option<u64>,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<Usage>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    finish_reason: Option<String>,
}

// Separate fields, not a serde alias: a server mid-rename may send both
// names in one chunk, and an alias would reject that as a duplicate.
#[derive(Default, Deserialize)]
struct Delta {
    content: Option<String>,
    reasoning: Option<String>,
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,
}

impl Delta {
    fn reasoning(&mut self) -> Option<String> {
        self.reasoning
            .take()
            .filter(|t| !t.is_empty())
            .or_else(|| self.reasoning_content.take())
    }
}

#[derive(Deserialize)]
struct ToolCallDelta {
    index: Option<usize>,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

/// A tool call as its pieces arrive.
#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

pub struct Client {
    agent: ureq::Agent,
    base_url: String,
}

impl Client {
    /// `idle_timeout` ends a request when the server sends nothing for that
    /// long, including while it reads a long prompt.
    pub fn new(base_url: &str, idle_timeout: Duration) -> Self {
        // Error bodies carry vLLM's explanation, so read them instead of
        // letting ureq turn the status into an opaque error. No proxy: the
        // model is always reached directly, never through the egress proxy.
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_per_read(Some(idle_timeout))
            .build()
            .into();
        Self {
            agent,
            base_url: base_url.trim_end_matches('/').to_owned(),
        }
    }

    /// The named model, or the first one the server lists.
    pub fn model(&self, wanted: Option<&str>) -> Result<ModelInfo, Error> {
        let mut response = self.agent.get(format!("{}/models", self.base_url)).call()?;
        let status = response.status();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_ERROR_BODY_BYTES * 16)
            .read_to_string()?;
        if !status.is_success() {
            return Err(Error::Status {
                code: status.as_u16(),
                body,
            });
        }
        let models: Value =
            serde_json::from_str(&body).map_err(|e| Error::Malformed(e.to_string()))?;
        let list = models["data"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let found = match wanted {
            Some(id) => list.iter().find(|m| m["id"] == id),
            None => list.first(),
        };
        let Some(model) = found else {
            return Err(Error::Malformed(match wanted {
                Some(id) => format!("the server doesn't list model {id}"),
                None => "the server lists no models".to_owned(),
            }));
        };
        Ok(ModelInfo {
            id: model["id"]
                .as_str()
                .ok_or_else(|| Error::Malformed("a model has no id".to_owned()))?
                .to_owned(),
            max_model_len: model["max_model_len"].as_u64(),
        })
    }

    /// Streams one reply, passing each piece of text to `on_piece` as it arrives.
    pub fn chat(&self, request: &Request, on_piece: impl FnMut(Piece)) -> Result<Reply, Error> {
        let mut builder = self
            .agent
            .post(format!("{}/chat/completions", self.base_url));
        if let Some(deadline) = request.deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            builder = builder.config().timeout_global(Some(left)).build();
        }
        let mut response = builder.send_json(request.body())?;
        if !response.status().is_success() {
            let code = response.status().as_u16();
            let body = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BODY_BYTES)
                .lossy_utf8(true)
                .read_to_string()
                .map_err(Error::Transport)?;
            return Err(Error::Status { code, body });
        }
        let reader = response
            .into_body()
            .into_with_config()
            .limit(MAX_STREAM_BYTES)
            .reader();
        read_stream(BufReader::new(reader), on_piece)
    }
}

/// Reads a server-sent event stream up to its `[DONE]` marker.
fn read_stream(mut reader: impl BufRead, mut on_piece: impl FnMut(Piece)) -> Result<Reply, Error> {
    let mut reply = Reply::default();
    let mut calls: BTreeMap<usize, PartialCall> = BTreeMap::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut line)
            .map_err(Error::Read)?;
        if read == 0 {
            return Err(Error::Truncated);
        }
        if !line.ends_with(b"\n") && read as u64 == MAX_LINE_BYTES {
            return Err(Error::Malformed("a stream line is too long".to_owned()));
        }
        let text = std::str::from_utf8(&line)
            .map_err(|e| Error::Malformed(format!("stream is not UTF-8: {e}")))?;
        let Some(data) = text.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            reply.tool_calls = finish_calls(calls);
            return Ok(reply);
        }
        let chunk: Chunk =
            serde_json::from_str(data).map_err(|e| Error::Malformed(format!("{e}: {data}")))?;
        if let Some(error) = chunk.error {
            return Err(Error::Server(error.to_string()));
        }
        if chunk.usage.is_some() {
            reply.usage = chunk.usage;
        }
        let Some(mut choice) = chunk.choices.into_iter().next() else {
            continue;
        };
        if let Some(text) = choice.delta.reasoning().filter(|t| !t.is_empty()) {
            on_piece(Piece::Reasoning(&text));
            reply.reasoning.push_str(&text);
        }
        if let Some(text) = choice.delta.content.filter(|t| !t.is_empty()) {
            on_piece(Piece::Content(&text));
            reply.content.push_str(&text);
        }
        for delta in choice.delta.tool_calls {
            // A missing index means one call per chunk, in order.
            let index = delta.index.unwrap_or(calls.len());
            let call = calls.entry(index).or_default();
            if let Some(id) = delta.id {
                call.id.push_str(&id);
            }
            if let Some(function) = delta.function {
                call.name
                    .push_str(function.name.as_deref().unwrap_or_default());
                call.arguments
                    .push_str(function.arguments.as_deref().unwrap_or_default());
            }
        }
        if choice.finish_reason.is_some() {
            reply.finish_reason = choice.finish_reason;
        }
    }
}

fn finish_calls(calls: BTreeMap<usize, PartialCall>) -> Vec<ToolCall> {
    calls
        .into_values()
        .enumerate()
        .map(|(n, call)| ToolCall {
            id: if call.id.is_empty() {
                format!("call_{n}")
            } else {
                call.id
            },
            kind: "function".to_owned(),
            function: FunctionCall {
                name: call.name,
                arguments: call.arguments,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(stream: &str) -> Result<Reply, Error> {
        read_stream(stream.as_bytes(), |_| {})
    }

    #[test]
    fn collects_reasoning_content_and_usage() {
        let stream = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\r\n\r\n",
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"hm\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"4\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        );
        let mut pieces = Vec::new();
        let reply = read_stream(stream.as_bytes(), |p| pieces.push(format!("{p:?}"))).unwrap();
        assert_eq!(pieces, ["Reasoning(\"hm\")", "Content(\"4\")"]);
        assert_eq!((&*reply.reasoning, &*reply.content), ("hm", "4"));
        assert_eq!(reply.finish_reason.as_deref(), Some("stop"));
        assert_eq!(
            reply.usage,
            Some(Usage {
                prompt_tokens: 7,
                completion_tokens: 2
            })
        );
    }

    #[test]
    fn accepts_the_older_reasoning_field_name() {
        let reply = read(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\ndata: [DONE]\n",
        );
        assert_eq!(reply.unwrap().reasoning, "hm");
    }

    #[test]
    fn accepts_both_reasoning_field_names_in_one_chunk() {
        let reply = read(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"hm\",\"reasoning_content\":\"hm\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":null,\"reasoning_content\":\"!\"}}]}\n",
            "data: [DONE]\n",
        ));
        assert_eq!(reply.unwrap().reasoning, "hm!");
    }

    #[test]
    fn assembles_several_tool_calls_from_pieces() {
        let reply = read(concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"view_file","arguments":""}}]}}]}"#, "\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}}]}"#, "\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"search","arguments":"{}"}}]}}]}"#, "\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"x\"}"}}]},"finish_reason":"tool_calls"}]}"#, "\n",
            "data: [DONE]\n",
        ))
        .unwrap();
        let calls: Vec<_> = reply
            .tool_calls
            .iter()
            .map(|c| (&*c.id, &*c.function.name, &*c.function.arguments))
            .collect();
        assert_eq!(
            calls,
            [("a", "view_file", r#"{"path":"x"}"#), ("b", "search", "{}")]
        );
        assert_eq!(reply.finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn a_tool_call_without_an_id_gets_one() {
        let reply = read(concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"finish","arguments":"{}"}}]}}]}"#,
            "\ndata: [DONE]\n",
        ));
        assert_eq!(reply.unwrap().tool_calls[0].id, "call_0");
    }

    #[test]
    fn a_stream_without_done_is_truncated() {
        let reply = read("data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n");
        assert!(matches!(reply, Err(Error::Truncated)));
    }

    #[test]
    fn a_mid_stream_error_is_reported() {
        let reply = read("data: {\"error\":{\"message\":\"engine died\"}}\n");
        assert!(matches!(reply, Err(Error::Server(m)) if m.contains("engine died")));
    }

    #[test]
    fn a_malformed_chunk_is_reported() {
        assert!(matches!(read("data: {nope\n"), Err(Error::Malformed(_))));
    }

    #[test]
    fn reasoning_and_tool_fields_are_only_sent_when_present() {
        let mut message = Message::new(Role::Assistant, "4");
        let plain = serde_json::to_value(&message).unwrap();
        assert_eq!(plain, json!({"role": "assistant", "content": "4"}));
        message.reasoning = "hm".to_owned();
        assert_eq!(serde_json::to_value(&message).unwrap()["reasoning"], "hm");
        let result = serde_json::to_value(Message::tool_result("a", "ok")).unwrap();
        assert_eq!(
            result,
            json!({"role": "tool", "content": "ok", "tool_call_id": "a"})
        );
    }

    #[test]
    fn the_request_carries_tools_and_sampling() {
        let tools = json!([{"type": "function"}]);
        let request = Request {
            model: "m",
            messages: &[],
            effort: "low",
            tools: Some(&tools),
            sampling: Some(Sampling {
                temperature: 1.0,
                top_p: 0.95,
                top_k: 20,
                min_p: 0.0,
                seed: 7,
                max_tokens: 100,
            }),
            deadline: None,
        };
        let body = request.body();
        assert_eq!(body["tools"], tools);
        assert_eq!(body["seed"], 7);
        assert_eq!(body["max_tokens"], 100);
        assert_eq!(body["top_k"], 20);
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "low");
    }
}
