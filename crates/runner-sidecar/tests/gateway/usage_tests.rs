//! Usage reports from the embedded gateway over loopback HTTP.

use std::pin::pin;
use std::task::Poll;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use futures_util::{StreamExt as _, stream};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_sidecar::usage::{ModelUsage, TokenUsage};
use tokio::sync::mpsc::error::TryRecvError;

use super::support::usage::{Endpoint, MeteredGateway, guarded};

const CLAUDE_SSE: &str = include_str!("../fixtures/usage/claude.sse");
const CLAUDE_JSON: &str = include_str!("../fixtures/usage/claude.json");
const OPENAI_SSE: &str = include_str!("../fixtures/usage/openai.sse");
const OPENAI_JSON: &str = include_str!("../fixtures/usage/openai.json");
const CHATGPT_SSE: &str = include_str!("../fixtures/usage/chatgpt.sse");

#[tokio::test]
async fn claude_stream_reports_cumulative_usage_and_forwards_the_fixture() {
    assert_answer(
        Endpoint::Claude,
        "text/event-stream",
        CLAUDE_SSE,
        expected(
            Agent::Claude,
            "claude-haiku-4-5",
            claude_stream_counts(),
            false,
        ),
    )
    .await;
}

#[tokio::test]
async fn openai_stream_reads_usage_after_the_repeated_output() {
    assert_answer(
        Endpoint::OpenAi,
        "text/event-stream",
        OPENAI_SSE,
        expected(
            Agent::Codex,
            "gpt-5.4",
            counts(1300, 980, Some(1024), Some(128), None),
            false,
        ),
    )
    .await;
}

#[tokio::test]
async fn chatgpt_stream_reports_usage_from_an_incomplete_response_event() {
    assert_answer(
        Endpoint::ChatGpt,
        "text/event-stream",
        CHATGPT_SSE,
        expected(
            Agent::Codex,
            "gpt-5.4",
            counts(2048, 8, Some(1024), None, None),
            false,
        ),
    )
    .await;
}

#[tokio::test]
async fn claude_json_preserves_absent_counts_and_forwards_the_fixture() {
    assert_answer(
        Endpoint::Claude,
        "application/json",
        CLAUDE_JSON,
        expected(
            Agent::Claude,
            "claude-haiku-4-5",
            counts(19, 5, None, None, None),
            false,
        ),
    )
    .await;
}

#[tokio::test]
async fn openai_json_reports_zero_cache_reads_and_forwards_the_fixture() {
    assert_answer(
        Endpoint::OpenAi,
        "application/json; charset=utf-8",
        OPENAI_JSON,
        expected(Agent::Codex, "gpt-5.4-mini", openai_json_counts(), false),
    )
    .await;
}

#[tokio::test]
async fn stream_ending_before_its_terminal_event_reports_partial_counts() {
    let (prefix, _) = CLAUDE_SSE.split_once("event: message_stop").unwrap();
    assert_answer(
        Endpoint::Claude,
        "text/event-stream",
        prefix,
        expected(
            Agent::Claude,
            "claude-haiku-4-5",
            claude_stream_counts(),
            true,
        ),
    )
    .await;
}

#[tokio::test]
async fn agent_disconnect_reports_partial_usage_already_received() {
    let start = &CLAUDE_SSE[..CLAUDE_SSE.find("\n\n").unwrap() + 2];
    let app = Router::new().fallback(move || async move {
        let first = Ok::<_, std::io::Error>(Bytes::from_static(start.as_bytes()));
        let events = stream::iter([first]).chain(stream::pending());
        (
            [("content-type", "text/event-stream")],
            Body::from_stream(events),
        )
    });
    let mut fixture = MeteredGateway::start(Endpoint::Claude, app).await;
    {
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
    assert_eq!(
        fixture.finish().await,
        [expected(
            Agent::Claude,
            "claude-haiku-4-5",
            counts(7, 1, Some(4), Some(44), Some(30)),
            true,
        )]
    );
}

#[tokio::test]
async fn failed_sink_call_preserves_the_answer_and_the_next_request() {
    let fixture =
        MeteredGateway::start(Endpoint::OpenAi, upstream("application/json", OPENAI_JSON)).await;
    fixture.sink.fail_next();
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    let usage = expected(Agent::Codex, "gpt-5.4-mini", openai_json_counts(), false);
    assert_eq!(fixture.finish().await, [usage.clone(), usage]);
}

#[tokio::test]
async fn non_successful_answers_and_count_tokens_emit_no_usage() {
    let app = Router::new().fallback(|request: Request| async move {
        let (status, body) = match request.uri().path() {
            "/v1/messages" => (StatusCode::TOO_MANY_REQUESTS, r#"{"type":"error"}"#),
            "/v1/messages/count_tokens" => (StatusCode::OK, r#"{"input_tokens":12}"#),
            _ => (StatusCode::NOT_FOUND, ""),
        };
        (status, [("content-type", "application/json")], body)
    });
    let fixture = MeteredGateway::start(Endpoint::Claude, app).await;
    let reply = guarded(fixture.request(Endpoint::Claude).send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(guarded(reply.text()).await.unwrap(), r#"{"type":"error"}"#);
    assert_forwarded(&fixture, Endpoint::ClaudeCount, r#"{"input_tokens":12}"#).await;
    assert_eq!(fixture.finish().await, []);
}

#[tokio::test]
async fn empty_successful_answer_reports_one_partial_record() {
    let app = Router::new().fallback(|| async { StatusCode::NO_CONTENT });
    let fixture = MeteredGateway::start(Endpoint::OpenAi, app).await;
    let reply = guarded(fixture.request(Endpoint::OpenAi).send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::NO_CONTENT);
    assert_eq!(guarded(reply.bytes()).await.unwrap(), Bytes::new());

    let mut usage = ModelUsage::new(
        TurnId::new("metered-turn").unwrap(),
        "fixture-login".to_owned(),
        Agent::Codex,
    );
    usage.partial = true;
    assert_eq!(fixture.finish().await, [usage]);
}

#[tokio::test]
async fn finish_waits_for_a_sink_even_after_forwarding_the_full_answer() {
    let mut fixture =
        MeteredGateway::start(Endpoint::OpenAi, upstream("application/json", OPENAI_JSON)).await;
    let release = fixture.sink.hold_next();
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    assert_eq!(
        guarded(fixture.records.recv()).await,
        Some(expected(
            Agent::Codex,
            "gpt-5.4-mini",
            openai_json_counts(),
            false
        )),
    );
    guarded(fixture.sidecar.stop()).await;
    let mut finish = pin!(fixture.gateway.finish());
    assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
    release.send(()).unwrap();
    guarded(finish).await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
}

fn expected(agent: Agent, model: &str, tokens: TokenUsage, partial: bool) -> ModelUsage {
    let mut usage = ModelUsage::new(
        TurnId::new("metered-turn").unwrap(),
        "fixture-login".to_owned(),
        agent,
    );
    usage.model = Some(model.to_owned());
    usage.tokens = tokens;
    usage.partial = partial;
    usage
}

fn claude_stream_counts() -> TokenUsage {
    counts(11, 9, Some(8), Some(44), Some(30))
}

fn openai_json_counts() -> TokenUsage {
    counts(22, 12, Some(0), None, None)
}

fn counts(
    input: u64,
    output: u64,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_write_1h: Option<u64>,
) -> TokenUsage {
    let mut counts = TokenUsage::default();
    counts.input = Some(input);
    counts.output = Some(output);
    counts.cache_read = cache_read;
    counts.cache_write = cache_write;
    counts.cache_write_1h = cache_write_1h;
    counts
}

fn upstream(media: &'static str, bytes: &'static str) -> Router {
    Router::new().fallback(move || async move { ([("content-type", media)], bytes) })
}

async fn assert_answer(
    endpoint: Endpoint,
    media: &'static str,
    bytes: &'static str,
    usage: ModelUsage,
) {
    let fixture = MeteredGateway::start(endpoint, upstream(media, bytes)).await;
    assert_forwarded(&fixture, endpoint, bytes).await;
    assert_eq!(fixture.finish().await, [usage]);
}

async fn assert_forwarded(fixture: &MeteredGateway, endpoint: Endpoint, bytes: &str) {
    let reply = guarded(fixture.request(endpoint).send()).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(guarded(reply.bytes()).await.unwrap(), bytes.as_bytes());
}
