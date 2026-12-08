//! Allowlisted paths and methods at the gateway boundary.

use axum::http::Method;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

/// A model or Git route of the gateway. Each path is relative to the base
/// that serves the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Route {
    /// `POST /v1/model/claude/v1/messages`: a Claude message.
    ClaudeMessages,
    /// `POST /v1/model/claude/v1/messages/count_tokens`: a Claude count of
    /// the input tokens of a planned message.
    ClaudeCountTokens,
    /// `POST /v1/model/codex/responses`: a Codex response with an OpenAI API
    /// key.
    OpenAiResponses,
    /// `GET /v1/model/codex/backend-api/wham/config/bundle`: the Codex
    /// settings bundle of a ChatGPT sign-in.
    ChatGptBundle,
    /// `GET /v1/model/codex/backend-api/wham/accounts/check`: the account
    /// check of a ChatGPT sign-in.
    ChatGptAccounts,
    /// `GET /v1/model/codex/backend-api/codex/models`: the Codex model list
    /// of a ChatGPT sign-in.
    ChatGptModels,
    /// `POST /v1/model/codex/backend-api/codex/responses`: a Codex response
    /// with a ChatGPT sign-in.
    ChatGptResponses,
    /// `POST /v1/git/credential`: a GitHub token for Git.
    GitCredential,
}

impl Route {
    pub(crate) fn from_request(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::POST, "/v1/model/claude/v1/messages") => Some(Self::ClaudeMessages),
            (&Method::POST, "/v1/model/claude/v1/messages/count_tokens") => {
                Some(Self::ClaudeCountTokens)
            }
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
            Self::ClaudeMessages | Self::ClaudeCountTokens => Some(Agent::Claude),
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

    /// Whether a successful answer of this route gives a usage record, for
    /// a login that the usage sink meters.
    pub fn metered(self) -> bool {
        matches!(
            self,
            Self::ClaudeMessages | Self::OpenAiResponses | Self::ChatGptResponses
        )
    }

    pub(crate) fn upstream_path(self) -> &'static str {
        match self {
            Self::ClaudeMessages => "/v1/messages",
            Self::ClaudeCountTokens => "/v1/messages/count_tokens",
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
