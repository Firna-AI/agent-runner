//! Usage reports from the embedded gateway over loopback HTTP.

use std::pin::pin;
use std::task::Poll;

use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::http::StatusCode;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_sidecar::hooks::RequestId;
use runner_sidecar::usage::{ModelUsage, TokenUsage};
use serde_json::{Value, json};
use tokio::sync::mpsc::error::TryRecvError;

use super::support::usage::{Endpoint, MeteredGateway, assert_forwarded, guarded, upstream};

#[path = "usage_disconnect_tests.rs"]
mod disconnect_tests;

const CLAUDE_SSE: &str = include_str!("../fixtures/usage/claude.sse");
const CLAUDE_JSON: &str = include_str!("../fixtures/usage/claude.json");
const OPENAI_SSE: &str = include_str!("../fixtures/usage/openai.sse");
const OPENAI_JSON: &str = include_str!("../fixtures/usage/openai.json");
const CHATGPT_SSE: &str = include_str!("../fixtures/usage/chatgpt.sse");
/// The request ID of each expected record. These tests leave the ID
/// unchecked. The hooks tests check it.
const UNCHECKED_REQUEST: RequestId = RequestId::from_u128(0);

#[tokio::test]
async fn claude_stream_reports_cumulative_usage_and_forwards_the_fixture() {
    assert_answer(
        Endpoint::Claude,
        "text/event-stream",
        CLAUDE_SSE,
        claude_stream_usage(false),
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
            json!({
                "input_tokens": 1300,
                "input_tokens_details": {"cached_tokens": 1024, "cache_write_tokens": 128},
                "output_tokens": 980,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 2280
            }),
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
            json!({
                "input_tokens": 2048,
                "input_tokens_details": {"cached_tokens": 1024},
                "output_tokens": 8,
                "output_tokens_details": {"reasoning_tokens": 4},
                "total_tokens": 2056
            }),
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
            json!({"input_tokens": 19, "output_tokens": 5}),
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
        openai_json_usage(),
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
        claude_stream_usage(true),
    )
    .await;
}

#[tokio::test]
async fn failed_sink_call_preserves_the_answer_and_the_next_request() {
    let fixture =
        MeteredGateway::start(Endpoint::OpenAi, upstream("application/json", OPENAI_JSON)).await;
    fixture.sink.fail_next();
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    let usage = openai_json_usage();
    let [first, second] = fixture.finish().await.try_into().unwrap();
    assert_ne!(first.request_id, second.request_id);
    assert_usage(first, &usage);
    assert_usage(second, &usage);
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
        UNCHECKED_REQUEST,
    );
    usage.partial = true;
    let [mut record] = fixture.finish().await.try_into().unwrap();
    record.request_id = UNCHECKED_REQUEST;
    assert_eq!(record, usage);
}

#[tokio::test]
async fn finish_waits_for_a_sink_even_after_forwarding_the_full_answer() {
    let mut fixture =
        MeteredGateway::start(Endpoint::OpenAi, upstream("application/json", OPENAI_JSON)).await;
    let release = fixture.sink.hold_next();
    assert_forwarded(&fixture, Endpoint::OpenAi, OPENAI_JSON).await;
    let usage = openai_json_usage();
    assert_usage(guarded(fixture.records.recv()).await.unwrap(), &usage);
    guarded(fixture.sidecar.stop()).await;
    let mut finish = pin!(fixture.gateway.finish());
    assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
    release.send(()).unwrap();
    guarded(finish).await;
    assert_eq!(fixture.records.try_recv(), Err(TryRecvError::Empty));
}

struct ExpectedUsage {
    record: ModelUsage,
    provider_usage: Value,
}

fn expected(
    agent: Agent,
    model: &str,
    tokens: TokenUsage,
    provider_usage: Value,
    partial: bool,
) -> ExpectedUsage {
    let mut record = ModelUsage::new(
        TurnId::new("metered-turn").unwrap(),
        "fixture-login".to_owned(),
        agent,
        UNCHECKED_REQUEST,
    );
    record.model = Some(model.to_owned());
    record.tokens = tokens;
    record.web_searches = (agent == Agent::Codex).then_some(0);
    record.partial = partial;
    ExpectedUsage {
        record,
        provider_usage,
    }
}

fn claude_stream_usage(partial: bool) -> ExpectedUsage {
    expected(
        Agent::Claude,
        "claude-haiku-4-5",
        counts(11, 9, Some(8), Some(44), Some(30)),
        json!({
            "input_tokens": 11,
            "output_tokens": 9,
            "cache_read_input_tokens": 8,
            "cache_creation_input_tokens": 44,
            "cache_creation": {"ephemeral_5m_input_tokens": 14, "ephemeral_1h_input_tokens": 30},
            "server_tool_use": {"web_search_requests": 2}
        }),
        partial,
    )
}

fn openai_json_usage() -> ExpectedUsage {
    let mut usage = expected(
        Agent::Codex,
        "gpt-5.4-mini",
        counts(22, 12, Some(0), None, None),
        json!({
            "input_tokens": 22,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens": 12,
            "output_tokens_details": {"reasoning_tokens": 4},
            "total_tokens": 34
        }),
        false,
    );
    usage.record.service_tier = Some("priority".to_owned());
    usage.record.web_searches = Some(1);
    usage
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

async fn assert_answer(
    endpoint: Endpoint,
    media: &'static str,
    bytes: &'static str,
    usage: ExpectedUsage,
) {
    let fixture = MeteredGateway::start(endpoint, upstream(media, bytes)).await;
    assert_forwarded(&fixture, endpoint, bytes).await;
    let [record] = fixture.finish().await.try_into().unwrap();
    assert_usage(record, &usage);
}

fn assert_usage(mut actual: ModelUsage, expected: &ExpectedUsage) {
    let raw = actual.provider_usage.take().unwrap();
    let parsed: Value = serde_json::from_str(raw.as_str()).unwrap();
    actual.request_id = UNCHECKED_REQUEST;
    assert_eq!(actual, expected.record);
    assert_eq!(parsed, expected.provider_usage);
}
