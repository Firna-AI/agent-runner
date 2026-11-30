//! Authenticate the request before exposing either upstream service.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State as RouterState};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::{Json, Router};
use futures_util::future::join_all;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

use crate::git::Grant;
use crate::headers;
use crate::http::ModelHttp;
use crate::logins::{Credential, Logins, ModelLogin};
use crate::oauth::OAuth;
use crate::proxy;
use crate::refusal::Refusal;
use crate::revocation::{self, DenyList};
use crate::route::Route;
use crate::token::{Keyring, Verified, contains_token_marker};
use crate::upload;

pub(crate) struct State {
    pub(crate) keys: Keyring,
    pub(crate) logins: Logins,
    pub(crate) http: Arc<dyn ModelHttp>,
    pub(crate) oauth: Arc<OAuth>,
    pub(crate) revocations: DenyList,
}

impl State {
    pub(crate) fn router(self: Arc<Self>) -> Router {
        Router::new().fallback(dispatch).with_state(self)
    }

    pub(crate) async fn renew(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let models = self
                .logins
                .models
                .values()
                .filter_map(|login| match &login.credential {
                    Credential::OAuth(login) => Some(login),
                    Credential::Key(_) => None,
                });
            join_all(
                models
                    .chain(self.logins.github.values())
                    .map(|login| async {
                        if login.current(&self.oauth).await.is_err() {
                            tracing::warn!("Could not refresh a login");
                        }
                    }),
            )
            .await;
        }
    }

    fn verify(
        &self,
        request: &Request,
        allow_api_key: bool,
        chatgpt: bool,
    ) -> Result<(Verified, LoginKind), Refusal> {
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

    fn authorize(
        &self,
        route: Route,
        request: &Request,
    ) -> Result<(Verified, &ModelLogin), Refusal> {
        let invalid = || Refusal::InvalidTurn {
            chatgpt: route.chatgpt(),
        };
        let (verified, header_kind) = self.verify(
            request,
            route.agent() == Some(Agent::Claude),
            route.chatgpt(),
        )?;
        if route
            .agent()
            .is_some_and(|agent| agent != verified.claims.agent)
        {
            return Err(invalid());
        }
        let login = self
            .logins
            .models
            .get(&verified.claims.login_id)
            .ok_or_else(invalid)?;
        let kind = login.kind();
        verified.check_login(login.agent, kind).or(Err(invalid()))?;
        if !route.permits(kind) || (header_kind == LoginKind::ApiKey && kind != LoginKind::ApiKey) {
            return Err(invalid());
        }
        Ok((verified, login))
    }

    async fn github(&self, verified: Verified) -> Result<Response, Refusal> {
        let Some(login_id) = verified.claims.github_login_id else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let login = self.logins.github.get(&login_id).ok_or(Refusal::Login)?;
        let tokens = login.current(&self.oauth).await?;
        let mut response = Json(Grant {
            token: tokens.access_token.clone(),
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
        state
            .revocations
            .revoke(token)
            .await
            .or(Err(Refusal::RevocationStore))?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let route =
        Route::from_request(request.method(), request.uri().path()).ok_or(Refusal::Route)?;
    if route.agent() == Some(Agent::Claude) && !headers::claude_markers(request.headers()) {
        return Err(Refusal::Client);
    }
    let (verified, login) = state.authorize(route, &request)?;
    if !state
        .revocations
        .permits(&verified, &*state.oauth.clock)
        .await
    {
        return Err(Refusal::InvalidTurn {
            chatgpt: route.chatgpt(),
        });
    }
    if route == Route::GitCredential {
        return state.github(verified).await;
    }
    let (parts, body) = request.into_parts();
    let body = upload::receive(&parts.headers, body, route.codex_upload()).await?;
    proxy::forward(state, login, route, parts.uri.query(), &parts.headers, body).await
}
