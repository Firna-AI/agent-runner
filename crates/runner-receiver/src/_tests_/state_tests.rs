//! Durable state and byte limits of multipart tool details.

use runner_protocol::codec::{self, Message};
use runner_protocol::envelope::{EventEnvelope, EventHeader};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::handshake::{PROTOCOL_VERSION, Welcome};
use runner_protocol::ids::{StreamId, ThreadId, ToolId, TurnId};
use runner_protocol::limits::MAX_TOOL_DETAIL_BYTES;
use runner_protocol::refusals::RefusalReason;
use runner_protocol::tool_details::{AgentTool, ToolDetailPart, ToolKind, ToolState};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::{Count, PositiveCount, Timestamp};
use runner_transport::Frame;

use crate::incoming::{Incoming, IncomingEvent};
use crate::{CommandPreparation, RunnerState, StoreOutcome, StoredEvent, ThreadCommand};

#[test]
fn a_reloaded_tool_detail_assembly_enforces_the_total_utf8_byte_limit() {
    let welcome = Welcome {
        protocol_version: PROTOCOL_VERSION,
        accepted_protocol_versions: vec![PROTOCOL_VERSION],
        stream_id: StreamId::new("stored-stream").unwrap(),
        confirmed_through: Count::ZERO,
        capabilities: Vec::new(),
        extensions: Vec::new(),
        tools: Vec::new(),
        command_budget: None,
    };
    let turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    };
    let tool = AgentTool {
        id: ToolId::new("tool").unwrap(),
        name: "read".to_owned(),
        kind: ToolKind::Read,
        target: "file".to_owned(),
        detail: None,
        omitted_detail_bytes: Count::ZERO,
        state: ToolState::Done,
    };
    let mut state = RunnerState::default();
    assert_eq!(
        state.prepare_command(
            &welcome.stream_id,
            &ThreadCommand {
                thread_id: turn.thread_id.clone(),
                register_turn: Some(turn.turn_id.clone()),
                notice_ids: Vec::new(),
            }
        ),
        CommandPreparation::Ready {
            read_notice_ids: Default::default(),
        }
    );

    for part in 1..=4 {
        let incoming = detail_part(&welcome, &turn, &tool, part, false, "é".repeat(500_000));
        assert!(
            matches!(state.apply(incoming).unwrap(), StoreOutcome::Stored { receipt, .. } if receipt.delivery.is_none())
        );
    }
    let checkpoint = serde_json::to_vec(&state).unwrap();
    let remaining = MAX_TOOL_DETAIL_BYTES - 4_000_000;
    for (tail, expected) in [(remaining, true), (remaining + 1, false)] {
        let mut reloaded: RunnerState = serde_json::from_slice(&checkpoint).unwrap();
        let incoming = detail_part(&welcome, &turn, &tool, 5, true, "a".repeat(tail));
        let StoreOutcome::Stored { receipt, .. } = reloaded.apply(incoming).unwrap() else {
            panic!("expected a durable receipt for part five");
        };
        match receipt.delivery.unwrap().event {
            StoredEvent::Builtin(event) if expected => {
                let BuiltinEvent::ToolUpdated(update) = event.event else {
                    panic!("expected the assembled tool update")
                };
                assert_eq!(update.tool.detail.unwrap().len(), MAX_TOOL_DETAIL_BYTES);
            }
            StoredEvent::Refused(marker) if !expected => {
                assert_eq!(marker.reason, RefusalReason::Invalid);
                assert_eq!(marker.event_type, "tool.updated");
            }
            _ => panic!("tool detail cap outcome differed from {expected}"),
        }
    }
}

fn detail_part(
    welcome: &Welcome,
    turn: &TurnContext,
    tool: &AgentTool,
    number: u64,
    final_part: bool,
    detail: String,
) -> IncomingEvent {
    let number = PositiveCount::new(number).unwrap();
    let message = Message::Event(EventEnvelope {
        header: EventHeader {
            stream_id: welcome.stream_id.clone(),
            event_number: number,
            occurred_at: Timestamp::from_millis(0).unwrap(),
        },
        event: Event::Builtin(BuiltinEvent::ToolDetailPart(ToolDetailPart {
            turn: turn.clone(),
            tool_id: tool.id.clone(),
            part_number: number,
            final_part,
            detail,
            tool: (number == PositiveCount::ONE).then(|| tool.clone()),
        })),
    });
    let frame = Frame::new(codec::encode(&message).unwrap()).unwrap();
    let Incoming::Event(event) = Incoming::decode(&frame, welcome).unwrap() else {
        panic!("expected a numbered event");
    };
    event
}
