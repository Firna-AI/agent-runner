//! Resolved attachment and skill input on the provider wires.

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use runner_agents::Driver;
use runner_core::file_service::{AttachmentKind, CodexSkillInput, ResolvedAttachment};
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{Agent, Notice, UserMessage};
use runner_core::protocol::wire::Count;
use runner_core::{AgentDriver, AgentEvent, AgentInput, AgentStart, InputDisposition, ReplyOutput};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempDir;

use support::{bounded, event, fixture, request, settings};

const READ_FILES: &str = "The sender attached these files. Read each file, or the parts of a large file that you need, before you answer.";

#[derive(Deserialize)]
struct ClaudeInputs {
    prompts: [String; 2],
    skill_directory: Option<PathBuf>,
}

#[tokio::test]
async fn claude_sends_resolved_attachment_metadata_on_initial_and_steered_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (driver, mut start) = configured(&dir, Agent::Claude).await;
    let photo = root.join("stored-photo.bin");
    let follow_up = root.join("next-photo.bin");
    let skills = root.join("org skills");
    fs::create_dir(&skills).unwrap();
    start.skill_directory = Some(skills.clone());
    start.initial.attachments = vec![image(
        &photo,
        "Member photo.png",
        5,
        AttachmentKind::CodexImage,
    )];
    let session = bounded(driver.start(start)).await.unwrap();
    while !matches!(event(&*session).await, AgentEvent::InputReady) {}
    let next = next_input(vec![image(
        &follow_up,
        "Follow-up.png",
        10,
        AttachmentKind::CodexImage,
    )]);
    assert_eq!(
        bounded(session.input(&CommandId::new("next-input").unwrap(), &next)).await,
        Ok(InputDisposition::Accepted)
    );
    while !matches!(event(&*session).await, AgentEvent::Idle) {}
    let wire: ClaudeInputs =
        serde_json::from_reader(fs::File::open(root.join("claude-file-inputs.json")).unwrap())
            .unwrap();
    assert_eq!(
        wire.prompts,
        [
            format!(
                "/inspect this.\n{READ_FILES}\n{}\nApp note: Follow the latest instructions.",
                photo_line(&photo, "Member photo.png", 5)
            ),
            format!(
                "Read the next file.\n{READ_FILES}\n{}",
                photo_line(&follow_up, "Follow-up.png", 10)
            ),
        ]
    );
    assert_eq!(wire.skill_directory, Some(skills));
    bounded(session.close()).await;
}

#[tokio::test]
async fn codex_sends_resolved_attachments_images_and_skills_in_prompt_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (driver, mut start) = configured(&dir, Agent::Codex).await;
    let photo = root.join("stored-photo.bin");
    let large = root.join("large.png");
    let skill = root.join("inspect/SKILL.md");
    fs::create_dir(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "Inspect the files.").unwrap();
    let codex_skill = CodexSkillInput {
        name: "inspect".into(),
        path: skill.clone(),
    };
    let large_file = image(&large, "Large photo.png", 25_000_001, AttachmentKind::File);
    start.initial.attachments = vec![
        image(
            &photo,
            "Member photo.png",
            25_000_000,
            AttachmentKind::CodexImage,
        ),
        large_file.clone(),
    ];
    start.initial.codex_skills = Some(vec![codex_skill.clone()]);
    let session = bounded(driver.start(start)).await.unwrap();
    while !matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Delta { .. })
    ) {}
    let mut next = next_input(vec![large_file]);
    next.message.as_mut().unwrap().text = "Read the next file with /inspect.".into();
    next.codex_skills = Some(vec![codex_skill]);
    assert_eq!(
        bounded(session.input(&CommandId::new("next-input").unwrap(), &next)).await,
        Ok(InputDisposition::Accepted)
    );
    while !matches!(event(&*session).await, AgentEvent::Idle) {}
    let wire: [Vec<Value>; 2] =
        serde_json::from_reader(fs::File::open(root.join("codex-file-inputs.json")).unwrap())
            .unwrap();
    assert_eq!(
        wire,
        [
            vec![
                text_item("/inspect this."),
                json!({"type": "skill", "name": "inspect", "path": skill}),
                text_item(READ_FILES),
                text_item(&photo_line(&photo, "Member photo.png", 25_000_000)),
                json!({"type": "localImage", "path": photo}),
                text_item(&photo_line(&large, "Large photo.png", 25_000_001)),
                text_item("App note: Follow the latest instructions."),
            ],
            vec![
                text_item("Read the next file with /inspect."),
                json!({"type": "skill", "name": "inspect", "path": skill}),
                text_item(READ_FILES),
                text_item(&photo_line(&large, "Large photo.png", 25_000_001)),
                text_item(&format!(
                    "Read and follow the selected SKILL.md files.\n[{}]",
                    serde_json::to_string(&skill).unwrap()
                )),
            ],
        ]
    );
    bounded(session.close()).await;
}

async fn configured(dir: &TempDir, agent: Agent) -> (Driver, AgentStart) {
    let mut settings = settings(dir);
    match agent {
        Agent::Claude => {
            settings.agents.claude.path = Some(fixture(
                &dir.path().join("claude"),
                include_str!("fixtures/claude_long.py"),
            ));
        }
        Agent::Codex => {
            settings.agents.codex.path = Some(fixture(
                &dir.path().join("codex"),
                include_str!("fixtures/codex.py"),
            ));
        }
    }
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let mut start = request(&settings, agent, LoginKind::ApiKey);
    start.choice.model = "file-inputs".into();
    start.initial.message.as_mut().unwrap().text = "/inspect this.".into();
    start.initial.notices.push(Notice {
        id: NoticeId::new("file-note").unwrap(),
        text: "Follow the latest instructions.".into(),
    });
    (driver, start)
}

fn next_input(attachments: Vec<ResolvedAttachment>) -> AgentInput {
    AgentInput {
        message: Some(UserMessage {
            id: MessageId::new("next-message").unwrap(),
            text: "Read the next file.".into(),
        }),
        attachments,
        ..Default::default()
    }
}

fn image(path: &Path, name: &str, size: u64, kind: AttachmentKind) -> ResolvedAttachment {
    fs::File::create(path).unwrap().set_len(size).unwrap();
    ResolvedAttachment {
        path: path.to_owned(),
        name: name.to_owned(),
        media_type: "image/png".into(),
        size_bytes: Count::new(size).unwrap(),
        kind,
    }
}

fn photo_line(path: &Path, name: &str, size: u64) -> String {
    let path = serde_json::to_string(path).unwrap();
    format!(
        r#"Attached file: {{"path":{path},"name":"{name}","mediaType":"image/png","sizeBytes":{size}}}"#
    )
}

fn text_item(text: &str) -> Value {
    json!({"type": "text", "text": text, "text_elements": []})
}
