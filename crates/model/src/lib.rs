//! Talking to the model server: the streaming client, replays that stand in
//! for it, `quarry chat`, and the limits on one conversation.

#![forbid(unsafe_code)]

pub mod chat;
mod http;
pub mod inference;
pub mod metrics;
pub mod replay;

use std::time::Duration;

use serde::Serialize;

use inference::{Client, ModelInfo, Reply, Request};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub max_requests: u32,
    pub max_tokens: u64,
    #[serde(serialize_with = "seconds")]
    pub max_time: Duration,
    pub reply_tokens: u32,
    /// Silence allowed before a reply's first data: the request may wait
    /// behind other agents' requests, then the server reads the prompt.
    #[serde(serialize_with = "seconds")]
    pub first_data_timeout: Duration,
    /// Silence allowed once a reply has started.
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
            first_data_timeout: crate::chat::FIRST_DATA_TIMEOUT,
            idle_timeout: crate::chat::IDLE_TIMEOUT,
        }
    }
}

pub fn seconds<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(d.as_secs_f64())
}

/// Where replies come from: the model server, or a replay for tests and
/// checks that must not use the network.
pub trait Model {
    /// # Errors
    ///
    /// As for [`Client::model`].
    fn model(&self, wanted: Option<&str>) -> Result<ModelInfo, inference::Error>;

    /// # Errors
    ///
    /// As for [`Client::chat`].
    fn chat(&self, request: &Request) -> Result<Reply, inference::Error>;
}

impl Model for Client {
    fn model(&self, wanted: Option<&str>) -> Result<ModelInfo, inference::Error> {
        Client::model(self, wanted)
    }

    fn chat(&self, request: &Request) -> Result<Reply, inference::Error> {
        Client::chat(self, request, |_| {})
    }
}
