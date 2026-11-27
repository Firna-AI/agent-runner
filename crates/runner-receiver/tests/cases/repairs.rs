//! A refused report opens one repair per root and report kind.

use std::sync::Arc;

use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::files::reports::{
    FileSnapshot, RefreshReport, ReportPart, SnapshotReport, TreeReport,
};
use runner_receiver::protocol::handshake::{Capability, KnownCapability};
use runner_receiver::protocol::ids::RootId;
use runner_receiver::protocol::refusals::RefusalReason;
use runner_receiver::protocol::wire::{Count, PositiveCount};
use runner_receiver::{MemoryStore, StoredEvent};

use crate::support::{bounded, connected, delivery, envelope, hello, refused};

fn tree(root: &str, revision: u64, part_number: u64, part_count: u64) -> BuiltinEvent {
    BuiltinEvent::FileSnapshot(FileSnapshot {
        part: ReportPart {
            root_id: RootId::new(root).unwrap(),
            revision: PositiveCount::new(revision).unwrap(),
            part_number: PositiveCount::new(part_number).unwrap(),
            part_count: PositiveCount::new(part_count).unwrap(),
        },
        report: SnapshotReport::Tree(TreeReport {
            entries: Vec::new(),
            omitted_entry_count: Count::ZERO,
        }),
    })
}

#[tokio::test]
async fn repair_ignores_old_parts_and_marks_only_the_refused_replacement_failed() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello.roots.push(RootId::new("notes").unwrap());
    let (mut receiver, mut peer) = connected(store, &hello).await;

    peer.send(&envelope(&hello, 1, tree("repo", 1, 1, 3))).await;
    assert!(matches!(
        delivery(&mut receiver).await.event,
        StoredEvent::Builtin(_)
    ));
    peer.confirm(&hello, 1).await;

    for (number, report, expected_failed) in [
        (2, tree("repo", 1, 2, 4), false),
        (3, tree("repo", 1, 3, 3), false),
        (4, tree("notes", 1, 2, 2), false),
    ] {
        peer.send(&envelope(&hello, number, report)).await;
        let marker = refused(
            delivery(&mut receiver).await,
            "files.snapshot",
            RefusalReason::Invalid,
        );
        assert_eq!(marker.repair_failed.is_some(), expected_failed);
        peer.confirm(&hello, number).await;
        let root = match number {
            2 => "repo",
            4 => "notes",
            _ => continue,
        };
        assert_eq!(
            peer.repair().await.report,
            RefreshReport::Tree {
                root_id: RootId::new(root).unwrap()
            }
        );
    }

    peer.send(&envelope(&hello, 5, tree("repo", 1, 1, 2))).await;
    assert!(matches!(
        delivery(&mut receiver).await.event,
        StoredEvent::Builtin(_)
    ));
    peer.confirm(&hello, 5).await;

    for (number, expected_failed) in [(6, true), (7, false)] {
        peer.send(&envelope(&hello, number, tree("repo", 1, 2, 3)))
            .await;
        let marker = refused(
            delivery(&mut receiver).await,
            "files.snapshot",
            RefusalReason::Invalid,
        );
        assert_eq!(marker.repair_failed.is_some(), expected_failed);
        peer.confirm(&hello, number).await;
    }
    drop(receiver);
    assert!(peer.read().await.is_none());
}

#[tokio::test]
async fn a_refused_delta_replays_the_same_full_tree_request_until_a_report_completes() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut first, mut peer) = connected(store.clone(), &hello).await;
    peer.send_event_json(
        &hello,
        1,
        r#"{"type":"files.changed","rootId":"repo","revision":2,"changes":[]}"#,
    )
    .await;
    let marker = refused(
        delivery(&mut first).await,
        "files.changed",
        RefusalReason::Invalid,
    );
    assert!(marker.repair_failed.is_none());
    peer.confirm(&hello, 1).await;
    let command = peer.repair().await;
    assert_eq!(
        command.report,
        RefreshReport::Tree {
            root_id: RootId::new("repo").unwrap()
        }
    );

    peer.send(&envelope(&hello, 2, tree("repo", 3, 1, 2))).await;
    assert!(matches!(
        delivery(&mut first).await.event,
        StoredEvent::Builtin(_)
    ));
    peer.confirm(&hello, 2).await;
    drop(peer);
    assert!(bounded(first.next()).await.is_none());

    let (mut second, mut peer) = connected(store.clone(), &hello).await;
    assert_eq!(second.welcome().confirmed_through.get(), 2);
    assert_eq!(peer.repair().await, command);
    peer.send(&envelope(&hello, 3, tree("repo", 3, 2, 2))).await;
    assert!(matches!(
        delivery(&mut second).await.event,
        StoredEvent::Builtin(_)
    ));
    peer.confirm(&hello, 3).await;
    drop(peer);
    assert!(bounded(second.next()).await.is_none());

    let (mut third, mut peer) = connected(store, &hello).await;
    peer.send(&envelope(&hello, 4, BuiltinEvent::RunnerReady))
        .await;
    peer.confirm(&hello, 4).await;
    assert!(matches!(
        delivery(&mut third).await.event,
        StoredEvent::Builtin(_)
    ));
}

#[tokio::test]
async fn optional_report_kinds_repair_independently() {
    let mut hello = hello();
    hello.capabilities = vec![
        Capability::Known(KnownCapability::Ports),
        Capability::Known(KnownCapability::Skills),
    ];
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    let ports = r#"{"type":"ports.updated","ports":false}"#;
    let skills = r#"{"type":"skills.updated","claude":[],"codex":false}"#;
    for (number, event, name, target) in [
        (1, ports, "ports.updated", Some(RefreshReport::Ports)),
        (2, skills, "skills.updated", Some(RefreshReport::Skills)),
        (3, ports, "ports.updated", None),
        (4, skills, "skills.updated", None),
    ] {
        peer.send_event_json(&hello, number, event).await;
        let marker = refused(delivery(&mut receiver).await, name, RefusalReason::Invalid);
        assert_eq!(marker.repair_failed.is_some(), target.is_none());
        peer.confirm(&hello, number).await;
        if let Some(target) = target {
            assert_eq!(peer.repair().await.report, target);
        }
    }
    drop(receiver);
    assert!(peer.read().await.is_none());
}
