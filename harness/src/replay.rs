//! A scripted model: replies read from a file instead of asked of a server.
//! It needs no network, so a run as `quarry` can use it to check the whole
//! path through the service before any real model runs. A replay is never a
//! measured run; the log records it as one.
//!
//! The file is JSON:
//!
//! ```json
//! {"name": "known fix", "turns": [
//!   {"tool_calls": [{"name": "edit_file", "arguments": {"path": "a.cpp", "old_text": "x", "new_text": "y"}}]},
//!   {"tool_calls": [{"name": "finish", "arguments": {"summary": "done"}}]}
//! ]}
//! ```

use std::cell::Cell;
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::agent_loop::Model;
use crate::inference::{Error, FunctionCall, ModelInfo, Reply, Request, ToolCall, Usage};

/// Largest replay file accepted.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    turns: Vec<Turn>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<Call>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    arguments: Value,
}

#[derive(Debug)]
pub struct Replay {
    pub name: String,
    turns: Vec<Turn>,
    next: Cell<usize>,
}

impl Replay {
    /// # Errors
    ///
    /// Returns a message if the file can't be read or isn't a replay.
    pub fn load(path: &Path) -> Result<Self, String> {
        let size = fs::metadata(path)
            .map_err(|e| format!("cannot read replay {}: {e}", path.display()))?
            .len();
        if size > MAX_BYTES {
            return Err(format!("replay {} is too large", path.display()));
        }
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read replay {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("replay {}: {e}", path.display()))
    }

    fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.turns.is_empty() {
            return Err("it has no turns".to_owned());
        }
        Ok(Self {
            name: file.name,
            turns: file.turns,
            next: Cell::new(0),
        })
    }
}

impl Model for Replay {
    fn model(&self, _wanted: Option<&str>) -> Result<ModelInfo, Error> {
        Ok(ModelInfo {
            id: "replay".to_owned(),
            max_model_len: None,
        })
    }

    fn chat(&self, _request: &Request) -> Result<Reply, Error> {
        let n = self.next.get();
        let Some(turn) = self.turns.get(n) else {
            return Err(Error::Server(format!(
                "the replay has only {} turns",
                self.turns.len()
            )));
        };
        self.next.set(n + 1);
        let tool_calls: Vec<ToolCall> = turn
            .tool_calls
            .iter()
            .enumerate()
            .map(|(i, c)| ToolCall {
                id: format!("replay-{n}-{i}"),
                kind: "function".to_owned(),
                function: FunctionCall {
                    name: c.name.clone(),
                    arguments: c.arguments.to_string(),
                },
            })
            .collect();
        let finish_reason = if tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        Ok(Reply {
            reasoning: String::new(),
            content: turn.content.clone(),
            tool_calls,
            finish_reason: Some(finish_reason.to_owned()),
            usage: Some(Usage::default()),
            timing: crate::inference::Timing::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::Message;

    fn request() -> Request<'static> {
        Request {
            model: "replay",
            messages: &[] as &[Message],
            effort: "high",
            tools: None,
            sampling: None,
            deadline: None,
        }
    }

    #[test]
    fn plays_turns_in_order_then_stops() {
        let r = Replay::parse(
            r#"{"name": "t", "turns": [
                {"tool_calls": [{"name": "view_file", "arguments": {"path": "a"}},
                                {"name": "search", "arguments": {"mode": "text", "pattern": "x"}}]},
                {"content": "thinking"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(r.model(None).unwrap().id, "replay");
        let first = r.chat(&request()).unwrap();
        assert_eq!(first.tool_calls.len(), 2);
        assert_eq!(first.tool_calls[1].id, "replay-0-1");
        assert_eq!(first.tool_calls[0].function.arguments, r#"{"path":"a"}"#);
        assert_eq!(first.finish_reason.as_deref(), Some("tool_calls"));
        let second = r.chat(&request()).unwrap();
        assert_eq!(second.content, "thinking");
        assert_eq!(second.finish_reason.as_deref(), Some("stop"));
        let e = r.chat(&request()).unwrap_err();
        assert!(e.to_string().contains("only 2 turns"), "{e}");
    }

    #[test]
    fn refuses_a_malformed_replay() {
        assert!(Replay::parse(r#"{"name": "t", "turns": []}"#).is_err());
        assert!(Replay::parse(r#"{"name": "t", "turns": [{"tool_call": []}]}"#).is_err());
        assert!(Replay::parse("not json").is_err());
    }
}
