//! Answers on logins excluded by the usage sink.

use super::support::usage::{
    Endpoint, MeteredGateway, assert_forwarded, guarded, paused_after_start, upstream,
};

const METERED_LOGINS: &[&str] = &["another-login"];

#[tokio::test]
async fn disconnect_cancels_upstream_for_an_unmetered_login() {
    let start = "data: {\"type\":\"response.created\",\"response\":{\"model\":\"test-model\"}}\n\n";
    let (app, mut tail) = paused_after_start(start);
    let fixture =
        MeteredGateway::start_with_metered_logins(Endpoint::OpenAi, app, Some(METERED_LOGINS))
            .await;
    fixture
        .disconnect_after_prefix(Endpoint::OpenAi, start)
        .await;
    guarded(tail.closed()).await;
    assert_eq!(fixture.finish().await, []);
}

#[tokio::test]
async fn complete_answer_for_an_unmetered_login_emits_no_usage() {
    let answer = r#"{"usage":{"input_tokens":7,"output_tokens":4}}"#;
    let fixture = MeteredGateway::start_with_metered_logins(
        Endpoint::OpenAi,
        upstream("application/json", answer),
        Some(METERED_LOGINS),
    )
    .await;
    assert_forwarded(&fixture, Endpoint::OpenAi, answer).await;
    assert_eq!(fixture.finish().await, []);
}
