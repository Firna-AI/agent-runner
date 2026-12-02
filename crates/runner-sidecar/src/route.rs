//! Allowlisted paths and methods at the gateway boundary.

use axum::http::Method;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    ClaudeMessages,
    ClaudeCount,
    OpenAiResponses,
    ChatGptBundle,
    ChatGptAccounts,
    ChatGptModels,
    ChatGptResponses,
    GitCredential,
}

impl Route {
    pub(crate) fn from_request(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::POST, "/v1/model/claude/v1/messages") => Some(Self::ClaudeMessages),
            (&Method::POST, "/v1/model/claude/v1/messages/count_tokens") => Some(Self::ClaudeCount),
            (&Method::POST, "/v1/model/codex/responses") => Some(Self::OpenAiResponses),
            (&Method::GET, "/v1/model/codex/backend-api/wham/config/bundle") => {
                Some(Self::ChatGptBundle)
            }
            (&Method::GET, "/v1/model/codex/backend-api/wham/accounts/check") => {
                Some(Self::ChatGptAccounts)
            }
            (&Method::GET, "/v1/model/codex/backend-api/codex/models") => Some(Self::ChatGptModels),
            (&Method::POST, "/v1/model/codex/backend-api/codex/responses") => {
                Some(Self::ChatGptResponses)
            }
            (&Method::POST, "/v1/git/credential") => Some(Self::GitCredential),
            _ => None,
        }
    }

    pub(crate) fn agent(self) -> Option<Agent> {
        match self {
            Self::ClaudeMessages | Self::ClaudeCount => Some(Agent::Claude),
            Self::GitCredential => None,
            _ => Some(Agent::Codex),
        }
    }

    pub(crate) fn chatgpt(self) -> bool {
        matches!(
            self,
            Self::ChatGptBundle
                | Self::ChatGptAccounts
                | Self::ChatGptModels
                | Self::ChatGptResponses
        )
    }

    pub(crate) fn permits(self, kind: LoginKind) -> bool {
        match self {
            Self::OpenAiResponses => kind == LoginKind::ApiKey,
            route if route.chatgpt() => kind == LoginKind::Token,
            _ => true,
        }
    }

    pub(crate) fn codex_upload(self) -> bool {
        matches!(self, Self::OpenAiResponses | Self::ChatGptResponses)
    }

    /// Whether a successful answer from this route reports model usage.
    pub(crate) fn metered(self) -> bool {
        matches!(
            self,
            Self::ClaudeMessages | Self::OpenAiResponses | Self::ChatGptResponses
        )
    }

    pub(crate) fn upstream_path(self) -> &'static str {
        match self {
            Self::ClaudeMessages => "/v1/messages",
            Self::ClaudeCount => "/v1/messages/count_tokens",
            Self::OpenAiResponses => "/responses",
            Self::ChatGptBundle => "/backend-api/wham/config/bundle",
            Self::ChatGptAccounts => "/backend-api/wham/accounts/check",
            Self::ChatGptModels => "/backend-api/codex/models",
            Self::ChatGptResponses => "/backend-api/codex/responses",
            Self::GitCredential => "/v1/git/credential",
        }
    }

    pub(crate) fn method(self) -> Method {
        match self {
            Self::ChatGptBundle | Self::ChatGptAccounts | Self::ChatGptModels => Method::GET,
            _ => Method::POST,
        }
    }
}
