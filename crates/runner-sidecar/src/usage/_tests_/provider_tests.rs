//! Provider usage, service tiers, and web searches at the answer boundary.

use runner_protocol::turns::Agent;
use serde_json::json;

use super::ModelUsage;
use super::answer_tests::read;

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
    assert_eq!(
        result.provider_usage,
        json!({
            "input_tokens": 11,
            "output_tokens": 5,
            "service_tier": "standard",
            "server_tool_use": {"web_search_requests": 3}
        })
        .as_object()
        .cloned()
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
    assert_eq!(
        (result.provider_usage, result.tokens.output, result.partial),
        (
            json!({"input_tokens": 7}).as_object().cloned(),
            Some(5),
            true
        )
    );
}

#[test]
fn oversize_usage_capture_discards_the_whole_object() {
    let delta = format!(
        "data: {{\"type\":\"message_delta\",\"usage\":{{\"output_tokens\":5,{}\"extra\":true}}}}\n\n",
        " ".repeat(16_384)
    );
    let result = read_stream(Agent::Claude, &[CLAUDE_START, &delta, CLAUDE_STOP].concat());
    assert_eq!(
        (result.provider_usage, result.tokens.output, result.partial),
        (
            json!({"input_tokens": 7}).as_object().cloned(),
            Some(5),
            true
        )
    );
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
    assert_eq!(
        (result.provider_usage, result.tokens.input, result.partial),
        (
            json!({"input_tokens": 7, "output_tokens": 5, "padding": "short"})
                .as_object()
                .cloned(),
            Some(11),
            true
        )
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
    assert_eq!(result.provider_usage, Some(serde_json::Map::new()));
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
