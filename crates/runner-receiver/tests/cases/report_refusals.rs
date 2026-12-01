//! Repairs for reports refused after they decode.

use std::sync::Arc;

use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::files::reports::RefreshReport;
use runner_receiver::protocol::handshake::{Capability, KnownCapability};
use runner_receiver::protocol::optional_reports::{ListeningPort, PortsUpdated};
use runner_receiver::protocol::refusals::RefusalReason;
use runner_receiver::{MemoryStore, RunnerStore};

use crate::support::{connected, delivery, hello, refused};

#[tokio::test]
async fn refused_ports_with_duplicate_report_keys_request_one_refresh() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello
        .capabilities
        .push(Capability::Known(KnownCapability::Ports));
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let report = BuiltinEvent::PortsUpdated(PortsUpdated {
        refresh_command_id: None,
        ports: (10_000..10_065)
            .map(|port| ListeningPort {
                port,
                name: None,
                folder: None,
            })
            .collect(),
    });
    peer.send_event_with_duplicate_report_keys(&hello, 1, report)
        .await;

    let delivery = delivery(&mut receiver).await;
    assert_eq!(delivery.ended_turn, None);
    refused(delivery, "ports.updated", RefusalReason::Invalid);
    peer.confirm(&hello, 1).await;
    let repair = peer.repair().await;
    assert_eq!(repair.report, RefreshReport::Ports);
    let position = store
        .load_stream(&hello.runner_id, &hello.stream_id)
        .await
        .unwrap();
    assert_eq!(position.pending_repairs, [repair]);
    drop(receiver);
    assert_eq!(peer.read().await, None);
}
