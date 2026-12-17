//! Preserve the gateway wire form and omit gateway fields for a machine turn.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sensitive::SensitiveString;

use super::{
    AccountClaims, GatewayCredential, LoginKind, PromptCacheTtl, TurnCredential, TurnLoginKind,
};

/// Field order for encoding a turn credential.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "Input")]
pub(super) struct WireCredential {
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<SensitiveString>,
    login_kind: TurnLoginKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<AccountClaims>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_ttl: Option<PromptCacheTtl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_credential_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "loginKind", rename_all = "kebab-case")]
enum Input {
    Token(GatewayFields),
    ApiKey(GatewayFields),
    Machine,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GatewayFields {
    gateway_url: Option<String>,
    token: Option<SensitiveString>,
    account: Option<AccountClaims>,
    prompt_cache_ttl: Option<PromptCacheTtl>,
    git_credential_url: Option<String>,
}

impl From<Input> for WireCredential {
    fn from(input: Input) -> Self {
        let (login_kind, gateway) = match input {
            Input::Token(fields) => (TurnLoginKind::Token, fields),
            Input::ApiKey(fields) => (TurnLoginKind::ApiKey, fields),
            Input::Machine => (TurnLoginKind::Machine, GatewayFields::default()),
        };
        Self {
            login_kind,
            gateway_url: gateway.gateway_url,
            token: gateway.token,
            account: gateway.account,
            prompt_cache_ttl: gateway.prompt_cache_ttl,
            git_credential_url: gateway.git_credential_url,
        }
    }
}

/// A gateway credential lacks a URL or a token.
#[derive(Debug, Error)]
#[error("[runner-protocol/credentials] gateway credentials require a URL and a token")]
pub(super) struct InvalidGatewayCredential;

impl TryFrom<WireCredential> for TurnCredential {
    type Error = InvalidGatewayCredential;

    fn try_from(wire: WireCredential) -> Result<Self, Self::Error> {
        let login_kind = match wire.login_kind {
            TurnLoginKind::Token => LoginKind::Token,
            TurnLoginKind::ApiKey => LoginKind::ApiKey,
            TurnLoginKind::Machine => return Ok(Self::Machine),
        };
        Ok(Self::Gateway(GatewayCredential {
            gateway_url: wire.gateway_url.ok_or(InvalidGatewayCredential)?,
            token: wire.token.ok_or(InvalidGatewayCredential)?,
            login_kind,
            account: wire.account,
            prompt_cache_ttl: wire.prompt_cache_ttl,
            git_credential_url: wire.git_credential_url,
        }))
    }
}

impl From<TurnCredential> for WireCredential {
    fn from(credential: TurnCredential) -> Self {
        match credential {
            TurnCredential::Gateway(gateway) => Self {
                gateway_url: Some(gateway.gateway_url),
                token: Some(gateway.token),
                login_kind: gateway.login_kind.into(),
                account: gateway.account,
                prompt_cache_ttl: gateway.prompt_cache_ttl,
                git_credential_url: gateway.git_credential_url,
            },
            TurnCredential::Machine => Input::Machine.into(),
        }
    }
}
