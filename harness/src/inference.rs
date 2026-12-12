//! Client for an OpenAI-compatible chat completions endpoint.

use std::fmt;
use std::io::{BufRead, BufReader};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug)]
pub enum Error {
    Transport(ureq::Error),
    Read(std::io::Error),
    Status { code: u16, body: String },
    Server(String),
    Malformed(String),
    Truncated,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(e) => write!(f, "cannot reach the model server: {e}"),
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
        Self::Transport(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// Sent back on assistant turns because Qwen4 keeps prior reasoning in context.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            reasoning: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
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
    pub finish_reason: Option<String>,
    pub usage: Option<Usage>,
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
}

impl Delta {
    fn reasoning(&mut self) -> Option<String> {
        self.reasoning
            .take()
            .filter(|t| !t.is_empty())
            .or_else(|| self.reasoning_content.take())
    }
}

pub struct Client {
    agent: ureq::Agent,
    base_url: String,
}

impl Client {
    pub fn new(base_url: &str) -> Self {
        // Error bodies carry vLLM's explanation, so read them instead of
        // letting ureq turn the status into an opaque error. No proxy: the
        // model is always reached directly, never through the egress proxy.
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(10)))
            .build()
            .into();
        Self {
            agent,
            base_url: base_url.trim_end_matches('/').to_owned(),
        }
    }

    /// The ID of the first model the server lists.
    pub fn first_model(&self) -> Result<String, Error> {
        let mut response = self.agent.get(format!("{}/models", self.base_url)).call()?;
        let body = response.body_mut().read_to_string()?;
        if !response.status().is_success() {
            return Err(Error::Status {
                code: response.status().as_u16(),
                body,
            });
        }
        let models: Value =
            serde_json::from_str(&body).map_err(|e| Error::Malformed(e.to_string()))?;
        models["data"][0]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Malformed("the server lists no models".to_owned()))
    }

    /// Streams one reply, passing each piece to `on_piece` as it arrives.
    pub fn chat(
        &self,
        model: &str,
        messages: &[Message],
        effort: &str,
        on_piece: impl FnMut(Piece),
    ) -> Result<Reply, Error> {
        let request = json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "stream_options": {"include_usage": true},
            "chat_template_kwargs": {"reasoning_effort": effort},
        });
        let mut response = self
            .agent
            .post(format!("{}/chat/completions", self.base_url))
            .send_json(&request)?;
        if !response.status().is_success() {
            return Err(Error::Status {
                code: response.status().as_u16(),
                body: response.body_mut().read_to_string()?,
            });
        }
        read_stream(BufReader::new(response.into_body().into_reader()), on_piece)
    }
}

/// Reads a server-sent event stream up to its `[DONE]` marker.
fn read_stream(reader: impl BufRead, mut on_piece: impl FnMut(Piece)) -> Result<Reply, Error> {
    let mut reply = Reply::default();
    for line in reader.lines() {
        let line = line.map_err(Error::Read)?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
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
        if let Some(mut choice) = chunk.choices.into_iter().next() {
            if let Some(text) = choice.delta.reasoning().filter(|t| !t.is_empty()) {
                on_piece(Piece::Reasoning(&text));
                reply.reasoning.push_str(&text);
            }
            if let Some(text) = choice.delta.content.filter(|t| !t.is_empty()) {
                on_piece(Piece::Content(&text));
                reply.content.push_str(&text);
            }
            if choice.finish_reason.is_some() {
                reply.finish_reason = choice.finish_reason;
            }
        }
    }
    Err(Error::Truncated)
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
    fn reasoning_is_only_sent_when_present() {
        let mut message = Message::new(Role::Assistant, "4");
        let plain = serde_json::to_value(&message).unwrap();
        assert_eq!(plain, json!({"role": "assistant", "content": "4"}));
        message.reasoning = "hm".to_owned();
        assert_eq!(serde_json::to_value(&message).unwrap()["reasoning"], "hm");
    }
}
