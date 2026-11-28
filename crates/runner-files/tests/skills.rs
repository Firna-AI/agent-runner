//! Skill listing, reads, and provider input from a temporary workspace.

mod support;

use std::fs;
use std::path::Path;

use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::optional_reports::{SkillError, SkillErrorCode, SkillRead};
use runner_core::protocol::turns::Agent;
use runner_core::protocol::wire::Count;
use runner_core::{FileReport, FileReporter, ReportRequest};
use runner_files::Files;
use tempfile::tempdir;

use support::config;

#[tokio::test]
async fn fallback_lists_duplicate_skill_names_and_passes_distinct_invocations() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let review = write_skill(
        &root,
        ".agents/skills/nested/reviewer",
        "---\nname: review\ndescription: >\n  Review a\n  change.\n---\nRead the diff.\n",
    );
    write_skill(
        &root,
        ".codex/skills/second",
        "---\nname: review\ndescription: Another reviewer\n---\n",
    );
    write_skill(
        &root,
        ".codex/skills/plan",
        "---\ndescription: Plan a change\n---\n",
    );
    write_skill(&root, ".codex/skills/no-description", "# Ignore this\n");
    write_skill(
        &root,
        ".claude/skills/notes",
        "---\ndisable-model-invocation: true\n---\n# Write notes\n",
    );
    write_skill(
        &root,
        ".claude/skills/hidden",
        "---\nuser-invocable: false\n---\n# Hidden\n",
    );
    let mut settings = config(&root);
    settings.skills.enabled = true;
    settings.agents.codex.path = Some(root.join("unavailable-app-server"));
    let files = Files::new(&settings);
    assert!(files.capabilities().contains(&KnownCapability::Skills));
    let reports = files
        .report(ReportRequest {
            roots: &settings.roots,
            refresh: None,
            capabilities: &[KnownCapability::Skills],
        })
        .await
        .unwrap();
    let Some(FileReport::Skills { claude, codex }) = reports.last() else {
        panic!("expected a skill inventory");
    };
    assert_eq!(
        claude
            .iter()
            .map(|skill| (
                skill.name.as_str(),
                skill.description.as_str(),
                skill.manual_only
            ))
            .collect::<Vec<_>>(),
        vec![("notes", "Write notes", Some(true))]
    );
    assert_eq!(
        codex
            .iter()
            .map(|skill| (skill.name.as_str(), skill.description.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("plan", "Plan a change"),
            ("review", "Review a change."),
            ("review", "Another reviewer")
        ]
    );
    let request = SkillRead {
        command_id: CommandId::new("skill").unwrap(),
        agent: Agent::Codex,
        name: "review".into(),
        max_bytes: Count::new(20).unwrap(),
    };
    assert!(matches!(
        files.operations().skill_read(&request).await,
        Err(SkillError {
            code: SkillErrorCode::TooLarge,
            ..
        })
    ));
    let found = files
        .operations()
        .skill_read(&SkillRead {
            max_bytes: Count::new(100).unwrap(),
            ..request
        })
        .await
        .unwrap();
    assert!(found.ends_with("Read the diff.\n"));
    let skills = files.operations().turn_skills(Agent::Codex).await.unwrap();
    let input = skills.codex_inputs("` /plan ` /review /review\n```\n/plan\n```\n/plan");
    assert_eq!(
        input
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        vec!["review", "plan"]
    );
    assert_eq!(input[0].path, review);
}

fn write_skill(root: &Path, directory: &str, contents: &str) -> std::path::PathBuf {
    let directory = root.join(directory);
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("SKILL.md");
    fs::write(&path, contents).unwrap();
    path
}

#[tokio::test]
async fn codex_listing_uses_the_app_server_result_when_available() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let server_path = write_skill(&root, "provider", "# Server skill\n");
    write_skill(
        &root,
        ".agents/skills/local",
        "---\ndescription: Fallback only\n---\n",
    );
    let script = root.join("stub-app-server");
    let result = serde_json::json!({"id": 2, "result": {"data": [{ "skills": [{
        "name": "remote-list", "description": "Listed by the app server", "path": server_path, "enabled": true,
    }]}]}});
    fs::write(&script, format!("#!/bin/sh\nread -r init\ncase \"$init\" in *initialize*) ;; *) exit 1;; esac\nprintf '%s\\n' '{{\"id\":1,\"result\":{{}}}}'\nread -r initialized\nread -r list\ncase \"$list\" in *skills/list*) ;; *) exit 1;; esac\ncat <<'RESULT'\n{result}\nRESULT\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut settings = config(&root);
    settings.skills.enabled = true;
    settings.agents.codex.path = Some(script);
    let files = Files::new(&settings);
    let reports = files
        .report(ReportRequest {
            roots: &settings.roots,
            refresh: None,
            capabilities: &[KnownCapability::Skills],
        })
        .await
        .unwrap();
    let Some(FileReport::Skills { codex, .. }) = reports.last() else {
        panic!("expected Codex skills");
    };
    assert_eq!(
        codex
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        ["remote-list"]
    );
}
