//! Authenticate the request before exposing either upstream service.

use std::sync::Arc;

use axum::extract::{Request, State as RouterState};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

use crate::git::Grant;
use crate::headers;
use crate::http::ModelHttp;
use crate::login_record::{read_github, read_model};
use crate::logins::{LoginId, ModelLogin};
use crate::oauth::OAuth;
use crate::oauth::provider::RefreshRequest;
use crate::proxy;
use crate::refusal::Refusal;
use crate::revocation::{self, RevocationStore, VerifiedToken};
use crate::route::Route;
use crate::token::{Keyring, contains_token_marker};
use crate::upload;

pub(crate) struct State {
    pub(crate) keys: Keyring,
    pub(crate) http: Arc<dyn ModelHttp>,
    pub(crate) oauth: Arc<OAuth>,
    pub(crate) revocations: Arc<dyn RevocationStore>,
}

impl State {
    pub(crate) fn router(self: Arc<Self>) -> Router {
        Router::new().fallback(dispatch).with_state(self)
    }

    fn verify(
        &self,
        request: &Request,
        allow_api_key: bool,
        chatgpt: bool,
    ) -> Result<(VerifiedToken, LoginKind), Refusal> {
        let invalid = || Refusal::InvalidTurn { chatgpt };
        let (token, header_kind) =
            headers::turn_token(request.headers(), allow_api_key).ok_or_else(invalid)?;
        if request.uri().query().is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(name, value)| contains_token_marker(&name) || contains_token_marker(&value))
        }) {
            return Err(invalid());
        }
        let now = self.oauth.clock.now().ok_or_else(invalid)?;
        Ok((
            self.keys.verify(token, now).or(Err(invalid()))?,
            header_kind,
        ))
    }

    async fn authorize(
        &self,
        route: Route,
        verified: &VerifiedToken,
        header_kind: LoginKind,
    ) -> Result<ModelLogin, Refusal> {
        let invalid = || Refusal::InvalidTurn {
            chatgpt: route.chatgpt(),
        };
        if route
            .agent()
            .is_some_and(|agent| agent != verified.claims().agent)
        {
            return Err(invalid());
        }
        let login = read_model(&*self.oauth.store, &verified.claims().login_id)
            .await?
            .ok_or_else(invalid)?;
        let kind = login.kind();
        if !verified.matches_login(login.agent, kind)
            || !route.permits(kind)
            || (header_kind == LoginKind::ApiKey && kind != LoginKind::ApiKey)
        {
            return Err(invalid());
        }
        if !matches!(self.revocations.permits(verified).await, Ok(true))
            || self
                .oauth
                .clock
                .now()
                .is_none_or(|now| now >= verified.claims().exp)
        {
            return Err(invalid());
        }
        Ok(login)
    }

    async fn github(&self, verified: &VerifiedToken) -> Result<Response, Refusal> {
        let Some(login_id) = &verified.claims().github_login_id else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let login = read_github(&*self.oauth.store, login_id)
            .await?
            .ok_or(Refusal::Login)?;
        let spec = RefreshRequest::github(&login).or(Err(Refusal::Login))?;
        let tokens = self
            .oauth
            .current(&LoginId::GitHub(login_id.clone()), &spec, &login.tokens)
            .await?;
        let mut response = Json(Grant {
            token: tokens.access_token,
        })
        .into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(response)
    }
}

async fn dispatch(RouterState(state): RouterState<Arc<State>>, request: Request) -> Response {
    match handle(&state, request).await {
        Ok(answer) => answer,
        Err(error) => error.response(),
    }
}

async fn handle(state: &State, request: Request) -> Result<Response, Refusal> {
    if headers::upgrade(request.headers()) {
        return Err(Refusal::Route);
    }
    if request.method() == Method::POST && request.uri().path() == revocation::PATH {
        let (token, _) = state.verify(&request, false, false)?;
        revocation::revoke(state.revocations.clone(), token)
            .await
            .or(Err(Refusal::RevocationStore))?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let route =
        Route::from_request(request.method(), request.uri().path()).ok_or(Refusal::Route)?;
    if route.agent() == Some(Agent::Claude) && !headers::claude_markers(request.headers()) {
        return Err(Refusal::Client);
    }
    let (verified, header_kind) = state.verify(
        &request,
        route.agent() == Some(Agent::Claude),
        route.chatgpt(),
    )?;
    let login = state.authorize(route, &verified, header_kind).await?;
    if route == Route::GitCredential {
        return state.github(&verified).await;
    }
    let (parts, body) = request.into_parts();
    let body = upload::receive(&parts.headers, body, route.codex_upload()).await?;
    proxy::forward(
        state,
        &verified.claims().login_id,
        &login,
        route,
        parts.uri.query(),
        &parts.headers,
        body,
    )
    .await
}
