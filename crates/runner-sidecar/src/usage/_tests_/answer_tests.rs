//! The completeness and counts reported for different answer endings.

use axum::http::{HeaderMap, HeaderValue, header};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;

use super::{Answer, ModelUsage, TokenUsage};

#[test]
fn unreadable_content_reports_an_empty_partial_record() {
    let bytes = br#"{"model":"example","usage":{"input_tokens":7}}"#;
    for (media, encoding) in [
        ("application/octet-stream", "identity"),
        ("application/json", "gzip"),
    ] {
        let result = read(Agent::Claude, media, encoding, bytes);
        assert_eq!(
            (result.model, result.tokens, result.partial),
            (None, TokenUsage::default(), true),
            "{media}, {encoding}"
        );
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

fn read(agent: Agent, media: &'static str, encoding: &'static str, bytes: &[u8]) -> ModelUsage {
    let headers = HeaderMap::from_iter([
        (header::CONTENT_TYPE, HeaderValue::from_static(media)),
        (header::CONTENT_ENCODING, HeaderValue::from_static(encoding)),
    ]);
    let mut answer = Answer::new(agent, &headers);
    let mut record = ModelUsage {
        turn_id: TurnId::new("answer-test-turn").unwrap(),
        login_id: "answer-test-login".to_owned(),
        agent,
        model: None,
        tokens: TokenUsage::default(),
        partial: true,
    };
    answer.observe(bytes);
    answer.finish(&mut record, true);
    record
}
