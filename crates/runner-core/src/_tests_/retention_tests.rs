//! Confirmation boundaries for saved command answers.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{NoticeId, StreamId, ThreadId, TurnId};
use runner_protocol::turn_events::{NoticeRead, TurnCompleted, TurnContext, TurnEndState};
use runner_protocol::wire::{Count, Timestamp};
use serde_json::json;

use crate::disk::{Disk, MemoryDisk};

use super::{GuardKey, Journal, State};

#[tokio::test]
async fn confirms_remove_covered_legacy_guards_and_rotation_renumbers_the_rest() {
    let stream = StreamId::new("original").unwrap();
    let at = Timestamp::from_millis(12).unwrap();
    let mut state = State::new(stream.clone());
    for event in [
        ended("root", "first"),
        Event::Builtin(BuiltinEvent::NoticeRead(NoticeRead {
            turn: turn("root", "first"),
            notice_ids: vec![NoticeId::new("read").unwrap()],
        })),
        ended("child", "child-turn"),
        ended("root", "second"),
    ] {
        state.append(event, at).unwrap();
    }
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy["format"] = json!(1);
    legacy["threads"] = json!({
        "root": {
            "agent": "codex", "instructions": "remember", "conversation": null,
            "read_notices": ["old-read", "read"], "child_of": null,
            "turns": {"first": "Ended", "second": "Ended", "old": "Ended"}
        },
        "child": {
            "agent": "codex", "instructions": null, "conversation": null,
            "read_notices": [], "child_of": {"threadId": "root", "turnId": "second"},
            "turns": {"child-turn": "Ended"}
        }
    });
    let disk = Arc::new(MemoryDisk::default());
    disk.save(serde_json::to_vec(&legacy).unwrap())
        .await
        .unwrap();
    let journal = Journal::open(disk.clone(), stream.clone()).await.unwrap();
    let first = turn("root", "first");
    let pin = journal
        .pin_guards(vec![GuardKey::Turn(
            first.thread_id.clone(),
            first.turn_id.clone(),
        )])
        .unwrap();
    let one = Count::new(1).unwrap();
    assert!(!journal.welcome(stream.clone(), one, at).await.unwrap());
    let saved = read_state(&disk).await;
    assert!(saved["threads"]["root"]["turns"].get("first").is_none());
    assert!(saved["threads"]["root"]["turns"].get("old").is_none());
    assert!(
        saved["threads"]["root"]["read_notices"]
            .get("old-read")
            .is_none()
    );
    assert!(
        saved["threads"]["root"]["read_notices"]
            .get("read")
            .is_some()
    );
    assert!(saved["threads"].get("child").is_some());
    assert!(journal.inspect(|state| state.is_ended(&first)).await);
    drop(pin);
    assert!(!journal.inspect(|state| state.is_ended(&first)).await);

    assert!(journal.welcome(stream, Count::ZERO, at).await.unwrap());
    let stream = journal.stream_id().await;
    assert!(
        !journal
            .welcome(stream.clone(), Count::ZERO, at)
            .await
            .unwrap()
    );
    journal.confirm(stream.clone(), one, one).await.unwrap();
    let after_note = read_state(&disk).await;
    assert_eq!(after_note["threads"]["root"]["read_notices"], json!({}));
    assert!(after_note["threads"].get("child").is_some());
    assert!(
        after_note["threads"]["root"]["turns"]
            .get("second")
            .is_some()
    );

    let three = Count::new(3).unwrap();
    journal.confirm(stream, three, three).await.unwrap();
    let after_ends = read_state(&disk).await;
    assert_eq!(after_ends["threads"]["root"]["turns"], json!({}));
    assert_eq!(after_ends["threads"]["root"]["instructions"], "remember");
    assert!(after_ends["threads"].get("child").is_none());
}

async fn read_state(disk: &MemoryDisk) -> serde_json::Value {
    serde_json::from_slice(&disk.load().await.unwrap().unwrap()).unwrap()
}

fn turn(thread: &str, turn: &str) -> TurnContext {
    TurnContext {
        thread_id: ThreadId::new(thread).unwrap(),
        turn_id: TurnId::new(turn).unwrap(),
    }
}

fn ended(thread: &str, id: &str) -> Event {
    Event::Builtin(BuiltinEvent::TurnCompleted(TurnCompleted {
        turn: turn(thread, id),
        state: TurnEndState::Stopped,
        duration_ms: Count::ZERO,
        files: Vec::new(),
        omitted_file_count: Count::ZERO,
        user_message_ids: Vec::new(),
        files_unavailable: None,
        end_reason: None,
    }))
}
