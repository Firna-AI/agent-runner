//! The end call of a request that the agent leaves, and the shutdown wait
//! for the hook calls.

use axum::Router;
use axum::http::StatusCode;
use runner_sidecar::hooks::RequestEnd;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

use crate::support::hooks::{HookedGateway, leave_at};
use crate::support::usage::guarded;
use crate::support::{Server, api_key_logins};

use super::{claude, codex, recording_upstream};

#[tokio::test]
async fn agent_that_leaves_while_the_upstream_holds_the_headers_gets_an_end_with_no_status() {
    let (observed, mut received) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move || {
        let observed = observed.clone();
        async move {
            observed.send(()).unwrap();
            std::future::pending::<StatusCode>().await
        }
    }))
    .await;
    let mut fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    leave_at(claude(&fixture, "/v1/messages").send(), received.recv()).await;
    guarded(fixture.drops.recv()).await.unwrap();
    let finished = fixture.finish().await;
    let [started] = finished.starts.try_into().unwrap();
    assert_eq!(finished.ends, [RequestEnd::new(started.id, None, false)]);
    assert_eq!(finished.records, []);
}

#[tokio::test]
async fn start_runs_to_its_end_when_the_agent_leaves_and_then_ends_with_no_status() {
    let (upstream, mut received) = recording_upstream(StatusCode::OK, "{}").await;
    let mut fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    let release_start = fixture.hooks.hold_next_start();
    let release_end = fixture.hooks.hold_next_end();
    let started = leave_at(codex(&fixture).send(), fixture.starts.recv())
        .await
        .unwrap();
    guarded(fixture.drops.recv()).await.unwrap();
    let (end, finished) = fixture
        .finish_held_start_and_end(release_start, release_end)
        .await;
    assert_eq!(end, RequestEnd::new(started.id, None, false));
    assert_eq!(finished.starts, []);
    assert_eq!(finished.ends, []);
    assert_eq!(received.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn finish_waits_for_a_started_end_call() {
    let (upstream, _received) = recording_upstream(StatusCode::OK, "{}").await;
    let mut fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    let release = fixture.hooks.hold_next_end();
    let reply = guarded(codex(&fixture).send()).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let end = guarded(fixture.ends.recv()).await.unwrap();
    let finished = fixture.finish_held(release).await;
    let [started] = finished.starts.try_into().unwrap();
    assert_eq!(end, RequestEnd::new(started.id, Some(StatusCode::OK), true));
    assert_eq!(finished.ends, []);
}
