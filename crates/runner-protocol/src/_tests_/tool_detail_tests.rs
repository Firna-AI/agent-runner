//! Unicode repair, truncation, and splitting of tool details.

use std::borrow::Cow;

use crate::codec::{Message, decode, encode};
use crate::envelope::{EventEnvelope, EventHeader};
use crate::error::{Error, SizeKind};
use crate::events::{BuiltinEvent, Event};
use crate::ids::{StreamId, ThreadId, ToolId, TurnId};
use crate::json::repair_lone_surrogates;
use crate::limits::{MAX_EVENT_BYTES, MAX_TOOL_DETAIL_BYTES};
use crate::tool_details::{
    AgentTool, ToolKind, ToolState, ToolUpdated, prepare_tool_update, truncate_tool_detail,
};
use crate::turn_events::TurnContext;
use crate::wire::{Count, MAX_SAFE_INTEGER, PositiveCount, Timestamp};

#[test]
fn normalizes_lone_surrogates_without_changing_pairs() {
    let repaired = repair_lone_surrogates(br#""a\uD800\uD83d\uDe00\udc00b""#);
    assert_eq!(repaired.as_ref(), br#""a\ufffd\uD83d\uDe00\ufffdb""#);
    let detail: String = serde_json::from_slice(&repaired).unwrap();
    assert_eq!(detail, "a�😀�b");
    assert_eq!(detail.len(), 12);

    let after_quote = repair_lone_surrogates(br#""\"\udbff""#);
    assert_eq!(
        serde_json::from_slice::<String>(&after_quote).unwrap(),
        "\"�"
    );

    let unchanged = br#"\udc00 ["\\ud800","\uDbFf\uDc00","\ud8zz"]"#;
    assert!(matches!(
        repair_lone_surrogates(unchanged),
        Cow::Borrowed(bytes) if bytes == unchanged
    ));
}

#[test]
fn truncates_to_the_longest_whole_code_point_prefix() {
    let original = "a".repeat(MAX_TOOL_DETAIL_BYTES - 1) + "éz";
    let (kept, omitted) = truncate_tool_detail(&original);
    assert_eq!(kept.len(), 4_194_303);
    assert_eq!(omitted, 3);
    assert!(!kept.ends_with('é'));
}

#[test]
fn small_or_null_details_stay_in_one_update() {
    for detail in [None, Some("hello 🦀".to_owned())] {
        let mut input = update(detail);
        let expected = input.clone();
        input.tool.omitted_detail_bytes = Count::new(400).unwrap();
        assert_eq!(
            prepare_tool_update(&header(1), input).unwrap(),
            vec![Event::Builtin(BuiltinEvent::ToolUpdated(expected))]
        );
    }
}

#[test]
fn split_counts_json_escapes_and_both_number_widths() {
    let block = "\u{1}\u{2}\u{3}\u{4}\"\\\n🦀";
    let mut kept = block.repeat(MAX_TOOL_DETAIL_BYTES / block.len());
    kept.push_str(&"a".repeat(MAX_TOOL_DETAIL_BYTES - kept.len()));
    let full = kept.clone() + "🦀tail";
    let start = 999_999;
    let events = prepare_tool_update(&header(start), update(Some(full))).unwrap();
    assert!(events.len() >= 10);

    let mut chunks = String::new();
    let mut first_tool = None;
    for (index, event) in events.iter().enumerate() {
        let Event::Builtin(BuiltinEvent::ToolDetailPart(part)) = event else {
            panic!("expected a tool detail part");
        };
        assert_eq!(part.part_number.get(), index as u64 + 1);
        assert_eq!(part.final_part, index == events.len() - 1);
        assert_eq!(part.tool_id.as_str(), "tool-1");
        assert_eq!(part.turn.thread_id.as_str(), "thr-1");
        assert_eq!(part.turn.turn_id.as_str(), "turn-1");
        if index == 0 {
            first_tool = part.tool.clone();
        } else {
            assert_eq!(part.tool, None);
        }
        let envelope = Message::Event(EventEnvelope {
            header: header(start + index as u64),
            event: event.clone(),
        });
        let encoded = encode(&envelope).unwrap();
        assert!(encoded.len() <= 1_048_576);
        assert_eq!(decode(&encoded).unwrap(), envelope);
        chunks.push_str(&part.detail);
    }
    assert_eq!(chunks, kept);
    let tool = first_tool.unwrap();
    assert_eq!(tool.omitted_detail_bytes.get(), 8);
    assert_eq!(tool.detail, None);
    assert_eq!(tool.name, "Shell");
}

#[test]
fn a_part_that_cannot_fit_rejects_the_whole_update() {
    let mut input = update(Some("x".repeat(MAX_EVENT_BYTES)));
    input.tool.target = "y".repeat(MAX_EVENT_BYTES);
    let error = prepare_tool_update(&header(1), input).unwrap_err();
    assert!(matches!(
        error,
        Error::TooLarge {
            kind: SizeKind::Event,
            limit: 1_048_576,
            ..
        }
    ));
}

#[test]
fn split_rejects_an_update_when_its_next_event_number_cannot_fit() {
    let input = update(Some("x".repeat(MAX_EVENT_BYTES)));
    assert_eq!(
        prepare_tool_update(&header(MAX_SAFE_INTEGER), input).unwrap_err(),
        Error::InvalidNumber {
            kind: "positive count"
        }
    );
}

#[test]
fn codec_rejects_a_first_part_without_tool_metadata() {
    let input = br#"{"type":"event","streamId":"stream","eventNumber":1,"occurredAt":0,
        "event":{"type":"tool.detail.part","threadId":"thr","turnId":"turn","toolId":"tool","partNumber":1,"final":false,"detail":"x"}}"#;
    assert_eq!(decode(input).unwrap_err(), Error::InvalidToolDetail);
}

fn header(event_number: u64) -> EventHeader {
    EventHeader {
        stream_id: StreamId::new("test-stream").unwrap(),
        event_number: PositiveCount::new(event_number).unwrap(),
        occurred_at: Timestamp::from_millis(1795788090000).unwrap(),
    }
}

fn update(detail: Option<String>) -> ToolUpdated {
    ToolUpdated {
        turn: TurnContext {
            thread_id: ThreadId::new("thr-1").unwrap(),
            turn_id: TurnId::new("turn-1").unwrap(),
        },
        tool: AgentTool {
            id: ToolId::new("tool-1").unwrap(),
            name: "Shell".to_owned(),
            kind: ToolKind::Run,
            target: "notes".to_owned(),
            detail,
            omitted_detail_bytes: Count::ZERO,
            state: ToolState::Done,
        },
    }
}
