//! A later store record must never be paired with earlier OAuth settings.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{LoginId, LoginStore, ModelCredential};
use tokio::sync::{mpsc, oneshot};

use super::assert_error;
use super::oauth_tests::rotation;
use super::store_login_tests::claude_request;
use super::support::stores::{LOGIN, MemoryLogins, MemoryRevocations, embedded, oauth_login, turn};
use super::support::{FUTURE, Server, client};

#[tokio::test]
async fn a_login_replaced_during_refresh_keeps_its_credentials_and_upstream() {
    let (refreshing, started) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let exchange = Arc::new(Mutex::new(Some((refreshing, released))));
    let old_requests = Arc::new(AtomicUsize::new(0));
    let old = Server::start(
        Router::new()
            .route(
                "/refresh",
                post(move || {
                    let (refreshing, released) = exchange.lock().unwrap().take().unwrap();
                    async move {
                        refreshing.send(()).unwrap();
                        released.await.unwrap();
                        Json(rotation("old-rotated-access", "old-rotated-refresh"))
                    }
                }),
            )
            .fallback({
                let old_requests = old_requests.clone();
                move || {
                    let old_requests = old_requests.clone();
                    async move {
                        old_requests.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                }
            }),
    )
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&old, 0));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "replaced-login");
    let client = client();
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let pending = tokio::spawn(claude_request(&client, &sidecar, &turn).send());
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();

    let (new_requests, mut received) = mpsc::unbounded_channel();
    let replacement = Server::start(Router::new().fallback(move |headers: HeaderMap| {
        let new_requests = new_requests.clone();
        async move {
            new_requests
                .send(headers[header::AUTHORIZATION].clone())
                .unwrap();
            StatusCode::OK
        }
    }))
    .await;
    let mut updated = oauth_login(&replacement, FUTURE);
    let ModelCredential::OAuth { tokens, .. } = &mut updated.credential else {
        panic!("expected an OAuth login");
    };
    tokens.access_token = SensitiveString::new("replacement-access");
    tokens.refresh_token = SensitiveString::new("replacement-refresh");
    logins.insert(updated);
    release.send(()).unwrap();

    let response = pending.await.unwrap().unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "superseded refresh",
    )
    .await;
    assert_eq!(old_requests.load(Ordering::Relaxed), 0);
    assert_eq!(
        logins.saved_tokens().refresh_token,
        SensitiveString::new("replacement-refresh")
    );
    let response = claude_request(&client, &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(received.try_recv().unwrap(), "Bearer replacement-access");
}

#[tokio::test]
async fn a_login_changed_while_waiting_for_the_right_is_refused() {
    let old_requests = Arc::new(AtomicUsize::new(0));
    let old = Server::start(Router::new().fallback({
        let requests = old_requests.clone();
        move || {
            let requests = requests.clone();
            async move {
                requests.fetch_add(1, Ordering::Relaxed);
                StatusCode::OK
            }
        }
    }))
    .await;
    let new = Server::start(Router::new().fallback(|| async { StatusCode::OK })).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&old, 0));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "changed-login");
    let id = LoginId::Model(LOGIN.to_owned());
    let request = {
        let _right = logins.lock_tokens(&id).await.unwrap();
        let (entered, _) = logins.notify_next_lock(id);
        #[expect(
            clippy::disallowed_methods,
            reason = "the test sends a client request beside the gateway"
        )]
        let request = tokio::spawn(claude_request(&client(), &sidecar, &turn).send());
        tokio::time::timeout(Duration::from_secs(10), entered)
            .await
            .unwrap()
            .unwrap();
        logins.insert(oauth_login(&new, FUTURE));
        request
    };
    assert_error(
        request.await.unwrap().unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "changed routing while waiting",
    )
    .await;
    assert_eq!(old_requests.load(Ordering::Relaxed), 0);
}
