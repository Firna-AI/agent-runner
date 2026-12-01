//! Rebuild native watches when a restore marker appears.

#![cfg(feature = "boat")]

mod support;

use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use runner_core::file_service::FileUpdate;
use runner_core::protocol::ids::RootId;
use runner_core::{FileReporter, RootSettings};
use runner_files::Files;
use tempfile::tempdir;
use tokio::time::{advance, timeout};

use support::config;

#[tokio::test(start_paused = true)]
async fn new_restore_marker_rescans_and_rewatches_each_root() {
    let directory = tempdir().unwrap();
    let path = directory.path();
    let mut settings = config(&path.join("first"));
    settings.boat.restore_marker = path.join("restore-ended");
    settings.roots.push(RootSettings {
        id: RootId::new("second").unwrap(),
        path: path.join("second"),
        base_branch: None,
    });
    let before = path.join("before");
    let after = path.join("after");
    for root in &settings.roots {
        let name = root.id.as_str();
        fs::create_dir_all(before.join(name)).unwrap();
        fs::create_dir_all(after.join(name)).unwrap();
        symlink(before.join(name), &root.path).unwrap();
    }
    let files = Files::new(&settings);
    let mut updates = files.operations().updates().unwrap();
    for root in &settings.roots {
        fs::remove_file(&root.path).unwrap();
        symlink(after.join(root.id.as_str()), &root.path).unwrap();
    }
    fs::write(&settings.boat.restore_marker, "").unwrap();
    let mut rescanned = Vec::new();
    advance(Duration::from_secs(1)).await;
    for _ in &settings.roots {
        let update = timeout(Duration::from_secs(5), updates.next())
            .await
            .expect("the marker must request a rescan");
        let Some(FileUpdate::Root {
            root_id,
            paths: None,
        }) = update
        else {
            panic!("expected a full rescan");
        };
        rescanned.push(root_id);
    }
    rescanned.sort();
    assert_eq!(
        rescanned,
        [settings.roots[0].id.clone(), settings.roots[1].id.clone()]
    );

    assert!(
        timeout(Duration::from_secs(5), updates.next())
            .await
            .is_err(),
        "each root rescans once"
    );

    tokio::time::resume();
    fs::write(after.join("repo/file.txt"), "after restore").unwrap();
    let update = timeout(Duration::from_secs(10), updates.next())
        .await
        .unwrap();
    assert!(
        matches!(update, Some(FileUpdate::Root { root_id, paths: Some(paths) })
        if root_id == settings.roots[0].id && paths == ["file.txt"])
    );
}

#[tokio::test(start_paused = true)]
async fn restore_marker_present_at_watch_start_is_ignored() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("root");
    fs::create_dir(&root).unwrap();
    let mut settings = config(&root);
    settings.boat.restore_marker = directory.path().join("already-restored");
    fs::write(&settings.boat.restore_marker, "").unwrap();
    let files = Files::new(&settings);
    let mut updates = files.operations().updates().unwrap();
    assert!(
        timeout(Duration::from_secs(3), updates.next())
            .await
            .is_err()
    );
}
