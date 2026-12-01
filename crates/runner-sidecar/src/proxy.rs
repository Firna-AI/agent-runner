//! Upstream requests and OAuth retry policy.

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::Response;
use url::Url;

use crate::account;
use crate::endpoint::append;
use crate::headers;
use crate::login_record::{Access, Credential};
use crate::logins::{LoginId, ModelLogin};
use crate::redaction::Mask;
use crate::refusal::Refusal;
use crate::route::Route;
use crate::server::State;

pub(crate) async fn forward(
    state: &State,
    login_id: &str,
    login: &ModelLogin,
    route: Route,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Response, Refusal> {
    let credential = login.credential().or(Err(Refusal::Login))?;
    let access = match &credential {
        Credential::ApiKey(key) => Access::Key(key),
        Credential::OAuth(request, observed) => {
            let id = LoginId::Model(login_id.to_owned());
            let tokens = state.oauth.current(&id, request, observed).await?;
            Access::OAuth {
                id,
                request,
                tokens,
            }
        }
    };
    let mut proxy = Proxy {
        state,
        login,
        headers,
        access,
        renewed: false,
    };
    let upstream = &login.endpoint().or(Err(Refusal::Login))?;
    let mut override_header = None;
    let mut destination = upstream.clone();
    if matches!(route, Route::ChatGptAccounts | Route::ChatGptResponses) {
        let direct = route == Route::ChatGptAccounts;
        let (query, upload) = if direct {
            (query, body.clone())
        } else {
            (None, Bytes::new())
        };
        let response = proxy
            .send(Route::ChatGptAccounts, upstream, query, upload, None)
            .await?;
        if !response.status().is_success() {
            return proxy.answer(route, response);
        }
        let account = login.account_id().ok_or(Refusal::Login)?;
        let (routing, sanitized) =
            account::read(response, upstream, account, login.upstream.is_some()).await?;
        if direct {
            return proxy.answer(route, sanitized);
        }
        destination = routing.upstream;
        override_header = routing.constraint;
    }
    let response = proxy
        .send(route, &destination, query, body, override_header)
        .await?;
    proxy.answer(route, response)
}

struct Proxy<'a> {
    state: &'a State,
    login: &'a ModelLogin,
    headers: &'a HeaderMap,
    access: Access<'a>,
    renewed: bool,
}

impl Proxy<'_> {
    async fn send(
        &mut self,
        route: Route,
        base: &Url,
        query: Option<&str>,
        upload: Bytes,
        routing_override: Option<HeaderValue>,
    ) -> Result<Response, Refusal> {
        let url = append(base, route.upstream_path(), query);
        let method = route.method();
        let may_replay = method == axum::http::Method::GET && upload.is_empty();
        if matches!(self.access, Access::Key(_)) {
            return self.call(method, url, upload, routing_override).await;
        }
        {
            let answer = self
                .call(
                    method.clone(),
                    url.clone(),
                    upload,
                    routing_override.clone(),
                )
                .await?;
            if answer.status() != StatusCode::UNAUTHORIZED {
                return Ok(answer);
            }
        }
        let Access::OAuth {
            id,
            request,
            tokens,
        } = &mut self.access
        else {
            return Err(Refusal::Upstream);
        };
        let oauth = &self.state.oauth;
        if self.renewed {
            oauth.reject(id, tokens).await;
            return Err(Refusal::Upstream);
        }
        self.renewed = true;
        *tokens = oauth.refresh_after_rejection(id, request, tokens).await?;
        if !may_replay {
            return Err(Refusal::Upstream);
        }
        let answer = self
            .call(method, url, Bytes::new(), routing_override)
            .await?;
        if answer.status() == StatusCode::UNAUTHORIZED {
            if let Access::OAuth { id, tokens, .. } = &self.access {
                oauth.reject(id, tokens).await;
            }
            return Err(Refusal::Upstream);
        }
        Ok(answer)
    }

    async fn call(
        &self,
        method: axum::http::Method,
        url: Url,
        upload: Bytes,
        routing_override: Option<HeaderValue>,
    ) -> Result<Response, Refusal> {
        let mut request = Request::new(upload);
        *request.method_mut() = method;
        *request.headers_mut() =
            headers::upstream(self.headers, self.login, &self.access, routing_override)?;
        Ok(self.state.http.send(url, request).await?)
    }

    fn answer(&self, route: Route, response: Response) -> Result<Response, Refusal> {
        let (mut parts, body) = response.into_parts();
        let success = parts.status.is_success();
        if !success && account::encoded(&parts.headers) {
            return Err(Refusal::Upstream);
        }
        let mask = Mask::new(self.login, &self.access)?;
        parts.headers = headers::downstream(&parts.headers, route.chatgpt(), &mask);
        let body = if success { body } else { mask.body(body) };
        Ok(Response::from_parts(parts, body))
    }
}
