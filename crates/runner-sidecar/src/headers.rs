//! Provider header allowlists and authentication substitution.

use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

use crate::login_record::Access;
use crate::logins::ModelLogin;
use crate::redaction::Mask;
use crate::refusal::Refusal;

const REQUEST: &[&str] = &[
    "accept",
    "content-type",
    "content-encoding",
    "content-language",
    "user-agent",
    "x-app",
    "originator",
    "session-id",
    "thread-id",
    "x-client-request-id",
    "x-codex-beta-features",
    "x-codex-turn-metadata",
    "x-codex-window-id",
];
const CHATGPT_REQUEST: &[&str] = &[
    "version",
    "x-codex-routing-hint",
    "x-codex-turn-state",
    "x-openai-subagent",
];
const RESPONSE: &[&str] = &[
    "content-type",
    "content-encoding",
    "content-language",
    "retry-after",
    "x-should-retry",
    "request-id",
    "x-request-id",
];
const CHATGPT_RESPONSE: &[&str] = &[
    "etag",
    "x-models-etag",
    "x-codex-turn-state",
    "x-reasoning-included",
    "openai-model",
    "x-codex-safety-buffering-enabled",
    "x-codex-safety-buffering-faster-model",
];

pub(crate) fn turn_token(headers: &HeaderMap, allow_api_key: bool) -> Option<(&str, LoginKind)> {
    if allow_api_key && headers.contains_key("x-api-key") {
        return Some((
            single(headers, &HeaderName::from_static("x-api-key"))?,
            LoginKind::ApiKey,
        ));
    }
    let (scheme, token) = single(headers, &header::AUTHORIZATION)?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") || token.is_empty() {
        return None;
    }
    Some((token, LoginKind::Token))
}

fn single<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    if connection_names(headers, name.as_str()) {
        return None;
    }
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    (values.next().is_none()).then_some(value)
}

pub(crate) fn claude_markers(headers: &HeaderMap) -> bool {
    single(headers, &header::USER_AGENT).is_some_and(|agent| agent.starts_with("claude-cli/"))
        && !connection_names(headers, "anthropic-beta")
        && headers
            .get_all("anthropic-beta")
            .iter()
            .filter_map(|entry| entry.to_str().ok())
            .flat_map(|entry| entry.split(','))
            .any(|beta| beta.trim() == "claude-code-20250219")
}

pub(crate) fn upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE) || connection_names(headers, "upgrade")
}

pub(crate) fn upstream(
    incoming: &HeaderMap,
    login: &ModelLogin,
    access: &Access<'_>,
    routing_override: Option<HeaderValue>,
) -> Result<HeaderMap, Refusal> {
    let mut result = HeaderMap::new();
    let claude = login.agent == Agent::Claude;
    let anthropic_key = claude && login.kind() == LoginKind::ApiKey;
    let account_id = login.account_id();
    for (name, value) in incoming {
        let name_text = name.as_str();
        let allowed = REQUEST.contains(&name_text)
            || (account_id.is_some() && CHATGPT_REQUEST.contains(&name_text))
            || (claude
                && ["anthropic-", "x-claude-code-", "x-stainless-"]
                    .into_iter()
                    .any(|prefix| name_text.starts_with(prefix)));
        if !allowed || connection_names(incoming, name_text) {
            continue;
        }
        if anthropic_key && name_text == "anthropic-beta" {
            let beta = value.to_str().or(Err(Refusal::Request))?;
            let filtered = beta
                .split(',')
                .filter(|beta| beta.trim() != "oauth-2025-04-20")
                .collect::<Vec<_>>()
                .join(",");
            if !filtered.trim().is_empty() {
                result.append(
                    name,
                    HeaderValue::from_str(&filtered).or(Err(Refusal::Request))?,
                );
            }
        } else {
            result.append(name, value.clone());
        }
    }
    let (auth_header, value) = if anthropic_key {
        (
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(access.value()),
        )
    } else {
        (
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", access.value())),
        )
    };
    let mut value = value.or(Err(Refusal::Login))?;
    value.set_sensitive(true);
    result.insert(auth_header, value);
    result.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    if let Some(account_id) = account_id {
        let mut account_id = HeaderValue::from_str(account_id).or(Err(Refusal::Login))?;
        account_id.set_sensitive(true);
        result.insert("chatgpt-account-id", account_id);
    }
    if let Some(routing_override) = routing_override {
        result.insert("x-openai-account-routing-override", routing_override);
    }
    Ok(result)
}

pub(crate) fn downstream(headers: &HeaderMap, chatgpt: bool, mask: &Mask) -> HeaderMap {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let field = name.as_str();
            let allowed = RESPONSE.contains(&field)
                || (chatgpt && CHATGPT_RESPONSE.contains(&field))
                || field.starts_with("anthropic-ratelimit-")
                || field.starts_with("x-ratelimit-");
            if !allowed || connection_names(headers, field) || !mask.permits_header_name(field) {
                return None;
            }
            Some((name.clone(), mask.header(value)?))
        })
        .collect()
}

fn connection_names(headers: &HeaderMap, name: &str) -> bool {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|values| values.to_str().ok())
        .flat_map(|values| values.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(name))
}
