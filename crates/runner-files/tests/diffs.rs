//! Git diffs use one captured identity and preserve Git metadata.

#[path = "support/git.rs"]
mod git_support;
mod support;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use runner_core::FileReporter;
use runner_core::protocol::files::reads::{DiffContent, FileDiff};
use runner_core::protocol::ids::CommandId;
use runner_files::Files;
use tempfile::tempdir;

use git_support::{commit, git};
use support::config;

#[tokio::test]
async fn directory_links_resolve_to_one_git_file_identity() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::create_dir(root.join("tracked")).unwrap();
    fs::write(root.join("tracked/notes"), "base\n").unwrap();
    commit(root, "base");
    symlink("tracked", root.join("alias")).unwrap();
    fs::write(root.join("tracked/notes"), "change\n").unwrap();

    let diff = diff(root, "alias/notes").await;
    assert_eq!(diff.path, "alias/notes");
    assert_eq!(diff.old_content.as_deref(), Some("base\n"));
    assert_eq!(diff.new_content.as_deref(), Some("change\n"));
    assert!(diff.patch.contains("-base\n+change\n"), "{}", diff.patch);
}

#[tokio::test]
async fn patch_matches_the_captured_bytes_with_git_line_endings() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    git(root, &["config", "core.autocrlf", "input"]);
    fs::write(root.join("notes"), "base\n").unwrap();
    commit(root, "base");
    fs::write(root.join("notes"), "change\r\n").unwrap();

    let diff = diff(root, "notes").await;
    assert_eq!(diff.old_content.as_deref(), Some("base\n"));
    assert_eq!(diff.new_content.as_deref(), Some("change\r\n"));
    assert!(diff.patch.contains("-base\n+change\r\n"), "{}", diff.patch);
}

#[tokio::test]
async fn patch_keeps_rename_and_mode_metadata() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    git(root, &["config", "core.filemode", "true"]);
    fs::write(root.join("before"), "content\n").unwrap();
    commit(root, "base");
    fs::rename(root.join("before"), root.join("after")).unwrap();
    fs::set_permissions(root.join("after"), fs::Permissions::from_mode(0o755)).unwrap();

    let diff = diff(root, "after").await;
    assert_eq!(diff.old_content.as_deref(), diff.new_content.as_deref());
    assert!(diff.patch.contains("rename from before"), "{}", diff.patch);
    assert!(diff.patch.contains("rename to after"), "{}", diff.patch);
    assert!(diff.patch.contains("old mode 100644"), "{}", diff.patch);
    assert!(diff.patch.contains("new mode 100755"), "{}", diff.patch);
}

async fn diff(root: &std::path::Path, path: &str) -> DiffContent {
    let settings = config(root);
    let root = &settings.roots[0];
    Files::new(&settings)
        .operations()
        .diff(
            root,
            &FileDiff {
                command_id: CommandId::new("test-diff").unwrap(),
                root_id: root.id.clone(),
                path: path.into(),
                base_branch: None,
            },
        )
        .await
        .unwrap()
}
