//! Provider usage, service tiers, and web searches at the answer boundary.

use axum::http::{HeaderMap, HeaderValue, header};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use serde_json::{Value, json};

use crate::hooks::RequestId;

use super::super::RawUsage;
use super::answer_reader::read;
use super::{Answer, ModelUsage};

const CLAUDE_START: &str =
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n";
const CLAUDE_STOP: &str = "data: {\"type\":\"message_stop\"}\n\n";

#[test]
fn claude_merges_complete_usage_with_later_top_level_values() {
    let result = read_stream(
        Agent::Claude,
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":7,"service_tier":"standard","server_tool_use":{"web_search_requests":1,"web_fetch_requests":2}}}}

data: {"type":"message_delta","usage":{"input_tokens":11,"output_tokens":5,"server_tool_use":{"web_search_requests":3}}}

data: {"type":"message_stop"}

"#,
    );
    assert_provider_usage(
        &result,
        json!({
            "input_tokens": 11,
            "output_tokens": 5,
            "service_tier": "standard",
            "server_tool_use": {"web_search_requests": 3}
        }),
    );
    assert_eq!(
        (result.service_tier, result.web_searches, result.partial),
        (None, None, false)
    );
}

#[test]
fn cut_usage_leaves_prior_provider_usage_intact() {
    let cut = r#"data: {"type":"message_delta","usage":{"output_tokens":5,"#;
    let result = read_stream(Agent::Claude, &[CLAUDE_START, cut].concat());
    assert_eq!((result.tokens.output, result.partial), (Some(5), true));
    assert_provider_usage(&result, json!({"input_tokens": 7}));
}

#[test]
fn oversize_usage_capture_discards_the_whole_object() {
    let delta = format!(
        "data: {{\"type\":\"message_delta\",\"usage\":{{\"output_tokens\":5,{}\"extra\":true}}}}\n\n",
        " ".repeat(16_384)
    );
    let result = read_stream(Agent::Claude, &[CLAUDE_START, &delta, CLAUDE_STOP].concat());
    assert_eq!((result.tokens.output, result.partial), (Some(5), true));
    assert_provider_usage(&result, json!({"input_tokens": 7}));
}

#[test]
fn provider_usage_rejects_an_over_limit_merge_before_applying_any_keys() {
    let start = format!(
        "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":7,\"padding\":\"{}\"}}}}}}\n\n",
        "a".repeat(10_000)
    );
    let rejected = format!(
        "data: {{\"type\":\"message_delta\",\"usage\":{{\"input_tokens\":11,\"late\":\"{}\"}}}}\n\n",
        "b".repeat(10_000)
    );
    let kept = "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5,\"padding\":\"short\"}}\n\n";
    let result = read_stream(
        Agent::Claude,
        &[&start, &rejected, kept, CLAUDE_STOP].concat(),
    );
    assert_eq!((result.tokens.input, result.partial), (Some(11), true));
    assert_provider_usage(
        &result,
        json!({"input_tokens": 7, "output_tokens": 5, "padding": "short"}),
    );
}

#[test]
fn provider_usage_keeps_large_numbers_and_decimal_text_exact() {
    let result = read(
        Agent::Claude,
        "application/json",
        "identity",
        br#"{"usage":{"big":18446744073709551617,"exact":0.12345678901234567890}}"#,
    );
    assert_eq!(
        result.provider_usage.as_ref().map(RawUsage::as_str),
        Some(r#"{"big":18446744073709551617,"exact":0.12345678901234567890}"#),
    );
}

#[test]
fn codex_stream_reports_latest_tier_and_counts_only_finished_searches() {
    let result = read_stream(
        Agent::Codex,
        r#"data: {"type":"response.created","response":{"service_tier":"default"}}

data: {"type":"response.in_progress","response":{"service_tier":"flex"}}

data: {"type":"response.output_item.added","item":{"type":"web_search_call","action":{"type":"search"}}}

data: {"type":"response.output_item.done","item":{"type":"web_search_call","action":{"type":"open_page"}}}

data: {"type":"response.output_item.done","item":{"type":"web_search_call","action":{"type":"find"}}}

data: {"item":{"action":{"type":"search"},"type":"web_search_call"},"type":"response.output_item.done"}

data: {"type":"response.completed","response":{"service_tier":"priority","output":[{"type":"web_search_call","action":{"type":"search"}}],"usage":{}}}

"#,
    );
    assert_eq!(
        (
            result.service_tier.as_deref(),
            result.web_searches,
            result.partial
        ),
        (Some("priority"), Some(1), false)
    );
    let cut_item = read_stream(
        Agent::Codex,
        r#"data: {"type":"response.output_item.done","item":{"type":"web_search_call","action":{"type":"search"}"#,
    );
    assert_eq!((cut_item.web_searches, cut_item.partial), (Some(0), true));
}

#[test]
fn codex_partial_stream_keeps_price_inputs_after_body_error() {
    let headers = HeaderMap::from_iter([(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    )]);
    let mut answer = Answer::new(Agent::Codex, &headers);
    let mut result = ModelUsage::new(
        TurnId::new("answer-test-turn").unwrap(),
        "answer-test-login".to_owned(),
        Agent::Codex,
        RequestId::from_u128(1),
    );
    answer.observe(
        br#"data: {"type":"response.in_progress","response":{"service_tier":"priority","tool_usage":{"web_search":{"num_requests":0}}}}

data: {"type":"response.output_item.done","item":{"type":"web_search_call","action":{"type":"search"}}}

"#,
    );
    answer.finish(&mut result, false);
    assert_eq!(
        (
            result.service_tier.as_deref(),
            result.web_searches,
            result.provider_tool_usage.as_ref().map(RawUsage::as_str),
            result.partial,
        ),
        (
            Some("priority"),
            Some(1),
            Some(r#"{"web_search":{"num_requests":0}}"#),
            true,
        ),
    );
}

#[test]
fn codex_json_reads_the_root_tier_and_counts_direct_output_items() {
    let fixture = format!(
        r#"{{"response":{{"service_tier":"ignored"}},"service_tier":"flex","output":[
            false,
            [{{"type":"web_search_call","action":{{"type":"search"}}}}],
            {{"type":"message","action":{{"type":"search"}}}},
            {{"type":"web_search_call","action":{{"type":"open_page"}}}},
            {{"type":"web_search_call","action":{{"type":"search","query":"{}"}}}},
            {{"type":"web_search_call","action":{{"type":"search"}}}}
        ],"usage":{{}}}}"#,
        "x".repeat(16_384)
    );
    let result = read(
        Agent::Codex,
        "application/json",
        "identity",
        fixture.as_bytes(),
    );
    assert_eq!(
        (
            result.service_tier.as_deref(),
            result.web_searches,
            result.partial
        ),
        (Some("flex"), Some(2), false)
    );
    assert_provider_usage(&result, json!({}));
}

#[test]
fn codex_service_tier_uses_the_model_string_cap() {
    for (len, partial) in [(254, false), (255, true)] {
        let tier = "x".repeat(len);
        let fixture = format!(r#"{{"service_tier":"{tier}","usage":{{}}}}"#);
        let result = read(
            Agent::Codex,
            "application/json",
            "identity",
            fixture.as_bytes(),
        );
        assert_eq!(
            (result.service_tier, result.web_searches, result.partial),
            ((!partial).then_some(tier), Some(0), partial),
            "{len} string bytes plus quotes"
        );
    }
}

fn read_stream(agent: Agent, bytes: &str) -> ModelUsage {
    read(agent, "text/event-stream", "identity", bytes.as_bytes())
}

fn assert_provider_usage(record: &ModelUsage, expected: Value) {
    let usage = record.provider_usage.as_ref().map(RawUsage::as_str);
    let parsed = usage.map(|text| serde_json::from_str::<Value>(text).unwrap());
    assert_eq!(parsed, Some(expected));
}
