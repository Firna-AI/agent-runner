//! Provider-specific exports of a local fixture for a public skill checkout.

#![cfg(feature = "org-skills")]

mod support;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use runner_core::file_service::{FileUpdate, FileWarning};
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::turns::Agent;
use runner_core::{FileReport, FileReporter, ReportRequest, ServiceError, async_trait};
use runner_files::{Files, OrgSkillsFetcher};
use tempfile::tempdir;

use support::config;

struct Fixture {
    outside: PathBuf,
}

#[async_trait]
impl OrgSkillsFetcher for Fixture {
    async fn checkout(&self, repository: &str, destination: &Path) -> Result<(), ServiceError> {
        assert_eq!(repository, "https://example.test/org/skills.git");
        let shared = destination.join("skills/nested/shared");
        fs::create_dir_all(shared.join("hooks")).unwrap();
        fs::write(shared.join("SKILL.md"), "---\nname: shared\ndescription: First shared skill\nallowed-tools: Bash\nhooks: {Stop: []}\n---\nInline !`echo hello` and !$ARGUMENTS\n```!bash\necho hello\n```\n").unwrap();
        fs::write(shared.join("support.md"), "extra reading").unwrap();
        fs::write(shared.join("hooks/hook.sh"), "hook content").unwrap();
        symlink(&self.outside, shared.join("escape.md")).unwrap();
        symlink("support.md", shared.join("internal.md")).unwrap();
        symlink("no-target", shared.join("missing.md")).unwrap();
        for (folder, name) in [("review", "review"), ("shadowed", "shared")] {
            let path = destination.join("skills").join(folder);
            fs::create_dir(&path).unwrap();
            fs::write(
                path.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Shadowed org skill\n---\nOrg help.\n"),
            )
            .unwrap();
        }
        fs::create_dir_all(destination.join("commands")).unwrap();
        fs::write(destination.join("commands/unrelated.md"), "unrelated").unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn exported_org_skills_apply_precedence_and_provider_trust() {
    for trusted in [false, true] {
        let temp = tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let outside = temp.path().join("external.txt");
        fs::write(&outside, "outside the skill copy").unwrap();
        for location in [".claude/skills", ".agents/skills"] {
            let review = workspace.join(location).join("review");
            fs::create_dir_all(&review).unwrap();
            fs::write(
                review.join("SKILL.md"),
                "---\nname: review\ndescription: Workspace review\n---\nReview the changes.\n",
            )
            .unwrap();
        }
        let mut settings = config(&workspace);
        settings.skills.enabled = true;
        settings.agents.codex.path = Some(temp.path().join("unavailable-app-server"));
        settings.org_skills.repository = Some("https://example.test/org/skills.git".into());
        settings.org_skills.trusted = trusted;
        let files = Files::with_org_fetcher(&settings, Arc::new(Fixture { outside }));
        let capture = || ReportRequest {
            roots: &settings.roots,
            refresh: None,
            explicit_refresh: false,
            capabilities: &[KnownCapability::Skills],
        };
        files.report(capture()).await.unwrap();
        let operations = files.operations();
        let mut updates = operations.updates().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match updates.next().await {
                    Some(FileUpdate::Skills) => break,
                    Some(FileUpdate::Warning(FileWarning::OrgSkillsUnavailable)) | None => {
                        panic!("expected an available org skills copy")
                    }
                    Some(_) => {}
                }
            }
        })
        .await
        .unwrap();
        let reports = files.report(capture()).await.unwrap();
        let Some(FileReport::Skills { claude, codex }) = reports.last() else {
            panic!("expected skills");
        };
        for entries in [claude, codex] {
            assert_eq!(
                entries
                    .iter()
                    .map(|entry| (entry.name.as_str(), entry.description.as_str()))
                    .collect::<Vec<_>>(),
                [
                    ("review", "Workspace review"),
                    ("shared", "First shared skill")
                ]
            );
        }
        let view = operations.turn_skills(Agent::Claude).await.unwrap();
        let discovery = view.discovery_directory().unwrap().join(".claude/skills");
        assert_eq!(fs::read_dir(&discovery).unwrap().count(), 1);
        let shared = discovery.join("shared");
        let contents = fs::read_to_string(shared.join("SKILL.md")).unwrap();
        assert_eq!(contents.contains("!`echo hello`"), trusted);
        assert!(!contents.contains("allowed-tools"));
        assert!(!contents.contains("hooks:"));
        assert_eq!(
            fs::read_to_string(shared.join("internal.md")).unwrap(),
            "extra reading"
        );
        for name in ["escape.md", "missing.md", "hooks"] {
            assert_eq!(
                shared.join(name).symlink_metadata().unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
        let codex = operations.turn_skills(Agent::Codex).await.unwrap();
        let skills = codex.codex_inputs("/shared");
        assert_eq!(skills.len(), 1);
        let contents = fs::read_to_string(&skills[0].path).unwrap();
        assert!(contents.contains("! `echo hello` and ! $ARGUMENTS"));
        assert!(contents.contains("``` !bash"));
    }
}
