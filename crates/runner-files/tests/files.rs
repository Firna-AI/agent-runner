//! File capture, bounded reads, and turn baselines over real local roots.

mod support;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use runner_core::file_service::FileUpdate;
use runner_core::protocol::files::reads::{FileDiff, FileError, FileRead};
use runner_core::protocol::files::reports::ChangeKind;
use runner_core::protocol::ids::{CommandId, ThreadId, TurnId};
use runner_core::protocol::turn_events::TurnContext;
use runner_core::protocol::wire::Count;
use runner_core::{FileReport, FileReporter, ReportRequest};
use runner_files::Files;
use tempfile::tempdir;

use support::config;

#[tokio::test]
async fn snapshots_and_diff_use_the_remote_merge_base_and_keep_context_tree_only() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("notes"), "base\n").unwrap();
    commit(root, "base");
    git(root, &["update-ref", "refs/remotes/origin/base", "HEAD"]);
    fs::write(root.join("notes"), "base\ncommitted\n").unwrap();
    commit(root, "work");
    git(root, &["branch", "base"]);
    git(root, &["config", "branch.work.gh-merge-base", "base"]);
    fs::write(root.join("notes"), "base\ncommitted\ndirty\n").unwrap();
    fs::write(root.join("new"), "new\n").unwrap();
    let mut settings = config(root);
    settings.roots[0].base_branch = Some("missing".into());
    settings.files.context_folder = true;
    let files = Files::new(&settings);
    Files::new(&settings);
    assert!(
        root.join(".context/attachments").is_dir(),
        "setting prepares the context folder"
    );
    fs::write(root.join(".context/brief"), "reference").unwrap();
    let reports = files
        .report(ReportRequest {
            roots: &settings.roots,
            refresh: None,
            explicit_refresh: false,
            capabilities: &[],
        })
        .await
        .unwrap();
    let [
        FileReport::Changes {
            report: changes, ..
        },
        FileReport::Tree { report: tree, .. },
    ] = reports.as_slice()
    else {
        panic!("expected a Git changes report followed by the tree");
    };
    assert_eq!(changes.base_branch.as_deref(), Some("base"));
    assert_eq!(changes.unpushed_commits.get(), 1);
    assert_eq!(changes.uncommitted_file_count.get(), 2);
    assert_eq!(
        changes
            .files
            .iter()
            .map(|entry| (
                entry.file.path.as_str(),
                entry.file.change,
                entry.file.added.get(),
                entry.uncommitted
            ))
            .collect::<Vec<_>>(),
        vec![
            ("new", ChangeKind::Untracked, 1, true),
            ("notes", ChangeKind::Modified, 2, true)
        ]
    );
    assert!(
        tree.entries
            .iter()
            .any(|entry| entry.path == ".context/brief")
    );
    assert_eq!(
        fs::read_to_string(root.join(".git/info/exclude"))
            .unwrap()
            .lines()
            .filter(|rule| *rule == "/.context/")
            .count(),
        1
    );
    let diff = files
        .operations()
        .diff(
            &settings.roots[0],
            &FileDiff {
                command_id: CommandId::new("diff").unwrap(),
                root_id: settings.roots[0].id.clone(),
                path: "notes".into(),
                base_branch: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(diff.old_content.as_deref(), Some("base\n"));
    assert_eq!(
        diff.new_content.as_deref(),
        Some("base\ncommitted\ndirty\n")
    );
    assert!(diff.patch.contains("+dirty"));
    let explicit = files
        .operations()
        .diff(
            &settings.roots[0],
            &FileDiff {
                command_id: CommandId::new("override").unwrap(),
                root_id: settings.roots[0].id.clone(),
                path: "notes".into(),
                base_branch: Some("work".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(explicit.base_branch.as_deref(), Some("work"));
    assert_eq!(explicit.old_content.as_deref(), Some("base\ncommitted\n"));
}

#[tokio::test]
async fn reads_follow_in_root_links_and_reject_escape_and_git_metadata() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "internal").unwrap();
    fs::write(root.join("file"), "five\n").unwrap();
    fs::write(directory.path().join("outside"), "outside").unwrap();
    symlink(root.join("file"), root.join("internal")).unwrap();
    symlink(directory.path().join("outside"), root.join("escape")).unwrap();
    symlink(root.join(".git"), root.join("metadata")).unwrap();
    let settings = config(&root);
    let files = Files::new(&settings);
    let root = &settings.roots[0];
    for path in ["escape", ".git/config", "metadata/config", "../outside"] {
        let command = read_request(&root.id, path, 20);
        assert!(
            matches!(
                files.operations().read(root, &command).await,
                Err(FileError::Unavailable { .. })
            ),
            "{path}"
        );
    }
    let result = files
        .operations()
        .read(root, &read_request(&root.id, "internal", 5))
        .await;
    assert!(
        matches!(result, Ok(ref file) if file.path == "internal" && file.bytes == b"five\n"),
        "the in-root link should read the target bytes"
    );
    let result = files
        .operations()
        .read(root, &read_request(&root.id, "internal", 4))
        .await;
    assert!(
        matches!(result, Err(FileError::TooLarge { size_bytes, limit_bytes, .. }) if size_bytes.get() == 5 && limit_bytes.get() == 4)
    );
}

#[tokio::test]
async fn checkpoint_compares_actual_turn_content_including_reverts_and_commits() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("reverted"), "base\n").unwrap();
    fs::write(root.join("unchanged"), "base\n").unwrap();
    commit(root, "base");
    fs::write(root.join("reverted"), "base\ndirty before\n").unwrap();
    fs::write(root.join("unchanged"), "also dirty before\n").unwrap();
    let settings = config(root);
    let files = Files::new(&settings);
    let turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    };
    let baseline = files.checkpoint(&settings.roots, &turn).await.unwrap();
    assert!(baseline.is_some(), "Git work tree needs a turn baseline");
    fs::write(root.join("reverted"), "base\n").unwrap();
    fs::write(root.join("created"), "new\n").unwrap();
    commit(root, "during turn");
    let changes = baseline.unwrap().changes().await.unwrap();
    assert_eq!(
        changes
            .files
            .iter()
            .map(|entry| (
                entry.file.path.as_str(),
                entry.file.change,
                entry.file.added.get(),
                entry.file.removed.get()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("created", ChangeKind::Added, 1, 0),
            ("reverted", ChangeKind::Modified, 0, 1)
        ]
    );
}

#[tokio::test]
async fn native_watch_invalidates_a_file_after_an_edit() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("watch.txt");
    fs::write(&path, "before").unwrap();
    let mut settings = config(directory.path());
    settings.runner.state_file = directory.path().join("state.json");
    let files = Files::new(&settings);
    let updates = files.operations().updates();
    assert!(
        updates.is_some(),
        "file service must supply native watch notifications"
    );
    let mut updates = updates.unwrap();
    fs::write(&settings.runner.state_file, "{}").unwrap();
    fs::write(path, "after").unwrap();
    let update = tokio::time::timeout(Duration::from_secs(5), updates.next())
        .await
        .unwrap();
    assert!(
        matches!(update, Some(FileUpdate::Root { root_id, paths: Some(paths) }) if root_id == settings.roots[0].id && paths == ["watch.txt"])
    );
}

#[tokio::test]
async fn native_watches_can_restart_after_their_feed_closes() {
    let directory = tempdir().unwrap();
    let files = Files::new(&config(directory.path()));
    let first = files.operations().updates().unwrap();
    assert!(files.operations().updates().is_none());
    drop(first);
    assert!(files.operations().updates().is_some());
}

fn read_request(root_id: &runner_core::protocol::ids::RootId, path: &str, limit: u64) -> FileRead {
    FileRead {
        command_id: CommandId::new("read").unwrap(),
        root_id: root_id.clone(),
        path: path.into(),
        max_bytes: Count::new(limit).unwrap(),
    }
}

fn git(root: &Path, args: &[&str]) -> Output {
    let result = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn commit(root: &Path, subject: &str) {
    git(root, &["add", "--all"]);
    git(root, &["commit", "-m", subject]);
}
