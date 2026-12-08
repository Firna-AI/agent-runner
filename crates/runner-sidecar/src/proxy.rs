//! Upstream requests and OAuth retry policy.

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::Response;
use url::Url;

use crate::account;
use crate::endpoint::append;
use crate::headers;
use crate::hooks::{Reply, RequestStart, Route};
use crate::logins::{LoginId, LoginRefusal, ModelCredential, ModelLogin};
use crate::redaction::Mask;
use crate::refusal::Refusal;
use crate::server::{SelectedModelLogin, State};
use crate::usage::MeteredBody;

pub(crate) async fn forward(
    state: &State,
    login: SelectedModelLogin,
    request: &RequestStart,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Result<Reply, Refusal> {
    let login = login.into_login();
    let upstream = &login.endpoint().or(Err(Refusal::Login))?;
    let route = request.route;
    let body = request.body.clone();
    let mut proxy = Proxy {
        state,
        login,
        request,
        headers,
        renewed: false,
    };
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
        let account = proxy.login.account_id().ok_or(Refusal::Login)?;
        let (routing, sanitized) =
            account::read(response, upstream, account, proxy.login.upstream.is_some()).await?;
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
    login: ModelLogin,
    request: &'a RequestStart,
    headers: &'a HeaderMap,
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
        if self.login.oauth_tokens().is_none() {
            let answer = self.call(method, url, upload, routing_override).await?;
            if answer.status() == StatusCode::UNAUTHORIZED {
                self.state.oauth.report_refusal(
                    LoginId::Model(self.request.claims.login_id.clone()),
                    LoginRefusal::Unauthorized,
                );
                if matches!(self.login.credential, ModelCredential::FixedToken(_)) {
                    return Err(Refusal::Login);
                }
            }
            return Ok(answer);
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
        let login_id = &self.request.claims.login_id;
        if self.renewed {
            self.state.oauth.reject(login_id, &self.login).await;
            return Err(Refusal::Upstream);
        }
        self.renewed = true;
        self.login = self
            .state
            .select_oauth(login_id, &self.login, route, true)
            .await?;
        if !may_replay {
            return Err(Refusal::Upstream);
        }
        let answer = self
            .call(method, url, Bytes::new(), routing_override)
            .await?;
        if answer.status() == StatusCode::UNAUTHORIZED {
            self.state.oauth.reject(login_id, &self.login).await;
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
        *request.headers_mut() = headers::upstream(self.headers, &self.login, routing_override)?;
        Ok(self.state.http.send(url, request).await?)
    }

    fn answer(&self, route: Route, response: Response) -> Result<Reply, Refusal> {
        let (mut parts, body) = response.into_parts();
        let success = parts.status.is_success();
        if !success && account::encoded(&parts.headers) {
            return Err(Refusal::Upstream);
        }
        let mask = Mask::new(&self.login)?;
        let downstream = headers::downstream(&parts.headers, route.chatgpt(), &mask);
        let (body, records_usage) = if !success {
            (mask.body(body), false)
        } else if let Some(sink) = &self.state.usage
            && route.metered()
            && sink.meters(&self.request.claims.login_id)
        {
            MeteredBody::wrap(
                body,
                &parts.headers,
                &self.request.claims,
                self.request.id,
                sink.clone(),
                self.state.jobs.clone(),
            )
        } else {
            (body, false)
        };
        parts.headers = downstream;
        Ok(Reply {
            response: Response::from_parts(parts, body),
            records_usage,
        })
    }
}
