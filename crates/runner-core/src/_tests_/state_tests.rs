//! Journal tests with injected time and no filesystem access.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{MessageId, StreamId, ThreadId, TurnId};
use runner_protocol::limits::MAX_EVENT_BYTES;
use runner_protocol::turn_events::{AssistantDelta, TurnContext};
use runner_protocol::wire::{Count, Timestamp};
use unimock::{MockFn, Unimock, matching};

use crate::disk::DiskMock;
use crate::error::{DiskError, Error};
use crate::services::{Clock, ClockMock};

use super::{Change, Journal, State};

#[test]
fn identities_that_cannot_fit_a_terminal_envelope_are_ineligible_for_admission() {
    let state = State::new(StreamId::new("stream").unwrap());
    let mut turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    };
    assert!(state.end_identity_fits(&turn).unwrap());
    turn.turn_id = TurnId::new("x".repeat(MAX_EVENT_BYTES)).unwrap();
    assert!(!state.end_identity_fits(&turn).unwrap());
}

#[test]
fn an_oversized_source_gets_no_number_and_later_events_remain_contiguous() {
    let mut state = State::new(StreamId::new("stream").unwrap());
    let time = Timestamp::from_millis(0).unwrap();
    let large = BuiltinEvent::AssistantDelta(AssistantDelta {
        turn: TurnContext {
            thread_id: ThreadId::new("thread").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
        },
        message_id: MessageId::new("reply").unwrap(),
        text: "x".repeat(MAX_EVENT_BYTES),
    });
    state.append(Event::Builtin(large), time).unwrap();
    state
        .append(Event::Builtin(BuiltinEvent::RunnerReady), time)
        .unwrap();
    let warning = &state.outbox[0];
    assert!(
        matches!(&warning.event, Event::Builtin(BuiltinEvent::RunnerWarning(warning)) if warning.diagnostic.code.as_str() == "event_too_large")
    );
    assert_eq!(warning.header.event_number.get(), 1);
    assert_eq!(state.outbox[1].header.event_number.get(), 2);
}

#[tokio::test]
async fn only_a_committed_save_makes_an_event_and_its_number_visible() {
    let at = Timestamp::from_millis(31).unwrap();
    let clock = Unimock::new(ClockMock::now.some_call(matching!()).returns(Ok(at)));
    let disk = Arc::new(Unimock::new((
        DiskMock::load.some_call(matching!()).returns(Ok(None)),
        DiskMock::save
            .next_call(
                matching!((bytes) if State::decode(bytes).unwrap().last_event == Count::ZERO),
            )
            .returns(Ok(())),
        DiskMock::save
            .next_call(matching!(_))
            .returns(Err(DiskError::Write)),
        DiskMock::save
            .next_call(matching!((bytes) if State::decode(bytes).unwrap().last_event.get() == 1))
            .returns(Ok(())),
    )));
    let stream = StreamId::new("stream").unwrap();
    let journal = Journal::open(disk, stream.clone()).await.unwrap();
    let time = clock.now().unwrap();
    assert!(
        !journal
            .welcome(stream.clone(), Count::ZERO, time)
            .await
            .unwrap()
    );
    for expected in [false, true] {
        let result = journal
            .edit(move |state| {
                state.append(Event::Builtin(BuiltinEvent::RunnerReady), time)?;
                Ok(Change::Save(()))
            })
            .await;
        if expected {
            assert!(result.is_ok());
        } else {
            assert!(matches!(result, Err(Error::Disk(DiskError::Write))));
        }
        let visible = journal.next(&stream, Count::ZERO).await.unwrap();
        assert_eq!(
            visible
                .as_ref()
                .map(|event| (event.header.event_number.get(), event.header.occurred_at)),
            expected.then_some((1, at))
        );
    }
}

#[tokio::test]
async fn a_stale_welcome_atomically_replaces_the_stream_and_its_old_outbox() {
    let stream = StreamId::new("old-stream").unwrap();
    let at = Timestamp::from_millis(12).unwrap();
    let mut state = State::new(stream.clone());
    state
        .append(Event::Builtin(BuiltinEvent::RunnerReady), at)
        .unwrap();
    let bytes = serde_json::to_vec(&state).unwrap();
    let disk = Arc::new(Unimock::new((
        DiskMock::load.some_call(matching!()).returns(Ok(Some(bytes))),
        DiskMock::save.some_call(matching!((bytes) if {
            let new = State::decode(bytes).unwrap();
            new.stream_id.as_str() != "old-stream" && new.outbox.is_empty() && new.last_event == Count::ZERO
        })).returns(Ok(())),
    )));
    let journal = Journal::open(disk, stream.clone()).await.unwrap();

    assert!(
        journal
            .welcome(stream.clone(), Count::new(2).unwrap(), at)
            .await
            .unwrap()
    );
    let fresh = journal.stream_id().await;
    assert_ne!(fresh, stream);
    assert!(journal.next(&fresh, Count::ZERO).await.unwrap().is_none());
}
