//! Diff replies and watch reports over a negotiated runner connection.

#[path = "support/git.rs"]
mod git_support;
#[path = "support/session.rs"]
mod session;
mod support;

use std::fs;
use std::os::unix::fs::symlink;

use runner_core::OutputFilter;
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::files::reads::{DiffContent, FileDiff, FileDiffOutcome};
use runner_core::protocol::files::reports::{
    FilesChanged, RefreshReport, ReportRefresh, SnapshotReport, TreeChange,
};
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{CommandId, RootId};
use runner_core::protocol::replies::Reply;
use runner_core::protocol::sensitive::SensitiveString;
use tempfile::tempdir;

use git_support::{commit, git};
use session::Session;
use support::config;

#[tokio::test]
async fn file_diff_masks_multiline_secrets_on_added_removed_and_context_lines() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(
        root.join("notes"),
        "same\nstart=old-one\nshared-two\nold-three=end\nend\n",
    )
    .unwrap();
    commit(root, "base");
    fs::write(
        root.join("notes"),
        "same\nstart=new-one\nshared-two\nnew-three=end\nend\n",
    )
    .unwrap();
    let filter = OutputFilter::default();
    for secret in [
        "old-one\nshared-two\nold-three",
        "new-one\nshared-two\nnew-three",
    ] {
        filter
            .register_secret(&SensitiveString::new(secret))
            .unwrap();
    }
    let settings = config(root);
    let root_id = settings.roots[0].id.clone();
    let session = Session::start(settings, filter, &[]).await;
    session.ready().await;

    let reply = diff(&session, &root_id, "notes", "masked-diff").await;
    assert_eq!(
        reply.old_content.as_deref(),
        Some("same\nstart=[redacted]=end\nend\n")
    );
    assert_eq!(
        reply.new_content.as_deref(),
        Some("same\nstart=[redacted]=end\nend\n")
    );
    assert!(reply.patch.contains(
        " same\n-start=[redacted]\n+start=[redacted]\n [redacted]\n-[redacted]=end\n+[redacted]=end\n end\n"
    ), "{}", reply.patch);
    session.close().await;
}

#[tokio::test]
async fn file_diff_masks_a_secret_fragment_in_the_hunk_label() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    let prefix = "credential-start\ncredential-end\n 0\n 1\n 2\n 3\n 4\n 5\n";
    fs::write(root.join("notes"), format!("{prefix} before\n")).unwrap();
    commit(root, "base");
    fs::write(root.join("notes"), format!("{prefix} after\n")).unwrap();
    let filter = OutputFilter::default();
    filter
        .register_secret(&SensitiveString::new("credential-start\ncredential-end"))
        .unwrap();
    let settings = config(root);
    let root_id = settings.roots[0].id.clone();
    let session = Session::start(settings, filter, &[]).await;
    session.ready().await;

    let reply = diff(&session, &root_id, "notes", "masked-label").await;
    assert!(
        reply.patch.contains("@@ -6,4 +6,4 @@ [redacted]\n"),
        "{}",
        reply.patch
    );
    assert!(
        reply.patch.contains("- before\n+ after\n"),
        "{}",
        reply.patch
    );
    session.close().await;
}

#[tokio::test]
async fn watch_upserts_every_reported_path_whose_followed_file_changed() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("target"), "before").unwrap();
    fs::hard_link(root.join("target"), root.join("hard-link")).unwrap();
    symlink("target", root.join("symlink")).unwrap();
    let settings = config(root);
    let root_id = settings.roots[0].id.clone();
    let session = Session::start(settings, OutputFilter::default(), &[]).await;
    session.ready().await;

    fs::write(root.join("target"), "longer after").unwrap();
    session.notify(root_id, &["target"]);
    let delta = tree_delta(&session).await;
    assert_eq!(upserts(&delta), ["hard-link", "symlink", "target"]);
    session.close().await;
}

#[tokio::test]
async fn moving_the_same_base_upserts_diffs_with_different_old_blobs() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("notes"), "old one\n").unwrap();
    fs::write(
        root.join("before"),
        "first\nsecond\nthird\nfourth\nold one\n",
    )
    .unwrap();
    commit(root, "first base");
    git(root, &["update-ref", "refs/remotes/origin/base", "HEAD"]);
    fs::write(root.join("notes"), "old two\n").unwrap();
    fs::write(
        root.join("before"),
        "first\nsecond\nthird\nfourth\nold two\n",
    )
    .unwrap();
    commit(root, "second base");
    git(root, &["update-ref", "refs/remotes/origin/work", "HEAD"]);
    fs::write(root.join("notes"), "current\n").unwrap();
    fs::remove_file(root.join("before")).unwrap();
    fs::write(
        root.join("after"),
        "first\nsecond\nthird\nfourth\ncurrent\n",
    )
    .unwrap();
    let mut settings = config(root);
    settings.roots[0].base_branch = Some("base".into());
    let root_id = settings.roots[0].id.clone();
    let session = Session::start(settings, OutputFilter::default(), &[]).await;
    session.ready().await;
    let before = diff(&session, &root_id, "after", "first-diff").await;
    assert_eq!(
        before.old_content.as_deref(),
        Some("first\nsecond\nthird\nfourth\nold one\n")
    );

    git(root, &["update-ref", "refs/remotes/origin/base", "HEAD"]);
    session.notify(root_id.clone(), &["notes"]);
    let delta = tree_delta(&session).await;
    assert_eq!(upserts(&delta), ["after", "notes"]);
    let after = diff(&session, &root_id, "after", "second-diff").await;
    assert_eq!(
        after.old_content.as_deref(),
        Some("first\nsecond\nthird\nfourth\nold two\n")
    );
    session.close().await;
}

#[tokio::test]
async fn watch_and_refresh_keep_the_negotiated_context_selection() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-b", "work"]);
    fs::write(root.join("notes"), "base\n").unwrap();
    commit(root, "base");
    let mut settings = config(root);
    settings.files.context_folder = true;
    let root_id = settings.roots[0].id.clone();
    let session = Session::start(
        settings,
        OutputFilter::default(),
        &[KnownCapability::ContextFolder],
    )
    .await;
    session.ready().await;

    fs::write(root.join(".context/brief"), "reference").unwrap();
    session.notify(root_id.clone(), &[".context/brief"]);
    assert_eq!(upserts(&tree_delta(&session).await), [".context/brief"]);

    session
        .command(BuiltinCommand::ReportRefresh(ReportRefresh {
            command_id: CommandId::new("tree-refresh").unwrap(),
            report: RefreshReport::Tree { root_id },
        }))
        .await;
    let BuiltinEvent::FileSnapshot(snapshot) = session.event().await else {
        panic!("expected the refreshed tree");
    };
    let SnapshotReport::Tree(tree) = snapshot.report else {
        panic!("expected a tree report");
    };
    assert_eq!(
        tree.entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        [
            ".context",
            ".context/attachments",
            ".context/brief",
            "notes"
        ]
    );
    session.close().await;
}

async fn diff(session: &Session, root_id: &RootId, path: &str, id: &str) -> DiffContent {
    let command_id = CommandId::new(id).unwrap();
    session
        .command(BuiltinCommand::FileDiff(FileDiff {
            command_id: command_id.clone(),
            root_id: root_id.clone(),
            path: path.into(),
            base_branch: None,
        }))
        .await;
    let Message::Reply(Reply::FileDiff(reply)) = session.receive().await else {
        panic!("expected a diff reply");
    };
    assert_eq!(reply.command_id, command_id);
    let FileDiffOutcome::Success { diff, .. } = reply.result else {
        panic!("expected a successful diff");
    };
    diff
}

async fn tree_delta(session: &Session) -> FilesChanged {
    let BuiltinEvent::FilesChanged(delta) = session.event().await else {
        panic!("expected a tree delta");
    };
    delta
}

fn upserts(delta: &FilesChanged) -> Vec<&str> {
    delta
        .changes
        .iter()
        .map(|change| {
            let TreeChange::Upsert { entry } = change else {
                panic!("expected an upsert, got {change:?}");
            };
            entry.path.as_str()
        })
        .collect()
}
