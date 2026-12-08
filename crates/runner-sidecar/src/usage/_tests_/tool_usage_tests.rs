//! Codex tool usage capture, merge, and limits at the answer boundary.

use runner_protocol::turns::Agent;
use serde_json::json;

use super::super::RawUsage;
use super::answer_reader::read;
use super::{ModelUsage, TokenUsage};

#[test]
fn codex_stream_merges_tool_usage_from_response_objects() {
    let record = read_codex_stream(
        r#"data: {"type":"response.in_progress","tool_usage":{"wrong":"root"},"response":{"tool_usage":{"image_gen":{"input_tokens":13},"web_search":{"num_requests":1,"old":true}}}}

data: {"type":"response.in_progress","response":{"tool_usage":null}}

data: {"type":"response.completed","response":{"usage":{"input_tokens":7,"output_tokens":4},"tool_usage":{"web_search":{"num_requests":2}}}}

"#,
    );
    assert_eq!(
        (tool_usage(&record), record.tokens, record.partial),
        (
            Some(r#"{"image_gen":{"input_tokens":13},"web_search":{"num_requests":2}}"#),
            TokenUsage {
                input: Some(7),
                output: Some(4),
                ..TokenUsage::default()
            },
            false,
        ),
    );
}

#[test]
fn codex_json_reads_tool_usage_only_at_the_root() {
    let record = read_codex_json(
        r#"{"response":{"tool_usage":[]},"tool_usage":{"exact":0.12345678901234567890,"image_gen":{"input_tokens":13}},"usage":{"output_tokens":4}}"#,
    );
    assert_eq!(
        (tool_usage(&record), record.tokens, record.partial),
        (
            Some(r#"{"exact":0.12345678901234567890,"image_gen":{"input_tokens":13}}"#),
            TokenUsage {
                output: Some(4),
                ..TokenUsage::default()
            },
            false,
        ),
    );
}

#[test]
fn codex_keeps_both_raw_usage_objects_with_independent_limits() {
    let model_usage = format!(r#"{{"input_tokens":7,"padding":"{}"}}"#, "a".repeat(9_000));
    let tool_usage_json = format!(
        r#"{{"web_search":{{"num_requests":1,"padding":"{}"}}}}"#,
        "b".repeat(9_000),
    );
    let answer = format!(r#"{{"usage":{model_usage},"tool_usage":{tool_usage_json}}}"#);
    let record = read_codex_json(&answer);
    assert_eq!(
        record.provider_usage.as_ref().map(RawUsage::as_str),
        Some(model_usage.as_str()),
    );
    assert_eq!(tool_usage(&record), Some(tool_usage_json.as_str()));
    assert!(!record.partial);
}

#[test]
fn cut_tool_usage_keeps_prior_complete_objects() {
    let record = read_codex_stream(
        r#"data: {"type":"response.in_progress","response":{"usage":{"input_tokens":7},"tool_usage":{"web_search":{"num_requests":1}}}}

data: {"type":"response.completed","response":{"tool_usage":{"web_search":{"num_requests":9},"image_gen": "#,
    );
    assert_eq!(
        (tool_usage(&record), record.tokens.input, record.partial),
        (Some(r#"{"web_search":{"num_requests":1}}"#), Some(7), true),
    );
}

#[test]
fn codex_json_marks_non_object_tool_usage_partial_and_accepts_null() {
    for (value, partial) in [
        ("[]", true),
        ("7", true),
        ("\"text\"", true),
        ("true", true),
        ("null", false),
    ] {
        let record = read_codex_json(&format!(
            r#"{{"tool_usage":{value},"usage":{{"input_tokens":7}}}}"#
        ));
        assert_eq!(
            (tool_usage(&record), record.tokens.input, record.partial),
            (None, Some(7), partial),
            "tool_usage = {value}",
        );
    }
}

#[test]
fn codex_rejects_a_tool_usage_capture_over_16_kib() {
    let member = r#""web_search":{"num_requests":1}"#;
    for (size, raw, partial) in [
        (16_385, None, true),
        (16_384, Some(r#"{"web_search":{"num_requests":1}}"#), false),
    ] {
        let spaces = " ".repeat(size - member.len() - 2);
        let answer =
            format!(r#"{{"tool_usage":{{{member}{spaces}}},"usage":{{"input_tokens":7}}}}"#);
        let record = read_codex_json(&answer);
        assert_eq!(
            (tool_usage(&record), record.tokens.input, record.partial),
            (raw, Some(7), partial),
            "{size} bytes in tool_usage",
        );
    }
}

#[test]
fn codex_rejects_an_over_limit_tool_usage_merge_before_applying_keys() {
    let first = json!({
        "type": "response.in_progress",
        "response": {"tool_usage": {"padding": "a".repeat(10_000), "web_search": {"num_requests": 1}}},
    });
    let over_limit = json!({
        "type": "response.in_progress",
        "response": {"tool_usage": {"overflow": "b".repeat(10_000), "web_search": {"num_requests": 2}}},
    });
    let last = json!({
        "type": "response.completed",
        "response": {"tool_usage": {"padding": "short"}, "usage": {"output_tokens": 4}},
    });
    let record = read_codex_stream(&format!(
        "data: {first}\n\ndata: {over_limit}\n\ndata: {last}\n\n"
    ));
    assert_eq!(
        (tool_usage(&record), record.tokens.output, record.partial),
        (
            Some(r#"{"padding":"short","web_search":{"num_requests":1}}"#),
            Some(4),
            true
        ),
    );
}

#[test]
fn claude_ignores_tool_usage_in_a_complete_answer() {
    let record = read(
        Agent::Claude,
        "application/json",
        "identity",
        br#"{"tool_usage":{"web_search":{"num_requests":1}},"usage":{"input_tokens":7}}"#,
    );
    assert_eq!(
        (tool_usage(&record), record.tokens.input, record.partial),
        (None, Some(7), false),
    );
}

fn read_codex_stream(bytes: &str) -> ModelUsage {
    read(
        Agent::Codex,
        "text/event-stream",
        "identity",
        bytes.as_bytes(),
    )
}

fn read_codex_json(bytes: &str) -> ModelUsage {
    read(
        Agent::Codex,
        "application/json",
        "identity",
        bytes.as_bytes(),
    )
}

fn tool_usage(record: &ModelUsage) -> Option<&str> {
    record.provider_tool_usage.as_ref().map(RawUsage::as_str)
}
