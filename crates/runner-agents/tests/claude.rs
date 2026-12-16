//! Claude process framing, profile isolation, and reply assembly.

#[path = "claude/process_stop.rs"]
mod process_stop;
#[expect(
    dead_code,
    reason = "Only other integration test targets write fixtures"
)]
mod support;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use runner_agents::{CLAUDE_VERSION, Driver};
use runner_core::protocol::credentials::{LoginKind, TurnLoginKind};
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::ids::NoticeId;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::tool_details::ToolState;
use runner_core::protocol::turns::{Agent, CommitAuthor, McpServer, Notice};
use runner_core::{AgentDriver, AgentEvent, Conversation, ReplyOutput};

use support::{bounded, event, request, settings};

#[tokio::test]
async fn claude_uses_a_private_profile_and_joins_streamed_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(&dir);
    settings.agents.claude.path =
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_turn.py"));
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
        driver.offers(),
        [AgentOffer {
            agent: Agent::Claude,
            version: CLAUDE_VERSION.into(),
            login_kinds: vec![LoginKind::Token, LoginKind::ApiKey],
            machine_login: None,
        }]
    );
    let mut request = request(&settings, Agent::Claude, LoginKind::Token);
    let saved_reference = "saved-claude-session";
    request.conversation = Some(Conversation {
        reference: saved_reference.into(),
        login_kind: TurnLoginKind::ApiKey,
    });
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
    request.initial.notices.push(Notice {
        id: NoticeId::new("note-1").unwrap(),
        text: "The plan changed.".into(),
    });
    let session = bounded(driver.start(request)).await.unwrap();
    let first = bounded(session.next()).await;
    let (resume, sources): (Option<String>, Option<String>) =
        serde_json::from_str(&fs::read_to_string(dir.path().join("launch-options")).unwrap())
            .unwrap();
    let config = PathBuf::from(fs::read_to_string(dir.path().join("claude-config-dir")).unwrap());
    assert_eq!(
        (
            resume.as_deref(),
            sources.as_deref(),
            config.starts_with(dir.path())
        ),
        (Some(saved_reference), Some("project"), true),
        "Claude gateway resume, setting sources, and private config directory"
    );

    let mut next = first.unwrap().expect("fixture process closed");
    let mut seen = Vec::new();
    loop {
        match next {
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
            AgentEvent::InputConsumed {
                command_id: None,
                notices,
            } => seen.push(notices[0].as_str().to_owned()),
            AgentEvent::Conversation(s) => seen.push(s.reference),
            AgentEvent::Idle => break,
            _ => {}
        }
        next = event(&*session).await;
    }
    assert_eq!(
        seen,
        [
            "claude-session",
            "note-1",
            "assistant-1=hello ",
            "assistant-1=world�",
            "tool-running",
            "tool-done",
            "assistant-1=hello world� (first-message)",
        ]
    );
    let profile = PathBuf::from(fs::read_to_string(dir.path().join("profile-path")).unwrap());
    assert!(profile.is_dir());
    assert!(bounded(session.close()).await.events.is_empty());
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
