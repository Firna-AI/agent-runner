//! Optional delivery of token usage reported by model providers.

mod answer;
mod body;
mod fields;
mod json;
mod json_capture;
mod json_lex;
mod provider;
mod sse;
mod wire;

use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;

use crate::hooks::RequestId;

pub(crate) use self::body::MeteredBody;

/// One provider usage JSON object as text, with each top-level value unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawUsage(String);

impl RawUsage {
    /// Return the usage object text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Receive the usage reported for each successful, metered model answer.
#[cfg_attr(test, unimock::unimock(api = UsageSinkMock))]
#[async_trait::async_trait]
pub trait UsageSink: Send + Sync {
    /// Select whether to meter this login. Return at once.
    /// The gateway asks once for each successful answer of a metered route,
    /// before it passes the answer on.
    /// If this returns `false`, the gateway skips usage reading and reporting.
    /// It cancels the upstream request when the agent closes its connection.
    fn meters(&self, _login_id: &str) -> bool {
        true
    }

    /// Record one answer's usage. The gateway calls this once on a background task.
    async fn record(&self, usage: ModelUsage) -> Result<(), UsageSinkError>;
}

/// The provider usage observed for one upstream model answer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModelUsage {
    /// The turn ID in the verified turn token.
    pub turn_id: TurnId,
    /// The login ID in the verified turn token.
    pub login_id: String,
    /// The agent in the verified turn token.
    pub agent: Agent,
    /// The ID of the request of this answer. The request hooks get the
    /// same ID.
    pub request_id: RequestId,
    /// The model name reported by the provider, when present.
    pub model: Option<String>,
    /// The token counts as reported by the provider.
    pub tokens: TokenUsage,
    /// Complete provider usage objects merged by top-level key, up to 16 KiB of JSON.
    /// Later values replace earlier values for the same key.
    pub provider_usage: Option<RawUsage>,
    /// Complete Codex tool usage objects merged by top-level key, up to 16 KiB of JSON.
    /// Later values replace earlier values for the same key.
    /// `None` if the answer has no complete tool usage object.
    pub provider_tool_usage: Option<RawUsage>,
    /// The last service tier reported by Codex, when present.
    pub service_tier: Option<String>,
    /// The completed Codex web searches that the gateway read, including zero.
    /// `None` for Claude and for a Codex body that the gateway does not read.
    pub web_searches: Option<u64>,
    /// Whether the gateway could only read an incomplete account of usage.
    pub partial: bool,
}

impl ModelUsage {
    /// Create a record with the turn identity, the request ID, and unset
    /// usage fields.
    pub fn new(turn_id: TurnId, login_id: String, agent: Agent, request_id: RequestId) -> Self {
        Self {
            turn_id,
            login_id,
            agent,
            request_id,
            model: None,
            tokens: TokenUsage::default(),
            provider_usage: None,
            provider_tool_usage: None,
            service_tier: None,
            web_searches: None,
            partial: false,
        }
    }
}

/// Provider token counts. An omitted count is unset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TokenUsage {
    /// Input tokens, including cached input when the provider counts it here.
    pub input: Option<u64>,
    /// Output tokens, including reasoning when the provider counts it here.
    pub output: Option<u64>,
    /// Input tokens read from the cache.
    pub cache_read: Option<u64>,
    /// Input tokens written to the cache.
    pub cache_write: Option<u64>,
    /// The portion of cache writes with a one-hour lifetime.
    pub cache_write_1h: Option<u64>,
}

/// The sink could not record an answer's usage.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("[runner-sidecar/usage] usage sink unavailable")]
pub struct UsageSinkError;
