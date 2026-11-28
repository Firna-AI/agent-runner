//! Completion events and their effects on the turn lifecycle.

use std::sync::Arc;

use runner_receiver::protocol::codec;
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::files::reports::{ChangeKind, ChangedFile, TurnChangedFile};
use runner_receiver::protocol::handshake::Hello;
use runner_receiver::protocol::ids::RootId;
use runner_receiver::protocol::refusals::RefusalReason;
use runner_receiver::protocol::turn_events::{TurnCompleted, TurnContext, TurnEndState};
use runner_receiver::protocol::wire::{Count, WireBool};
use runner_receiver::{EventDelivery, MemoryStore, Receiver, StoredEvent, TurnStatus};

use crate::support::{Peer, connected, delivery, envelope, hello, refused};

use super::turns::{register, send_start, turn};

#[tokio::test]
async fn decoded_completion_with_inconsistent_files_is_refused_and_ends_the_turn() {
    let mut running = RunningTurn::start().await;
    let mut completion = running.completion();
    completion.files_unavailable = Some(WireBool::<true>);
    completion.omitted_file_count = Count::new(1).unwrap();
    let tag = completion_tag(&completion);

    let delivery = running.deliver_completion(completion).await;

    running.assert_ended(&delivery);
    refused(delivery, &tag, RefusalReason::Invalid);
    running.peer.confirm(&running.hello, 2).await;
}

#[tokio::test]
async fn accepted_completion_ends_the_turn() {
    let mut running = RunningTurn::start().await;
    let completion = running.completion();

    let delivery = running.deliver_completion(completion.clone()).await;

    running.assert_ended(&delivery);
    let StoredEvent::Builtin(event) = delivery.event else {
        panic!("expected a stored completion");
    };
    assert_eq!(event.event, BuiltinEvent::TurnCompleted(completion));
    running.peer.confirm(&running.hello, 2).await;
}

#[tokio::test]
async fn refuses_a_completion_with_201_changed_paths() {
    let mut running = RunningTurn::start().await;
    let mut completion = running.completion();
    completion.files = (0..201)
        .map(|index| changed_file(format!("file-{index}.txt")))
        .collect();

    running.assert_refused(completion).await;
}

#[tokio::test]
async fn refused_completion_with_duplicate_report_keys_ends_the_turn() {
    let mut running = RunningTurn::start().await;
    let mut completion = running.completion();
    completion.files = (0..201)
        .map(|index| changed_file(format!("file-{index}.txt")))
        .collect();
    running
        .peer
        .send_event_with_duplicate_report_keys(
            &running.hello,
            2,
            BuiltinEvent::TurnCompleted(completion),
        )
        .await;
    let delivery = delivery(&mut running.receiver).await;

    running.assert_ended(&delivery);
    refused(delivery, "turn.completed", RefusalReason::Invalid);
    running.peer.confirm(&running.hello, 2).await;
}

#[tokio::test]
async fn malformed_completion_keeps_its_type_and_ends_the_turn() {
    let mut running = RunningTurn::start().await;
    let mut event =
        serde_json::to_value(BuiltinEvent::TurnCompleted(running.completion())).unwrap();
    event["durationMs"] = serde_json::Value::Bool(false);
    let tag = event["type"].as_str().unwrap();

    running
        .peer
        .send_event_json(&running.hello, 2, &event.to_string())
        .await;
    let delivery = delivery(&mut running.receiver).await;

    refused(delivery.clone(), tag, RefusalReason::Invalid);
    running.assert_ended(&delivery);
    running.peer.confirm(&running.hello, 2).await;
}

#[tokio::test]
async fn refuses_a_completion_with_more_than_256_kib_of_changed_files() {
    let mut running = RunningTurn::start().await;
    let mut completion = running.completion();
    let directories = "long-directory-name/".repeat(100);
    completion.files = (0..150)
        .map(|index| changed_file(format!("{directories}file-{index}.txt")))
        .collect();

    running.assert_refused(completion).await;
}

fn completion_tag(completion: &TurnCompleted) -> String {
    serde_json::to_value(BuiltinEvent::TurnCompleted(completion.clone())).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn changed_file(path: String) -> TurnChangedFile {
    TurnChangedFile {
        root_id: RootId::new("repo").unwrap(),
        file: ChangedFile {
            path,
            display_path: None,
            previous_path: None,
            previous_display_path: None,
            change: ChangeKind::Modified,
            added: Count::new(1).unwrap(),
            removed: Count::ZERO,
        },
    }
}

struct RunningTurn {
    store: Arc<MemoryStore>,
    hello: Hello,
    receiver: Receiver,
    peer: Peer,
    turn: TurnContext,
}

impl RunningTurn {
    async fn start() -> Self {
        let store = Arc::new(MemoryStore::default());
        let hello = hello();
        let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
        let turn = turn("thread", "turn");
        register(&receiver, &peer, &turn).await;
        send_start(&mut receiver, &mut peer, &hello, 1, &turn).await;
        Self {
            store,
            hello,
            receiver,
            peer,
            turn,
        }
    }

    fn completion(&self) -> TurnCompleted {
        TurnCompleted {
            turn: self.turn.clone(),
            state: TurnEndState::Finished,
            duration_ms: Count::new(1).unwrap(),
            files: Vec::new(),
            omitted_file_count: Count::ZERO,
            user_message_ids: Vec::new(),
            files_unavailable: None,
            end_reason: None,
        }
    }

    async fn deliver_completion(&mut self, completion: TurnCompleted) -> EventDelivery {
        let message = envelope(&self.hello, 2, BuiltinEvent::TurnCompleted(completion));
        let bytes = codec::encode(&message).unwrap();
        assert_eq!(codec::decode(&bytes).unwrap(), message);
        self.peer.send_bytes(&bytes).await;
        delivery(&mut self.receiver).await
    }

    fn assert_ended(&self, delivery: &EventDelivery) {
        assert_eq!(delivery.ended_turn.as_ref(), Some(&self.turn));
        assert_eq!(
            self.store
                .turn_status(&self.hello.runner_id, &self.hello.stream_id, &self.turn)
                .unwrap(),
            Some(TurnStatus::Ended)
        );
    }

    async fn assert_refused(&mut self, completion: TurnCompleted) {
        let delivery = self.deliver_completion(completion).await;
        refused(delivery, "turn.completed", RefusalReason::Invalid);
        self.peer.confirm(&self.hello, 2).await;
    }
}
