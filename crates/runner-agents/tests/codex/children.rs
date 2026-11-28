//! Child output received before a Codex spawn link.

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentEvent, ChildEvent, ReplyOutput};

use super::{bounded, configured, event, request};

#[tokio::test]
async fn codex_keeps_both_children_when_a_burst_precedes_their_spawn_links() {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "child-burst".into();
    let session = bounded(driver.start(request)).await.unwrap();
    let mut seen = Vec::new();
    loop {
        match event(&*session).await {
            AgentEvent::Child(ChildEvent::Started { description, .. }) => {
                seen.push(description.unwrap());
            }
            AgentEvent::Child(ChildEvent::Output {
                output: ReplyOutput::Delta { text, .. } | ReplyOutput::Completed { text, .. },
                ..
            }) => seen.push(text),
            AgentEvent::Child(ChildEvent::Exited { error, .. }) => {
                seen.push(format!("end {error:?}"));
            }
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(
        seen.iter().take(4).map(String::as_str).collect::<Vec<_>>(),
        ["First child", "First answer", "end None", "Second child"],
        "expected both early child starts and the first completed reply"
    );
    assert_eq!(seen.len(), 266);
    assert_eq!(
        seen[4..264],
        (0..260).map(|index| index.to_string()).collect::<Vec<_>>()
    );
    assert_eq!(seen[264..], ["Second answer", "end None"]);
    assert!(bounded(session.close()).await.events.is_empty());
}
