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
            explicit_refresh: false,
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
    let input =
        skills.codex_inputs("~~~\n/plan\n~~~\n` /plan ` /review /review\n```\n/plan\n```\n/plan");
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
            explicit_refresh: false,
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

#[tokio::test]
async fn linked_skill_targets_refresh_the_catalogue() {
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use runner_core::file_service::FileUpdate;
    use runner_core::protocol::files::reports::RefreshReport;

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let source = write_skill(&root, "definitions", "---\ndescription: Original\n---\n");
    let skill = root.join(".claude/skills/notes");
    fs::create_dir_all(&skill).unwrap();
    symlink(&source, skill.join("SKILL.md")).unwrap();
    let mut settings = config(&root);
    settings.skills.enabled = true;
    settings.agents.codex.path = Some(root.join("unavailable-app-server"));
    let files = Files::new(&settings);
    let inventory = |refresh, explicit_refresh| ReportRequest {
        roots: &settings.roots,
        refresh,
        explicit_refresh,
        capabilities: &[KnownCapability::Skills],
    };
    let initial = files.report(inventory(None, false)).await.unwrap();
    let Some(FileReport::Skills { claude, .. }) = initial.last() else {
        panic!("expected skill inventory");
    };
    assert_eq!(claude[0].description, "Original");
    let mut updates = files.operations().updates().unwrap();
    fs::write(&source, "---\ndescription: Updated\n---\n").unwrap();
    let changed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(update) = updates.next().await {
            if matches!(update, FileUpdate::Skills) {
                return true;
            }
        }
        false
    })
    .await;
    assert!(
        matches!(changed, Ok(true)),
        "the linked file's edit should announce a skill report"
    );
    let refreshed = files
        .report(inventory(Some(&RefreshReport::Skills), false))
        .await
        .unwrap();
    let Some(FileReport::Skills { claude, .. }) = refreshed.last() else {
        panic!("expected updated skills");
    };
    assert_eq!(claude[0].description, "Updated");
}
