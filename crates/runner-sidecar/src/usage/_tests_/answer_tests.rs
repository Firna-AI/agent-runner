//! The completeness and counts reported for different answer endings.

use axum::http::{HeaderMap, HeaderValue, header};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;

use crate::hooks::RequestId;

use super::{Answer, ModelUsage, TokenUsage};

const CLAUDE_START: &str =
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n";
const CLAUDE_STOP: &str = "data: {\"type\":\"message_stop\"}\n\n";
const CODEX_PROGRESS: &str =
    "data: {\"type\":\"response.in_progress\",\"response\":{\"usage\":{\"input_tokens\":19}}}\n\n";

#[test]
fn reads_usage_after_deep_output_within_a_fixed_nesting_limit() {
    for (arrays, partial) in [(63, false), (64, true), (10_000, true)] {
        let fixture = format!(
            r#"{{"ignored":{}0{},"usage":{{"input_tokens":7}}}}"#,
            "[".repeat(arrays),
            "]".repeat(arrays),
        );
        let result = read(
            Agent::Claude,
            "application/json",
            "identity",
            fixture.as_bytes(),
        );
        assert_eq!(
            (result.tokens, result.partial),
            (
                TokenUsage {
                    input: Some(7),
                    ..TokenUsage::default()
                },
                partial
            ),
            "{arrays} arrays within the root object"
        );
    }
}

#[test]
fn unreadable_content_reports_an_empty_partial_record() {
    let bytes = br#"{"model":"example","usage":{"input_tokens":7}}"#;
    for (agent, media, encoding) in [
        (Agent::Claude, "application/octet-stream", "identity"),
        (Agent::Claude, "application/json", "gzip"),
        (Agent::Codex, "application/json", "gzip"),
    ] {
        let result = read(agent, media, encoding, bytes);
        assert_eq!(
            (result.model, result.tokens, result.partial),
            (None, TokenUsage::default(), true),
            "{media}, {encoding}"
        );
        assert_eq!(result.provider_usage, None);
        assert_eq!(result.provider_tool_usage, None);
        assert_eq!(result.service_tier, None);
        assert_eq!(result.web_searches, None);
    }
}

#[test]
fn malformed_usage_keeps_readable_counts_and_marks_the_answer_partial() {
    for (agent, details) in [
        (Agent::Claude, r#""cache_creation":[30]"#),
        (Agent::Codex, r#""input_tokens_details":[30,8]"#),
    ] {
        let answer = format!(
            r#"{{"model":"example","usage":{{"input_tokens":7,"output_tokens":"missing",{details}}}}}"#
        );
        let result = read(agent, "application/json", "identity", answer.as_bytes());
        assert_eq!(
            (result.model.as_deref(), result.tokens, result.partial),
            (
                Some("example"),
                TokenUsage {
                    input: Some(7),
                    ..TokenUsage::default()
                },
                true,
            ),
            "{agent:?}"
        );
    }
}

#[test]
fn claude_error_marks_the_stream_partial_even_with_a_stop_event() {
    let bytes = b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n\
        data: {\"type\":\"message_delta\",\"usage\":{}}\n\n\
        data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Busy\"}}\n\n\
        data: {\"type\":\"message_stop\"}\n\n";
    let result = read(Agent::Claude, "text/event-stream", "identity", bytes);
    assert_eq!(
        (result.tokens, result.partial),
        (
            TokenUsage {
                input: Some(7),
                ..TokenUsage::default()
            },
            true,
        )
    );
}

#[test]
fn claude_stop_without_usage_reports_a_partial_record() {
    let bytes = b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"example\"}}\n\n\
        data: {\"type\":\"message_stop\"}\n\n";
    let result = read(Agent::Claude, "text/event-stream", "identity", bytes);
    assert_eq!(
        (result.model.as_deref(), result.tokens, result.partial),
        (Some("example"), TokenUsage::default(), true),
    );
}

#[test]
fn failed_codex_event_requires_usage_and_keeps_the_latest_reported_model() {
    for (usage, expected_counts, expected_partial) in [
        (
            r#"{"input_tokens":19}"#,
            TokenUsage {
                input: Some(19),
                ..TokenUsage::default()
            },
            false,
        ),
        ("null", TokenUsage::default(), true),
    ] {
        let fixture = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"model\":\"initial\"}}}}\n\n\
             data: {{\"type\":\"response.in_progress\",\"response\":{{\"model\":\"actual\"}}}}\n\n\
             data: {{\"type\":\"response.failed\",\"response\":{{\"usage\":{usage}}}}}\n\n"
        );
        let result = read(
            Agent::Codex,
            "text/event-stream",
            "identity",
            fixture.as_bytes(),
        );
        assert_eq!(
            (result.model.as_deref(), result.tokens, result.partial),
            (Some("actual"), expected_counts, expected_partial),
            "{usage}"
        );
    }
}

#[test]
fn claude_delta_malformed_before_its_type_preserves_start_usage() {
    let result = read_events(
        Agent::Claude,
        &[
            CLAUDE_START,
            "data: {\"type\":\"message_delta\",\"usage\":{}}\n\n",
            "event: message_delta\ndata: {\"invalid\":,\"type\":\"message_delta\"}\n\n",
            CLAUDE_STOP,
        ],
    );
    assert_partial_counts(result, Some(7), None);
}

#[test]
fn claude_stop_without_a_delta_preserves_start_usage_as_partial() {
    let result = read_events(Agent::Claude, &[CLAUDE_START, CLAUDE_STOP]);
    assert_partial_counts(result, Some(7), None);
}

#[test]
fn claude_stop_without_start_usage_preserves_delta_usage_as_partial() {
    let result = read_events(
        Agent::Claude,
        &[
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"example\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
            CLAUDE_STOP,
        ],
    );
    assert_partial_counts(result, None, Some(5));
}

#[test]
fn codex_keeps_progress_usage_when_failed_event_has_no_usage() {
    let result = read_events(
        Agent::Codex,
        &[
            CODEX_PROGRESS,
            "data: {\"type\":\"response.failed\",\"response\":{\"usage\":null}}\n\n",
        ],
    );
    assert_partial_counts(result, Some(19), None);
}

#[test]
fn codex_keeps_progress_usage_when_the_stream_ends_before_a_terminal_event() {
    let result = read_events(Agent::Codex, &[CODEX_PROGRESS]);
    assert_partial_counts(result, Some(19), None);
}

#[test]
fn codex_marks_terminal_usage_partial_after_an_undecodable_progress_event() {
    let result = read_events(
        Agent::Codex,
        &[
            "event: response.in_progress\ndata: {\"invalid\":,\"type\":\"response.in_progress\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":19}}}\n\n",
        ],
    );
    assert_partial_counts(result, Some(19), None);
}

#[test]
fn unrecognized_events_merge_usage_from_each_path_in_wire_order() {
    let result = read_events(
        Agent::Codex,
        &[
            "data: {\"type\":\"unrecognized\",\"response\":{\"usage\":{\"input_tokens\":9,\"output_tokens\":2}},\
          \"message\":{\"usage\":{\"input_tokens\":8}},\"usage\":{\"input_tokens\":7}}\n\n",
        ],
    );
    assert_partial_counts(result, Some(7), Some(2));
}

#[test]
fn unfinished_claude_delta_keeps_its_output_count() {
    let result = read_events(
        Agent::Claude,
        &[
            CLAUDE_START,
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
        ],
    );
    assert_partial_counts(result, Some(7), Some(5));
}

#[test]
fn unfinished_codex_terminal_event_keeps_its_model_and_counts() {
    let result = read_events(
        Agent::Codex,
        &[
            "data: {\"type\":\"response.completed\",\"response\":{\"model\":\"final\",\
          \"usage\":{\"input_tokens\":19,\"output_tokens\":13,\
          \"input_tokens_details\":{\"cached_tokens\":7,\"cache_write_tokens\":3}}}}",
        ],
    );
    assert_eq!(
        (result.model.as_deref(), result.tokens, result.partial),
        (
            Some("final"),
            TokenUsage {
                input: Some(19),
                output: Some(13),
                cache_read: Some(7),
                cache_write: Some(3),
                cache_write_1h: None,
            },
            true,
        )
    );
}

fn read_events(agent: Agent, events: &[&str]) -> ModelUsage {
    read(
        agent,
        "text/event-stream",
        "identity",
        events.concat().as_bytes(),
    )
}

fn assert_partial_counts(record: ModelUsage, input: Option<u64>, output: Option<u64>) {
    let tokens = TokenUsage {
        input,
        output,
        ..TokenUsage::default()
    };
    assert_eq!((record.tokens, record.partial), (tokens, true));
}

/// Read a model answer through normal body completion.
pub(super) fn read(
    agent: Agent,
    media: &'static str,
    encoding: &'static str,
    bytes: &[u8],
) -> ModelUsage {
    let headers = HeaderMap::from_iter([
        (header::CONTENT_TYPE, HeaderValue::from_static(media)),
        (header::CONTENT_ENCODING, HeaderValue::from_static(encoding)),
    ]);
    let mut answer = Answer::new(agent, &headers);
    let turn = TurnId::new("answer-test-turn").unwrap();
    let request = RequestId::from_u128(1);
    let mut record = ModelUsage::new(turn, "answer-test-login".to_owned(), agent, request);
    answer.observe(bytes);
    answer.finish(&mut record, true);
    record
}
