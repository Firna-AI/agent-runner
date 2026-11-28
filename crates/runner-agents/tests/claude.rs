//! Claude process framing, profile isolation, and reply assembly.

mod support;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use runner_agents::Driver;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::{AttachmentId, NoticeId};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::tool_details::ToolState;
use runner_core::protocol::turns::{Agent, CommitAuthor, McpServer, Notice};
use runner_core::{AgentDriver, AgentEvent, ReplyOutput};

use support::{bounded, event, fixture, request, settings};

#[tokio::test]
async fn claude_uses_a_private_profile_and_joins_streamed_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(&dir);
    settings.agents.claude.path = Some(fixture(
        &dir.path().join("claude"),
        include_str!("fixtures/claude_turn.py"),
    ));
    let attachments = dir.path().join("attachments");
    settings.files.attachments_dir = Some(attachments.clone());
    fs::create_dir_all(attachments.join("attachment-one")).unwrap();
    fs::write(attachments.join("attachment-one/note.txt"), "content").unwrap();
    let file = dir.path().join("env");
    fs::write(
        &file,
        "export FIXTURE_FLAG='with spaces'\nOPENAI_API_KEY=ignored\n",
    )
    .unwrap();
    settings.agents.env_file = Some(file);
    let mcp = dir.path().join("servers.json");
    fs::write(
        &mcp,
        r#"{"mcpServers":{"host":{"url":"http://127.0.0.1:9/tools"},"broken":1}}"#,
    )
    .unwrap();
    settings.agents.mcp_file = Some(mcp);
    settings.agents.mcp_entries = vec!["host".into(), "broken".into()];
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        driver
            .offers()
            .iter()
            .map(|offer| offer.agent)
            .collect::<Vec<_>>(),
        [Agent::Claude]
    );
    let mut request = request(&settings, Agent::Claude, LoginKind::Token);
    request.commit_author = Some(CommitAuthor {
        name: "Fixture Author".into(),
        email: "fixture@example.test".into(),
    });
    request.mcp_servers.insert(
        "turn-tool".into(),
        McpServer::Stdio {
            command: "sample".into(),
            args: vec![SensitiveString::new("one")],
            env: Default::default(),
        },
    );
    request.mcp_servers.insert(
        "agent-runner".into(),
        McpServer::Stdio {
            command: "agent-runner".into(),
            args: vec![SensitiveString::new("mcp")],
            env: [
                (
                    "AGENT_RUNNER_SOCKET".into(),
                    SensitiveString::new("/fixture/socket"),
                ),
                (
                    "AGENT_RUNNER_KEY".into(),
                    SensitiveString::new("fixture-mcp-key"),
                ),
            ]
            .into(),
        },
    );
    request
        .initial
        .attachments
        .push(AttachmentId::new("attachment-one").unwrap());
    request.initial.notices.push(Notice {
        id: NoticeId::new("note-1").unwrap(),
        text: "The plan changed.".into(),
    });
    let session = bounded(driver.start(request)).await.unwrap();
    let mut seen = Vec::new();
    loop {
        match event(&*session).await {
            AgentEvent::Output(ReplyOutput::Delta { id, text }) => {
                seen.push(format!("{}={text}", id.as_str()))
            }
            AgentEvent::Output(ReplyOutput::Completed { id, text, answers }) => {
                seen.push(format!("{}={text} ({})", id.as_str(), answers[0].as_str()));
            }
            AgentEvent::Output(ReplyOutput::Tool(tool)) => seen.push(
                match tool.state {
                    ToolState::Running => "tool-running",
                    ToolState::Done => "tool-done",
                    _ => "tool-other",
                }
                .into(),
            ),
            AgentEvent::NoticesRead(ids) => seen.push(ids[0].as_str().to_owned()),
            AgentEvent::Conversation(s) => seen.push(s.reference),
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [
            "claude-session",
            "note-1",
            "assistant-1=hello ",
            "assistant-1=world",
            "assistant-1=hello world (first-message)",
            "tool-running",
            "tool-done",
        ]
    );
    let profile = PathBuf::from(fs::read_to_string(dir.path().join("profile-path")).unwrap());
    assert!(profile.is_dir());
    assert!(bounded(session.close()).await.is_empty());
    assert!(!profile.exists());
}

#[cfg(feature = "live")]
#[path = "support/live.rs"]
mod live;

#[cfg(feature = "live")]
#[tokio::test]
#[ignore = "requires the pinned Claude binary and a loopback gateway"]
async fn live_claude_streams_a_reply_through_its_profile() {
    live::run(Agent::Claude, "AGENT_RUNNER_LIVE_CLAUDE").await;
}

#[tokio::test]
async fn discovery_cleans_old_profiles_even_with_no_programs_configured() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(&dir);
    let stale = dir.path().join("state.json.agents/turns/process-stale");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&stale)
        .unwrap();
    fs::write(stale.join("auth.json"), "stale fixture token").unwrap();

    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert!(driver.offers().is_empty());
    assert!(!stale.exists(), "the stale login survived runner startup");
}
