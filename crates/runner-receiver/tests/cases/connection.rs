//! Handshakes, cursor behavior, and connection-local delivery over pipes.

use std::sync::Arc;

use async_trait::async_trait;
use runner_receiver::protocol::backend_tools::BackendTool;
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::extensions::ExtensionName;
use runner_receiver::protocol::handshake::{Capability, Hello, KnownCapability};
use runner_receiver::protocol::ids::{BackendToolName, CommandId, ThreadId, TurnId};
use runner_receiver::protocol::limits::MAX_EVENT_BYTES;
use runner_receiver::protocol::refusals::RefusalReason;
use runner_receiver::protocol::sensitive::{JsonObject, SensitiveString};
use runner_receiver::protocol::turn_events::TurnContext;
use runner_receiver::{
    Acceptance, Error, MemoryStore, Received, Receiver, StoredEvent, WelcomeOptions,
};

use crate::support::{bounded, connected, delivery, envelope, hello, pipe, refused};

struct Policy;

#[async_trait]
impl Acceptance for Policy {
    async fn accept(&self, hello: &Hello, _: Option<&SensitiveString>) -> Option<WelcomeOptions> {
        (hello.release.version == "1.0.0").then(|| WelcomeOptions {
            capabilities: vec![
                Capability::Known(KnownCapability::Ports),
                Capability::Known(KnownCapability::Update),
            ],
            extensions: vec![
                ExtensionName::new("example").unwrap(),
                ExtensionName::new("absent").unwrap(),
            ],
            tools: vec![BackendTool {
                name: BackendToolName::new("lookup").unwrap(),
                description: "Look up a value".to_owned(),
                input_schema: JsonObject::default(),
            }],
        })
    }
}

#[tokio::test]
async fn welcomes_an_approved_runner_with_the_selected_offers_and_tools() {
    let (transport, mut peer) = pipe();
    let mut hello = hello();
    hello.capabilities = vec![
        Capability::Known(KnownCapability::Ports),
        Capability::Unknown("future".to_owned()),
    ];
    hello.extensions = vec![ExtensionName::new("example").unwrap()];
    peer.send(&Message::Hello(hello.clone())).await;

    let receiver = bounded(Receiver::accept(
        transport,
        None,
        Arc::new(MemoryStore::default()),
        &Policy,
    ))
    .await
    .unwrap();
    let Some(Message::Welcome(welcome)) = peer.read().await else {
        panic!("expected welcome");
    };
    assert_eq!(
        (receiver.hello(), welcome.protocol_version),
        (&hello, hello.protocol_version)
    );
    assert_eq!(welcome.accepted_protocol_versions, [hello.protocol_version]);
    assert_eq!(welcome.stream_id, hello.stream_id);
    assert_eq!(welcome.confirmed_through.get(), 0);
    assert_eq!(
        welcome.capabilities,
        [Capability::Known(KnownCapability::Ports)]
    );
    assert_eq!(welcome.extensions, hello.extensions);
    assert_eq!(welcome.tools[0].name.as_str(), "lookup");
}

#[tokio::test]
async fn closes_without_welcome_when_policy_declines() {
    let (transport, mut peer) = pipe();
    let mut hello = hello();
    hello.release.version = "0.1.0".to_owned();
    peer.send(&Message::Hello(hello)).await;

    let result = bounded(Receiver::accept(
        transport,
        None,
        Arc::new(MemoryStore::default()),
        &Policy,
    ))
    .await;

    assert!(matches!(result, Err(Error::Rejected)));
    assert!(peer.read().await.is_none());
}

#[tokio::test]
async fn refuses_events_for_a_capability_and_an_extension_omitted_from_welcome() {
    let (transport, mut peer) = pipe();
    let mut hello = hello();
    hello.capabilities = vec![Capability::Known(KnownCapability::Skills)];
    hello.extensions = vec![ExtensionName::new("unaccepted").unwrap()];
    peer.send(&Message::Hello(hello.clone())).await;
    let mut receiver = bounded(Receiver::accept(
        transport,
        None,
        Arc::new(MemoryStore::default()),
        &Policy,
    ))
    .await
    .unwrap();
    let Some(Message::Welcome(welcome)) = peer.read().await else {
        panic!("expected welcome");
    };
    assert!(welcome.capabilities.is_empty());
    assert!(welcome.extensions.is_empty());

    for (number, event, event_type) in [
        (
            1,
            r#"{"type":"skills.updated","claude":[],"codex":[]}"#,
            "skills.updated",
        ),
        (2, r#"{"type":"ext.unaccepted.updated"}"#, "unknown"),
    ] {
        peer.send_event_json(&hello, number, event).await;
        let marker = refused(
            delivery(&mut receiver).await,
            event_type,
            RefusalReason::Invalid,
        );
        assert_eq!(marker.event_number.get(), number);
        peer.confirm(&hello, number).await;
    }
}

#[tokio::test]
async fn overlapping_connections_commit_once_and_confirm_the_current_cursor() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut first, mut one) = connected(store.clone(), &hello).await;
    one.send(&envelope(&hello, 1, BuiltinEvent::RunnerReady))
        .await;
    one.confirm(&hello, 1).await;
    assert!(matches!(
        delivery(&mut first).await.event,
        StoredEvent::Builtin(_)
    ));

    let (mut second, mut two) = connected(store.clone(), &hello).await;
    assert_eq!(second.welcome().confirmed_through.get(), 1);
    let repeated = envelope(&hello, 2, BuiltinEvent::RunnerReady);
    tokio::join!(one.send(&repeated), two.send(&repeated));
    tokio::join!(one.confirm(&hello, 2), two.confirm(&hello, 2));
    let receipts = store.receipts(&hello.runner_id, &hello.stream_id).unwrap();
    assert_eq!(
        receipts
            .iter()
            .map(|receipt| receipt.event_number.get())
            .collect::<Vec<_>>(),
        [1, 2]
    );

    let delivered = bounded(async {
        tokio::select! {
            event = first.next() => event,
            event = second.next() => event,
        }
    })
    .await;
    assert!(matches!(delivered, Some(Ok(Received::Event(_)))));
    one.send(&envelope(&hello, 1, BuiltinEvent::RunnerReady))
        .await;
    one.confirm(&hello, 2).await;
    drop((one, two));
    assert!(bounded(first.next()).await.is_none());
    assert!(bounded(second.next()).await.is_none());
}

#[tokio::test]
async fn a_gap_closes_the_connection_with_no_confirm_or_new_receipt() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let commands = receiver.commands();
    peer.send(&envelope(&hello, 2, BuiltinEvent::RunnerReady))
        .await;

    assert!(matches!(
        bounded(receiver.next()).await,
        Some(Err(Error::EventGap {
            received: 2,
            confirmed_through: 0
        }))
    ));
    assert!(peer.read().await.is_none());
    assert!(
        store
            .receipts(&hello.runner_id, &hello.stream_id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        commands
            .send(Command::Builtin(BuiltinCommand::StatsRead(
                CommandIdentity {
                    command_id: CommandId::new("sample").unwrap()
                }
            )))
            .await,
        Err(Error::Closed)
    );
}

#[tokio::test]
async fn closes_when_a_malformed_event_has_no_readable_position() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    peer.send_bytes(br#"{"type":"event","streamId":"stream-1","event":{"type":"runner.ready"}}"#)
        .await;

    assert!(matches!(
        bounded(receiver.next()).await,
        Some(Err(Error::UnreadableEvent))
    ));
    assert!(peer.read().await.is_none());
    assert!(
        store
            .receipts(&hello.runner_id, &hello.stream_id)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn commits_one_payload_free_marker_for_each_refusal_reason() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let large = format!(
        r#"{{"type":"runner.ready","padding":"{}"}}"#,
        "x".repeat(MAX_EVENT_BYTES)
    );
    peer.send_event_json(&hello, 1, &large).await;
    let marker = refused(
        delivery(&mut receiver).await,
        "runner.ready",
        RefusalReason::TooLarge,
    );
    assert_eq!(marker.event_number.get(), 1);
    peer.confirm(&hello, 1).await;
    peer.send_event_json(&hello, 1, &large).await;
    peer.confirm(&hello, 1).await;

    peer.send_event_json(
        &hello,
        2,
        r#"{"type":"private-unrecognized","text":"private-payload"}"#,
    )
    .await;
    let marker = refused(
        delivery(&mut receiver).await,
        "unknown",
        RefusalReason::Invalid,
    );
    assert_eq!(marker.event_number.get(), 2);
    peer.confirm(&hello, 2).await;

    let turn = TurnContext {
        thread_id: ThreadId::new("unknown-thread").unwrap(),
        turn_id: TurnId::new("unknown-turn").unwrap(),
    };
    peer.send(&envelope(&hello, 3, BuiltinEvent::TurnThinking(turn)))
        .await;
    let marker = refused(
        delivery(&mut receiver).await,
        "turn.thinking",
        RefusalReason::TurnNotActive,
    );
    assert_eq!(marker.event_number.get(), 3);
    peer.confirm(&hello, 3).await;

    let receipts = store.receipts(&hello.runner_id, &hello.stream_id).unwrap();
    assert_eq!(receipts.len(), 3);
    let persisted = serde_json::to_string(&receipts).unwrap();
    assert!(!persisted.contains("private-"));
    assert!(!persisted.contains("padding"));
}
