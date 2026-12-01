//! Journal tests with injected time and no filesystem access.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{MessageId, StreamId, ThreadId, TurnId};
use runner_protocol::limits::MAX_EVENT_BYTES;
use runner_protocol::turn_events::{AssistantDelta, ThreadStarted, TurnContext, TurnStarted};
use runner_protocol::turns::{Agent, AgentChoice, Effort};
use runner_protocol::wire::{Count, Timestamp};
use unimock::{MockFn, Unimock, matching};

use crate::disk::{Disk, DiskMock, MemoryDisk};
use crate::error::{DiskError, Error};
use crate::services::{Clock, ClockMock};

use super::{Change, Journal, OpenTurn, State, ThreadRecord, TurnRecord};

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

#[tokio::test]
async fn lower_welcome_restores_a_confirmed_child_announcement_before_its_carried_start() {
    let stream = StreamId::new("old-stream").unwrap();
    let at = Timestamp::from_millis(12).unwrap();
    let root = TurnContext {
        thread_id: ThreadId::new("root").unwrap(),
        turn_id: TurnId::new("root-turn").unwrap(),
    };
    let child = TurnContext {
        thread_id: ThreadId::new("child").unwrap(),
        turn_id: TurnId::new("child-turn").unwrap(),
    };
    let choice = AgentChoice {
        agent: Agent::Codex,
        model: "model".to_owned(),
        effort: Effort::Low,
        fast: false,
    };
    let mut state = State::new(stream.clone());
    let mut thread = ThreadRecord::new(Some(choice.agent), None);
    thread
        .turns
        .insert(root.turn_id.clone(), TurnRecord::Open(OpenTurn::default()));
    state.threads.insert(root.thread_id.clone(), thread);
    let mut thread = ThreadRecord::new(Some(choice.agent), None);
    thread.child_of = Some(root.clone());
    thread.turns.insert(
        child.turn_id.clone(),
        TurnRecord::Open(OpenTurn {
            started_at: Some(at),
            child_choice: Some(choice.clone()),
            ..OpenTurn::default()
        }),
    );
    state.threads.insert(child.thread_id.clone(), thread);
    let announcement = Event::Builtin(BuiltinEvent::ThreadStarted(ThreadStarted {
        thread_id: child.thread_id.clone(),
        parent_thread_id: root.thread_id,
        parent_turn_id: root.turn_id,
        agent: choice.agent,
        description: None,
    }));
    let start = Event::Builtin(BuiltinEvent::TurnStarted(TurnStarted {
        turn: child,
        choice,
        message_ids: Vec::new(),
        started_at: at,
    }));
    state.append(announcement.clone(), at).unwrap();
    state.append(start.clone(), at).unwrap();
    let disk = Arc::new(MemoryDisk::default());
    disk.save(serde_json::to_vec(&state).unwrap())
        .await
        .unwrap();
    let journal = Journal::open(disk.clone(), stream.clone()).await.unwrap();
    let one = Count::new(1).unwrap();
    assert!(!journal.welcome(stream.clone(), one, at).await.unwrap());
    assert!(journal.welcome(stream, Count::ZERO, at).await.unwrap());

    let state = State::decode(&disk.load().await.unwrap().unwrap()).unwrap();
    assert_eq!(state.confirmed, Count::ZERO);
    assert_eq!(state.last_event.get(), 2);
    assert_eq!(state.outbox[0].event, announcement);
    assert_eq!(state.outbox[1].event, start);
}
