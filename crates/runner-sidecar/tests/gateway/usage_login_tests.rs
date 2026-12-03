//! Usage sink decisions for allowed and excluded logins.

use std::sync::{Arc, Mutex};

use axum::Router;
use runner_sidecar::usage::{ModelUsage, UsageSink, UsageSinkError};

use super::support::stores::LOGIN;
use super::support::usage::{
    Endpoint, MemoryUsage, MeteredGateway, assert_forwarded, guarded, paused_after_start, upstream,
};

const ANSWER: &str = r#"{"usage":{"input_tokens":7,"output_tokens":4}}"#;
const OTHER_LOGINS: &[&str] = &["another-login"];

#[tokio::test]
async fn disconnect_cancels_upstream_for_an_unmetered_login() {
    let start = "data: {\"type\":\"response.created\",\"response\":{\"model\":\"test-model\"}}\n\n";
    let (app, mut tail) = paused_after_start(start);
    let (fixture, calls) = start_selecting(app, OTHER_LOGINS).await;
    fixture
        .disconnect_after_prefix(Endpoint::OpenAi, start)
        .await;
    guarded(tail.closed()).await;
    assert_eq!(fixture.finish().await, []);
    assert_eq!(*calls.lock().unwrap(), [LOGIN]);
}

#[tokio::test]
async fn complete_answer_for_an_unmetered_login_emits_no_usage() {
    let (fixture, calls) =
        start_selecting(upstream("application/json", ANSWER), OTHER_LOGINS).await;
    assert_forwarded(&fixture, Endpoint::OpenAi, ANSWER).await;
    assert_eq!(fixture.finish().await, []);
    assert_eq!(*calls.lock().unwrap(), [LOGIN]);
}

#[tokio::test]
async fn complete_answer_for_a_metered_login_checks_the_login_once_and_reports_usage() {
    let (fixture, calls) = start_selecting(upstream("application/json", ANSWER), &[LOGIN]).await;
    assert_forwarded(&fixture, Endpoint::OpenAi, ANSWER).await;
    let records = fixture.finish().await;
    assert_eq!(*calls.lock().unwrap(), [LOGIN]);
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.login_id, LOGIN);
    assert_eq!(
        (record.tokens.input, record.tokens.output, record.partial),
        (Some(7), Some(4), false),
    );
}

struct LoginUsage {
    sink: Arc<MemoryUsage>,
    metered_logins: &'static [&'static str],
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl UsageSink for LoginUsage {
    fn meters(&self, login_id: &str) -> bool {
        self.calls.lock().unwrap().push(login_id.to_owned());
        self.metered_logins.contains(&login_id)
    }

    async fn record(&self, usage: ModelUsage) -> Result<(), UsageSinkError> {
        self.sink.record(usage).await
    }
}

async fn start_selecting(
    app: Router,
    metered_logins: &'static [&'static str],
) -> (MeteredGateway, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let fixture = MeteredGateway::start_with_usage(Endpoint::OpenAi, app, |sink| {
        Arc::new(LoginUsage {
            sink,
            metered_logins,
            calls: calls.clone(),
        })
    })
    .await;
    (fixture, calls)
}
