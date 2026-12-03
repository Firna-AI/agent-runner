//! Hosted tool usage delivered by a Codex stream over loopback HTTP.

use serde_json::{Value, json};

use super::support::usage::{Endpoint, MeteredGateway, assert_forwarded, upstream};

const CODEX_SSE: &str = include_str!("../fixtures/usage/openai-tool-usage.sse");

#[tokio::test]
async fn codex_stream_reports_tool_usage_without_changing_tokens_or_searches() {
    let fixture =
        MeteredGateway::start(Endpoint::OpenAi, upstream("text/event-stream", CODEX_SSE)).await;
    assert_forwarded(&fixture, Endpoint::OpenAi, CODEX_SSE).await;
    let [record]: [_; 1] = fixture.finish().await.try_into().unwrap();
    let tool_usage = record
        .provider_tool_usage
        .as_ref()
        .map(|raw| serde_json::from_str::<Value>(raw.as_str()).unwrap());
    assert_eq!(
        tool_usage,
        Some(json!({
            "image_gen": {
                "input_tokens": 15,
                "input_tokens_details": {"image_tokens": 9, "text_tokens": 6},
                "output_tokens": 17,
                "total_tokens": 32
            },
            "web_search": {"num_requests": 1}
        })),
    );
    assert_eq!(
        (record.tokens.input, record.tokens.output),
        (Some(13), Some(8))
    );
    assert_eq!((record.web_searches, record.partial), (Some(2), false));
}
