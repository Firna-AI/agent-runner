//! Usage delivery after the agent disconnects from a metered answer.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use futures_util::{StreamExt as _, stream};
use runner_protocol::turns::Agent;
use serde_json::json;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::oneshot;

use crate::support::usage::{Endpoint, MeteredGateway, guarded};

use super::{CLAUDE_SSE, assert_usage, claude_stream_usage, counts, expected};

#[tokio::test]
async fn agent_disconnect_reports_final_usage_after_the_upstream_ends() {
    let (start, tail) = split_after_start();
    let (app, send_tail) = paused_after_start(start);
    let mut fixture = MeteredGateway::start(Endpoint::Claude, app).await;
    disconnect_after_start(&mut fixture, start).await;
    guarded(fixture.sidecar.stop()).await;
    let sent = send_tail.send(tail.as_bytes());

    let usage = claude_stream_usage(false);
    assert_usage(guarded(fixture.records.recv()).await.unwrap(), &usage);
    assert_eq!(sent, Ok(()));
    guarded(fixture.gateway.finish()).await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn finish_stops_a_stalled_read_after_disconnect_and_reports_start_usage() {
    let (start, _) = split_after_start();
    let (app, _withheld_tail) = paused_after_start(start);
    let mut fixture = MeteredGateway::start(Endpoint::Claude, app).await;
    let release = fixture.sink.hold_next();
    disconnect_after_start(&mut fixture, start).await;
    guarded(fixture.sidecar.stop()).await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
    let mut finish = pin!(fixture.gateway.finish());
    assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);

    let usage = expected(
        Agent::Claude,
        "claude-haiku-4-5",
        counts(7, 1, Some(4), Some(44), Some(30)),
        json!({
            "input_tokens": 7,
            "output_tokens": 1,
            "cache_read_input_tokens": 4,
            "cache_creation_input_tokens": 44,
            "cache_creation": {"ephemeral_5m_input_tokens": 14, "ephemeral_1h_input_tokens": 30}
        }),
        true,
    );
    assert_usage(guarded(fixture.records.recv()).await.unwrap(), &usage);
    assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
    release.send(()).unwrap();
    guarded(finish).await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
}

fn split_after_start() -> (&'static str, &'static str) {
    CLAUDE_SSE.split_at(CLAUDE_SSE.find("\n\n").unwrap() + 2)
}

fn paused_after_start(start: &'static str) -> (Router, oneshot::Sender<&'static [u8]>) {
    let (send_tail, tail) = oneshot::channel();
    let tail = Arc::new(Mutex::new(Some(tail)));
    let app = Router::new().fallback(move || {
        let tail = tail.lock().unwrap().take().unwrap();
        async move {
            let first = Ok(Bytes::from_static(start.as_bytes()));
            let rest = stream::once(async move { tail.await.map(Bytes::from_static) });
            let events = stream::iter([first]).chain(rest);
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
        }
    });
    (app, send_tail)
}

async fn disconnect_after_start(fixture: &mut MeteredGateway, start: &str) {
    let mut reply = guarded(fixture.request(Endpoint::Claude).send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let mut seen = Vec::new();
    while seen.len() < start.len() {
        let bytes = guarded(reply.chunk()).await.unwrap().unwrap();
        seen.extend_from_slice(&bytes);
    }
    assert_eq!(seen, start.as_bytes());
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
}
