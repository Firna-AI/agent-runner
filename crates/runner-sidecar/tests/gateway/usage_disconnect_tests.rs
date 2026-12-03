//! Usage delivery after the agent disconnects from a metered answer.

use std::pin::pin;
use std::task::Poll;

use runner_protocol::turns::Agent;
use serde_json::json;
use tokio::sync::mpsc::error::TryRecvError;

use crate::support::usage::{Endpoint, MeteredGateway, guarded, paused_after_start};

use super::{CLAUDE_SSE, assert_usage, claude_stream_usage, counts, expected};

#[tokio::test]
async fn agent_disconnect_reports_final_usage_after_the_upstream_ends() {
    let (start, tail) = split_after_start();
    let (app, send_tail) = paused_after_start(start);
    let mut fixture = MeteredGateway::start(Endpoint::Claude, app).await;
    fixture
        .disconnect_after_prefix(Endpoint::Claude, start)
        .await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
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
    fixture
        .disconnect_after_prefix(Endpoint::Claude, start)
        .await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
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
