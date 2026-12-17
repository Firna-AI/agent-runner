//! Codex login, turn steering, child events, and provider-change forks.

#[path = "codex/children.rs"]
mod children;
#[path = "support/idle_notes.rs"]
mod idle_notes;
#[path = "codex/inputs.rs"]
mod inputs;
#[path = "codex/restore.rs"]
mod restore;
mod support;

use std::fs;
use std::path::PathBuf;

use runner_agents::{CODEX_VERSION, Driver};
use runner_core::file_service::CodexSkillInput;
use runner_core::protocol::credentials::{AccountClaims, LoginKind, TurnCredential, TurnLoginKind};
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::ids::{AccountId, CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{Agent, Notice, UserMessage};
use runner_core::{
    AgentDriver, AgentEvent, AgentInput, ChildEvent, Conversation, InputDisposition, ReplyOutput,
    Settings,
};

use support::{bounded, event, fixture, request, settings};

async fn configured(dir: &tempfile::TempDir) -> (Driver, Settings) {
    let mut settings = settings(dir);
    settings.agents.codex.path = Some(fixture(
        &dir.path().join("codex"),
        include_str!("fixtures/codex.py"),
    ));
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        driver.offers(),
        [AgentOffer {
            agent: Agent::Codex,
            version: CODEX_VERSION.into(),
            login_kinds: vec![LoginKind::Token, LoginKind::ApiKey],
            machine_login: None,
        }]
    );
    (driver, settings)
}

fn input(id: &str, text: &str) -> AgentInput {
    AgentInput {
        message: Some(UserMessage {
            id: MessageId::new(id).unwrap(),
            text: text.into(),
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn codex_steers_the_running_turn_with_api_key_login() {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.initial.notices.push(Notice {
        id: NoticeId::new("codex-note").unwrap(),
        text: "A change.".into(),
    });
    let mut choice = request.choice.clone();
    let session = bounded(driver.start(request)).await.unwrap();
    assert!(
        matches!(event(&*session).await, AgentEvent::Conversation(saved) if saved.reference == "root-thread")
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::InputConsumed { command_id: None, notices }
            if notices == [NoticeId::new("codex-note").unwrap()])
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::Output(ReplyOutput::Delta { text, .. }) if text == "Hi")
    );
    assert_eq!(
        bounded(session.input(
            &CommandId::new("steer").unwrap(),
            &input("steer-id", "One more.")
        ))
        .await,
        Ok(InputDisposition::Accepted)
    );
    choice.model = "changed".into();
    choice.fast = false;
    assert_eq!(bounded(session.settings(&choice)).await, Ok(()));
    let deferred = input("later-id", "Use the changed model.");
    let later_command = CommandId::new("later").unwrap();
    assert_eq!(
        bounded(session.input(&later_command, &deferred)).await,
        Ok(InputDisposition::Deferred)
    );
    assert_eq!(
        bounded(session.interrupt()).await,
        Ok((Vec::new(), Vec::new()))
    );
    let mut seen = Vec::new();
    let mut direct_child = None;
    loop {
        match event(&*session).await {
            AgentEvent::Child(ChildEvent::Started {
                id,
                parent,
                description,
                ..
            }) => {
                assert!(parent == direct_child);
                direct_child.get_or_insert(id);
                seen.push(description.unwrap());
            }
            AgentEvent::Child(ChildEvent::Output {
                output: ReplyOutput::Completed { text, .. },
                ..
            }) => seen.push(text),
            AgentEvent::Child(ChildEvent::Exited { error, .. }) => seen.push(format!("{error:?}")),
            AgentEvent::Output(ReplyOutput::Completed { text, answers, .. }) => {
                let answers = answers.iter().map(|id| id.as_str()).collect::<Vec<_>>();
                seen.push(format!("{text}:{}", answers.join(",")));
            }
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [
            "Inspect code",
            "Check dependencies",
            "Nested answer",
            "None",
            "Child says hi",
            "None",
            "Hi there:first-message,steer-id"
        ]
    );
    assert_eq!(
        bounded(session.input(&later_command, &deferred)).await,
        Ok(InputDisposition::Accepted)
    );
    loop {
        if let AgentEvent::Output(ReplyOutput::Completed { text, answers, .. }) =
            event(&*session).await
        {
            assert_eq!(text, "Updated choice");
            assert_eq!(answers[0].as_str(), "later-id");
            break;
        }
    }
    let closed = bounded(session.close()).await;
    assert!(closed.unconsumed.is_empty());
    assert!(
        closed
            .events
            .iter()
            .all(|event| matches!(event, AgentEvent::Idle))
    );
}

#[tokio::test]
async fn codex_forks_a_saved_api_key_thread_with_temporary_chatgpt_auth() {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::Token);
    let TurnCredential::Gateway(credential) = &mut request.credential else {
        panic!("expected a gateway turn");
    };
    credential.account = Some(AccountClaims {
        account_id: AccountId::new("public-account-id").unwrap(),
        email: Some("fixture@example.test".into()),
        plan_type: Some("plus".into()),
        user_id: None,
    });
    request.conversation = Some(Conversation {
        reference: "old-thread".into(),
        login_kind: TurnLoginKind::ApiKey,
    });
    let session = bounded(driver.start(request)).await.unwrap();
    assert!(
        matches!(event(&*session).await, AgentEvent::Conversation(saved) if saved.reference == "forked-thread" && saved.login_kind == TurnLoginKind::Token)
    );
    loop {
        if matches!(event(&*session).await, AgentEvent::Idle) {
            break;
        }
    }
    let home = PathBuf::from(fs::read_to_string(dir.path().join("codex-home-path")).unwrap());
    assert!(home.join("auth.json").exists());
    assert!(bounded(session.close()).await.events.is_empty());
    assert!(!home.exists());
}

#[tokio::test]
async fn codex_retries_a_rejected_steer_after_the_previous_reply_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "late-steer".into();
    let session = bounded(driver.start(request)).await.unwrap();
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Delta { .. })
    ));
    let mut steer = input("late-id", "One more. /review");
    let skill = dir.path().join("review/SKILL.md");
    fs::create_dir(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "Review the changes.").unwrap();
    steer.codex_skills = Some(vec![CodexSkillInput {
        name: "review".into(),
        path: skill,
    }]);
    steer.notices.push(Notice {
        id: NoticeId::new("late-note").unwrap(),
        text: "Read this too.".into(),
    });
    let command = CommandId::new("late-steer").unwrap();
    assert_eq!(
        bounded(session.input(&command, &steer)).await,
        Ok(InputDisposition::Accepted)
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::InputConsumed { command_id: Some(id), notices }
        if id == command && notices == [NoticeId::new("late-note").unwrap()])
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::Output(ReplyOutput::Completed { text, answers, .. })
        if text == "Retried input" && answers.iter().map(|id| id.as_str()).collect::<Vec<_>>() == ["late-id"])
    );
    assert!(matches!(event(&*session).await, AgentEvent::Idle));
    assert!(bounded(session.close()).await.events.is_empty());
}

#[tokio::test]
async fn codex_defers_a_rejected_steer_until_the_prior_reply_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "error-before-end".into();
    let session = bounded(driver.start(request)).await.unwrap();
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Delta { .. })
    ));
    let steer = input("late-id", "One more.");
    let command = CommandId::new("deferred-steer").unwrap();
    assert_eq!(
        bounded(session.input(&command, &steer)).await,
        Ok(InputDisposition::Deferred)
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::Output(ReplyOutput::Completed { text, .. })
        if text == "First answer")
    );
    assert!(matches!(event(&*session).await, AgentEvent::Idle));
    assert_eq!(
        bounded(session.input(&command, &steer)).await,
        Ok(InputDisposition::Accepted)
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::InputConsumed { command_id: Some(id), notices }
        if id == command && notices.is_empty())
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::Output(ReplyOutput::Completed { text, answers, .. })
        if text == "Retried input" && answers[0].as_str() == "late-id")
    );
    assert!(matches!(event(&*session).await, AgentEvent::Idle));
    assert!(bounded(session.close()).await.events.is_empty());
}

#[cfg(feature = "live")]
#[path = "support/live.rs"]
mod live;

#[cfg(feature = "live")]
#[tokio::test]
#[ignore = "requires the pinned Codex binary and a loopback gateway"]
async fn live_codex_streams_a_reply_through_app_server() {
    live::run(Agent::Codex, "AGENT_RUNNER_LIVE_CODEX").await;
}
