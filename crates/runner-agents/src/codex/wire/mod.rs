//! JSON-RPC envelopes and the generated App Server payloads.

pub(super) mod notifications;
pub(super) mod requests;
pub(super) mod responses;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use self::notifications::{
    DeltaNotification, ErrorNotification, ItemNotification, ReasoningNotification, TurnNotification,
};
use self::responses::ThreadResponse;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    Text(String),
}

#[derive(Serialize)]
pub(super) struct Request<'a, P> {
    pub(super) id: &'a Id,
    pub(super) method: &'a str,
    pub(super) params: &'a P,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Frame {
    Failed {
        id: Id,
        error: PeerError,
    },
    Response {
        id: Id,
        result: Value,
    },
    Request {
        id: Id,
        method: String,
    },
    Notification {
        method: String,
        #[serde(default)]
        params: Value,
    },
}

#[derive(Deserialize)]
pub(super) struct PeerError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl PeerError {
    pub(super) fn provider_mismatch(&self) -> bool {
        matches!(
            self.data
                .as_ref()
                .and_then(|data| data.get("type"))
                .and_then(Value::as_str),
            Some("modelProviderMismatch" | "modelProviderNotConfigured")
        )
    }

    /// The pinned protocol has no separate error data for an inactive turn.
    pub(super) fn inactive_turn(&self) -> bool {
        self.code == -32600
            && matches!(
                self.message.as_str(),
                "no active turn to steer" | "no active turn to interrupt"
            )
    }
}

pub(super) enum Notification {
    ThreadStarted(ThreadResponse),
    TurnStarted(TurnNotification),
    TurnCompleted(TurnNotification),
    ItemStarted(ItemNotification),
    ItemCompleted(ItemNotification),
    TextDelta(DeltaNotification),
    Thinking(ReasoningNotification),
    Error(ErrorNotification),
    Other,
}

impl Notification {
    pub(super) fn turn_key(&self) -> Option<(&str, &str)> {
        Some(match self {
            Self::TurnStarted(event) | Self::TurnCompleted(event) => {
                (&event.thread_id, &event.turn.id)
            }
            Self::ItemStarted(event) | Self::ItemCompleted(event) => {
                (&event.thread_id, &event.turn_id)
            }
            Self::TextDelta(event) => (&event.thread_id, &event.turn_id),
            Self::Thinking(event) => (&event.thread_id, &event.turn_id),
            Self::Error(event) => (&event.thread_id, &event.turn_id),
            Self::ThreadStarted(_) | Self::Other => return None,
        })
    }

    pub(super) fn parse(method: &str, params: Value) -> serde_json::Result<Self> {
        Ok(match method {
            "thread/started" => Self::ThreadStarted(serde_json::from_value(params)?),
            "turn/started" => Self::TurnStarted(serde_json::from_value(params)?),
            "turn/completed" => Self::TurnCompleted(serde_json::from_value(params)?),
            "item/started" => Self::ItemStarted(serde_json::from_value(params)?),
            "item/completed" => Self::ItemCompleted(serde_json::from_value(params)?),
            "item/agentMessage/delta" => Self::TextDelta(serde_json::from_value(params)?),
            "item/reasoning/textDelta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/summaryPartAdded" => Self::Thinking(serde_json::from_value(params)?),
            "error" => Self::Error(serde_json::from_value(params)?),
            _ => Self::Other,
        })
    }
}
