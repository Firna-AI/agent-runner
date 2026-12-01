//! Git diffs use one captured identity and preserve Git metadata.

#[path = "support/git.rs"]
mod git_support;
mod support;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use runner_core::file_service::{CapturedDiff, ReportKind};
use runner_core::protocol::files::reads::{FileDiff, FileError};
use runner_core::protocol::files::reports::{ChangeKind, EntryKind};
use runner_core::protocol::ids::CommandId;
use runner_core::{FileReport, FileReporter, ReportRequest, RootSettings};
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
    assert_eq!(diff.old.as_deref(), Some(b"base\n".as_slice()));
    assert_eq!(diff.new.as_deref(), Some(b"change\n".as_slice()));
    assert!(
        patch_text(&diff).contains("-base\n+change\n"),
        "{}",
        patch_text(&diff)
    );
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
    assert_eq!(diff.old.as_deref(), Some(b"base\n".as_slice()));
    assert_eq!(diff.new.as_deref(), Some(b"change\r\n".as_slice()));
    assert!(
        patch_text(&diff).contains("-base\n+change\r\n"),
        "{}",
        patch_text(&diff)
    );
}

#[tokio::test]
async fn patch_keeps_rename_and_mode_metadata() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    git(root, &["config", "core.filemode", "true"]);
    fs::write(root.join("before"), "first\nsecond\nthird\nfourth\nold\n").unwrap();
    commit(root, "base");
    fs::rename(root.join("before"), root.join("after")).unwrap();
    fs::write(root.join("after"), "first\nsecond\nthird\nfourth\nnew\n").unwrap();
    fs::set_permissions(root.join("after"), fs::Permissions::from_mode(0o755)).unwrap();

    let diff = diff(root, "after").await;
    assert_eq!(
        diff.old.as_deref(),
        Some(b"first\nsecond\nthird\nfourth\nold\n".as_slice())
    );
    assert_eq!(
        diff.new.as_deref(),
        Some(b"first\nsecond\nthird\nfourth\nnew\n".as_slice())
    );
    assert!(
        patch_text(&diff).contains("rename from before"),
        "{}",
        patch_text(&diff)
    );
    assert!(
        patch_text(&diff).contains("rename to after"),
        "{}",
        patch_text(&diff)
    );
    assert!(
        patch_text(&diff).contains("old mode 100644"),
        "{}",
        patch_text(&diff)
    );
    assert!(
        patch_text(&diff).contains("new mode 100755"),
        "{}",
        patch_text(&diff)
    );
}

#[tokio::test]
async fn changes_report_detects_an_edited_rename() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("before"), "first\nsecond\nthird\nfourth\nold\n").unwrap();
    commit(root, "base");
    fs::rename(root.join("before"), root.join("after")).unwrap();
    fs::write(root.join("after"), "first\nsecond\nthird\nfourth\nnew\n").unwrap();

    let settings = config(root);
    let reports = reports(&Files::new(&settings), &settings.roots).await;
    let [FileReport::Changes { report, .. }, FileReport::Tree { .. }] = reports.as_slice() else {
        panic!("expected a Git changes report followed by the tree");
    };
    assert_eq!(report.files.len(), 1);
    let file = &report.files[0].file;
    assert_eq!(file.change, ChangeKind::Renamed);
    assert_eq!(file.path, "after");
    assert_eq!(file.previous_path.as_deref(), Some("before"));
    assert_eq!((file.added.get(), file.removed.get()), (1, 1));
}

#[tokio::test]
async fn a_directory_replacing_a_file_differs_as_a_deletion() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("item"), "original file\n").unwrap();
    commit(root, "base");
    fs::remove_file(root.join("item")).unwrap();
    fs::create_dir(root.join("item")).unwrap();
    fs::write(root.join("item/child"), "new child\n").unwrap();

    let diff = diff(root, "item").await;
    assert_eq!(diff.old.as_deref(), Some(b"original file\n".as_slice()));
    assert_eq!(diff.new, None);
    assert!(
        patch_text(&diff).contains("-original file\n"),
        "{}",
        patch_text(&diff)
    );
}

#[tokio::test]
async fn a_directory_replacing_a_deleted_file_has_no_tree_change_mark() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("item"), "original file\n").unwrap();
    commit(root, "base");
    fs::remove_file(root.join("item")).unwrap();
    fs::create_dir(root.join("item")).unwrap();
    fs::write(root.join("item/child"), "new child\n").unwrap();

    let settings = config(root);
    let reports = reports(&Files::new(&settings), &settings.roots).await;
    let [FileReport::Changes { .. }, FileReport::Tree { capture, .. }] = reports.as_slice() else {
        panic!("expected a Git changes report followed by the tree");
    };
    let item = capture
        .report
        .entries
        .iter()
        .find(|entry| entry.path == "item")
        .unwrap();
    assert_eq!((item.kind, item.change), (EntryKind::Directory, None));
}

#[tokio::test]
async fn a_file_replacing_a_directory_differs_as_an_addition() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    replace_directory_with_file(root);

    let diff = diff(root, "item").await;
    assert_eq!(diff.old, None);
    assert_eq!(diff.new.as_deref(), Some(b"replacement file\n".as_slice()));
    assert!(
        patch_text(&diff).contains("+replacement file\n"),
        "{}",
        patch_text(&diff)
    );
}

#[tokio::test]
async fn a_child_of_a_directory_replaced_by_a_file_differs_as_a_deletion() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    replace_directory_with_file(root);

    let diff = diff(root, "item/nested/child").await;
    assert_eq!(diff.old.as_deref(), Some(b"original child\n".as_slice()));
    assert_eq!(diff.new, None);
    assert!(
        patch_text(&diff).contains("-original child\n"),
        "{}",
        patch_text(&diff)
    );
}

fn replace_directory_with_file(root: &std::path::Path) {
    git(root, &["init", "-b", "work"]);
    fs::create_dir_all(root.join("item/nested")).unwrap();
    fs::write(root.join("item/nested/child"), "original child\n").unwrap();
    commit(root, "base");
    fs::remove_dir_all(root.join("item")).unwrap();
    fs::write(root.join("item"), "replacement file\n").unwrap();
}

#[tokio::test]
async fn unborn_head_compares_with_an_empty_tree_even_with_a_configured_base() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("notes"), "new file\n").unwrap();

    for configured in [None, Some("missing".to_owned())] {
        let mut settings = config(root);
        settings.roots[0].base_branch = configured.clone();
        let files = Files::new(&settings);
        let reports = reports(&files, &settings.roots).await;
        let [
            FileReport::Changes {
                report: changes, ..
            },
            FileReport::Tree { capture: tree, .. },
        ] = reports.as_slice()
        else {
            panic!("expected changes and tree reports with base {configured:?}");
        };
        assert_eq!(changes.base_branch, None);
        assert_eq!(changes.unpushed_commits.get(), 0);
        assert_eq!(changes.files.len(), 1);
        assert_eq!(changes.files[0].file.change, ChangeKind::Untracked);
        assert_eq!(tree.report.entries.len(), 1);
        assert_eq!(tree.report.entries[0].path, "notes");

        let diff = diff_in(&files, &settings.roots[0], "notes").await.unwrap();
        assert_eq!(diff.base_branch, None);
        assert_eq!(diff.old, None);
        assert_eq!(diff.new.as_deref(), Some(b"new file\n".as_slice()));
        assert!(
            patch_text(&diff).contains("+new file\n"),
            "{}",
            patch_text(&diff)
        );
    }
}

async fn diff(root: &std::path::Path, path: &str) -> CapturedDiff {
    let settings = config(root);
    diff_in(&Files::new(&settings), &settings.roots[0], path)
        .await
        .expect("expected a file diff")
}

async fn diff_in(
    files: &Files,
    root: &RootSettings,
    path: &str,
) -> Result<CapturedDiff, FileError> {
    files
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
}

async fn reports(files: &Files, roots: &[RootSettings]) -> Vec<FileReport> {
    files
        .report(ReportRequest {
            roots,
            kind: ReportKind::Full,
            capabilities: &[],
        })
        .await
        .unwrap()
}

fn patch_text(diff: &CapturedDiff) -> &str {
    std::str::from_utf8(&diff.patch.bytes).unwrap()
}
