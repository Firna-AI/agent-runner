//! Authenticate the request before exposing either upstream service.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Request, State as RouterState};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

use crate::git::Grant;
use crate::headers;
use crate::hooks::{self, Reply, RequestHooks, RequestId, RequestStart, Route};
use crate::http::ModelHttp;
use crate::jobs::Jobs;
use crate::login_record::read_model;
use crate::logins::ModelLogin;
use crate::oauth::{OAuth, SelectError};
use crate::proxy;
use crate::refusal::Refusal;
use crate::revocation::{self, RevocationStore, VerifiedToken};
use crate::token::{Keyring, contains_token_marker};
use crate::upload;
use crate::usage::UsageSink;

pub(crate) struct State {
    pub(crate) keys: Keyring,
    pub(crate) http: Arc<dyn ModelHttp>,
    pub(crate) oauth: Arc<OAuth>,
    pub(crate) revocations: Arc<dyn RevocationStore>,
    /// The optional sink for metered answers.
    pub(crate) usage: Option<Arc<dyn UsageSink>>,
    /// The optional calls of the backend at the start and the end of each
    /// model and Git request.
    pub(crate) hooks: Option<Arc<dyn RequestHooks>>,
    pub(crate) jobs: Jobs,
}

/// A current login that passed the forwarding checks after the upload.
pub(crate) struct SelectedModelLogin(ModelLogin);

impl SelectedModelLogin {
    pub(crate) fn into_login(self) -> ModelLogin {
        self.0
    }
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
        let login = self
            .model_record(&verified.claims().login_id, route)
            .await?;
        check_model_login(route, verified, header_kind, &login)?;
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

    async fn select_model(
        &self,
        route: Route,
        verified: &VerifiedToken,
        header_kind: LoginKind,
        observed: &ModelLogin,
    ) -> Result<SelectedModelLogin, Refusal> {
        let id = &verified.claims().login_id;
        let login = match observed.kind() {
            LoginKind::ApiKey => self.model_record(id, route).await?,
            LoginKind::Token => self.select_oauth(id, observed, route, false).await?,
        };
        if login.kind() != observed.kind() {
            return Err(Refusal::InvalidTurn {
                chatgpt: route.chatgpt(),
            });
        }
        check_model_login(route, verified, header_kind, &login)?;
        Ok(SelectedModelLogin(login))
    }

    async fn model_record(&self, id: &str, route: Route) -> Result<ModelLogin, Refusal> {
        read_model(&*self.oauth.store, id)
            .await?
            .ok_or(Refusal::InvalidTurn {
                chatgpt: route.chatgpt(),
            })
    }

    pub(crate) async fn select_oauth(
        &self,
        id: &str,
        observed: &ModelLogin,
        route: Route,
        rejected: bool,
    ) -> Result<ModelLogin, Refusal> {
        match self.oauth.model(id, observed, rejected).await {
            Ok(login) => Ok(login),
            Err(SelectError::Unavailable) => Err(Refusal::Login),
            Err(SelectError::UnknownLogin | SelectError::ChangedKind) => {
                Err(Refusal::InvalidTurn {
                    chatgpt: route.chatgpt(),
                })
            }
        }
    }

    async fn github(&self, verified: &VerifiedToken) -> Result<Response, Refusal> {
        let Some(login_id) = &verified.claims().github_login_id else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let login = self.oauth.github(login_id).await?;
        let mut response = Json(Grant {
            token: login.tokens.access_token,
        })
        .into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(response)
    }
}

fn check_model_login(
    route: Route,
    verified: &VerifiedToken,
    header_kind: LoginKind,
    login: &ModelLogin,
) -> Result<(), Refusal> {
    let kind = login.kind();
    if route.agent().is_some_and(|agent| agent != login.agent)
        || !verified.matches_login(login.agent, kind)
        || !route.permits(kind)
        || (header_kind == LoginKind::ApiKey && kind != LoginKind::ApiKey)
    {
        return Err(Refusal::InvalidTurn {
            chatgpt: route.chatgpt(),
        });
    }
    Ok(())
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
        let revocations = state.revocations.clone();
        state
            .jobs
            .tracker
            .spawn(async move { revocations.revoke(&token).await })
            .await
            .or(Err(Refusal::RevocationStore))?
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
    let (parts, body) = request.into_parts();
    let body = if route == Route::GitCredential {
        Bytes::new()
    } else {
        upload::receive(&parts.headers, body, route.codex_upload()).await?
    };
    let request = RequestStart::new(RequestId::random(), verified.claims().clone(), route, body);
    let admission = hooks::admit(state.hooks.as_ref(), &state.jobs.tracker, &request).await?;
    let reply = async {
        if route == Route::GitCredential {
            return state.github(&verified).await.map(Reply::unmetered);
        }
        let login = state
            .select_model(route, &verified, header_kind, &login)
            .await?;
        proxy::forward(state, login, &request, parts.uri.query(), &parts.headers).await
    }
    .await;
    Ok(admission.answer(reply))
}
