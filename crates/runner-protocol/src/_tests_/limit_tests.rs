//! Wire size boundaries and safe JSON integers.

use serde_json::{Value, json};

use crate::codec::{Message, decode, encode};
use crate::commands::{BuiltinCommand, Command};
use crate::envelope::EventEnvelope;
use crate::error::{Error, SizeKind};
use crate::limits::{
    MAX_COMMAND_BYTES, MAX_EVENT_BYTES, MAX_FILE_EVENT_BYTES, MAX_TRANSPORT_BYTES, check_event_size,
};
use crate::replies::Reply;
use crate::wire::{Count, MAX_SAFE_INTEGER, PositiveCount, Timestamp};

#[test]
fn command_cap_applies_to_encode_and_decode() {
    let fixture = json!({
        "type": "message", "commandId": "cmd", "threadId": "thread", "turnId": "turn",
        "message": {"id": "msg", "text": ""}
    });
    let at_limit = padded(&fixture, "/message/text", MAX_COMMAND_BYTES);
    let over_limit = padded(&fixture, "/message/text", MAX_COMMAND_BYTES + 1);
    let error = Error::TooLarge {
        kind: SizeKind::Command,
        size: 1_048_577,
        limit: 1_048_576,
    };

    assert_eq!(
        encode(&decode(&at_limit).unwrap()).unwrap().len(),
        1_048_576
    );
    assert_eq!(decode(&over_limit).unwrap_err(), error);

    let command: BuiltinCommand = serde_json::from_slice(&over_limit).unwrap();
    assert_eq!(
        encode(&Message::Command(Command::Builtin(command))).unwrap_err(),
        error
    );
}

#[test]
fn event_cap_counts_the_complete_envelope_and_checks_before_numbering() {
    let fixture = json!({
        "type": "event", "streamId": "stream", "eventNumber": 7, "occurredAt": 1000,
        "event": {"type": "assistant.delta", "threadId": "thr", "turnId": "turn", "messageId": "msg", "text": ""}
    });
    let at_limit = padded(&fixture, "/event/text", MAX_EVENT_BYTES);
    let over_limit = padded(&fixture, "/event/text", MAX_EVENT_BYTES + 1);
    let error = Error::TooLarge {
        kind: SizeKind::Event,
        size: 1_048_577,
        limit: 1_048_576,
    };

    assert_eq!(
        encode(&decode(&at_limit).unwrap()).unwrap().len(),
        1_048_576
    );
    assert_eq!(decode(&over_limit).unwrap_err(), error);

    let envelope: EventEnvelope = serde_json::from_slice(&over_limit).unwrap();
    assert_eq!(
        check_event_size(&envelope.header, &envelope.event).unwrap_err(),
        error
    );
    assert_eq!(encode(&Message::Event(envelope)).unwrap_err(), error);
}

#[test]
fn file_event_cap_measures_payload_separately_from_the_envelope() {
    let fixture = json!({
        "type": "files.snapshot", "rootId": "repo", "report": "tree", "revision": 1,
        "partNumber": 1, "partCount": 1, "omittedEntryCount": 0,
        "entries": [{"path": "notes.txt", "name": "", "kind": "file", "change": null}]
    });
    let wrap = |event: &[u8]| {
        let payload: Value = serde_json::from_slice(event).unwrap();
        json!({
            "type": "event", "streamId": "stream", "eventNumber": 7, "occurredAt": 1000, "event": payload
        })
        .to_string()
        .into_bytes()
    };
    let at_limit = wrap(&padded(&fixture, "/entries/0/name", MAX_FILE_EVENT_BYTES));
    let over_limit = wrap(&padded(
        &fixture,
        "/entries/0/name",
        MAX_FILE_EVENT_BYTES + 1,
    ));
    let error = Error::TooLarge {
        kind: SizeKind::FileEvent,
        size: 262_145,
        limit: 262_144,
    };

    assert_eq!(
        encode(&decode(&at_limit).unwrap()).unwrap().len(),
        at_limit.len()
    );
    assert_eq!(decode(&over_limit).unwrap_err(), error);

    let envelope: EventEnvelope = serde_json::from_slice(&over_limit).unwrap();
    assert_eq!(
        check_event_size(&envelope.header, &envelope.event).unwrap_err(),
        error
    );

    let mut with_extra_field = fixture;
    with_extra_field["futureField"] = Value::String(String::new());
    let over_limit_with_extra = wrap(&padded(
        &with_extra_field,
        "/futureField",
        MAX_FILE_EVENT_BYTES + 1,
    ));
    assert_eq!(decode(&over_limit_with_extra).unwrap_err(), error);
}

#[test]
fn direct_replies_can_use_the_full_transport_budget() {
    let fixture = json!({
        "type": "files.diff.result", "commandId": "cmd",
        "result": {"ok": true, "diff": {
            "path": "file", "baseBranch": "main", "oldContent": "a".repeat(5_242_880),
            "newContent": "", "patch": "", "binary": false
        }}
    });
    let at_limit = padded(&fixture, "/result/diff/newContent", MAX_TRANSPORT_BYTES);
    let over_limit = padded(&fixture, "/result/diff/newContent", MAX_TRANSPORT_BYTES + 1);
    let error = Error::TooLarge {
        kind: SizeKind::Transport,
        size: 8_388_609,
        limit: 8_388_608,
    };

    assert_eq!(
        encode(&decode(&at_limit).unwrap()).unwrap().len(),
        8_388_608
    );
    assert_eq!(decode(&over_limit).unwrap_err(), error);

    let reply: Reply = serde_json::from_slice(&over_limit).unwrap();
    assert_eq!(encode(&Message::Reply(reply)).unwrap_err(), error);
}

#[test]
fn numbers_follow_wire_bounds() {
    assert_eq!(
        serde_json::from_str::<Count>("9007199254740991")
            .unwrap()
            .get(),
        MAX_SAFE_INTEGER
    );
    assert_eq!(
        serde_json::from_str::<Timestamp>("-9007199254740991")
            .unwrap()
            .as_millis(),
        -9_007_199_254_740_991
    );
    assert_eq!(
        Count::new(MAX_SAFE_INTEGER + 1).unwrap_err(),
        Error::InvalidNumber { kind: "count" }
    );
    assert_eq!(
        Timestamp::from_millis(-9_007_199_254_740_992).unwrap_err(),
        Error::InvalidNumber { kind: "timestamp" }
    );
    assert_eq!(
        PositiveCount::new(0).unwrap_err(),
        Error::InvalidNumber {
            kind: "positive count"
        }
    );
    for bad_number in ["-1", "9007199254740992", "1.5"] {
        let input = format!(
            r#"{{"type":"confirm","streamId":"stream","throughEventNumber":{bad_number}}}"#
        );
        assert!(
            matches!(decode(input.as_bytes()), Err(Error::InvalidJson { .. })),
            "{bad_number}"
        );
    }
}

fn padded(fixture: &Value, pointer: &str, total_bytes: usize) -> Vec<u8> {
    let mut value = fixture.clone();
    let padding = total_bytes - value.to_string().len();
    *value.pointer_mut(pointer).unwrap() = Value::String("a".repeat(padding));
    serde_json::to_vec(&value).unwrap()
}
