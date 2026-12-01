//! The in-memory store commits serialized state with each event receipt.

use runner_protocol::envelope::{EventEnvelope, EventHeader};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{RunnerId, StreamId};
use runner_protocol::wire::{PositiveCount, Timestamp};

use crate::incoming::{IncomingEvent, Payload};
use crate::{MemoryStore, RunnerState, RunnerStore, StoreError, StoreOutcome};

#[tokio::test]
async fn storing_an_event_commits_a_json_checkpoint_with_its_receipt() {
    let store = MemoryStore::default();
    let runner = RunnerId::new("runner").unwrap();
    let stream = StreamId::new("stream").unwrap();
    let incoming = IncomingEvent {
        stream_id: stream.clone(),
        event_number: PositiveCount::ONE,
        payload: Payload::Event(Box::new(EventEnvelope {
            header: EventHeader {
                stream_id: stream.clone(),
                event_number: PositiveCount::ONE,
                occurred_at: Timestamp::from_millis(0).unwrap(),
            },
            event: Event::Builtin(BuiltinEvent::RunnerReady),
        })),
    };

    assert!(matches!(
        store.store_event(&runner, incoming).await.unwrap(),
        StoreOutcome::Stored { .. }
    ));
    let restored: RunnerState = {
        let mut histories = store.0.lock().unwrap();
        let history = histories.get_mut(&runner).unwrap();
        let checkpoint = history.state.replace(b"null".to_vec());
        assert!(
            checkpoint.is_some(),
            "the store must commit a JSON checkpoint"
        );
        serde_json::from_slice(&checkpoint.unwrap()).unwrap()
    };
    assert_eq!(
        restored.position(&stream).confirmed_through,
        Some(PositiveCount::ONE)
    );
    assert!(matches!(
        store.load_stream(&runner, &stream).await,
        Err(StoreError)
    ));
    let receipts = store.receipts(&runner, &stream).unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].event_number, PositiveCount::ONE);
}
