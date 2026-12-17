//! Wire snapshots and pure protocol behaviour tests.

use serde_json::{Value, json};

use crate::codec::{decode, encode};

macro_rules! message_snapshot {
    ($name:ident, $fixture:expr) => {
        #[test]
        fn $name() {
            super::assert_wire_snapshot(stringify!($name), $fixture);
        }
    };
}

macro_rules! event_snapshot {
    ($name:ident, $fixture:expr) => {
        #[test]
        fn $name() {
            super::assert_event_snapshot(stringify!($name), $fixture);
        }
    };
}

mod codec_tests;
mod command_snapshots;
mod credential_tests;
mod event_snapshots;
mod handshake_snapshots;
mod limit_tests;
mod reply_snapshots;
mod report_snapshots;
mod tool_detail_tests;

fn assert_event_snapshot(name: &str, event: Value) {
    assert_wire_snapshot(
        name,
        json!({
            "type": "event",
            "streamId": "stream-1",
            "eventNumber": 42,
            "occurredAt": 1795788090000_i64,
            "event": event
        }),
    );
}

fn assert_wire_snapshot(name: &str, fixture: Value) {
    let message = decode(fixture.to_string().as_bytes()).unwrap();
    let encoded = encode(&message).unwrap();
    assert_eq!(decode(&encoded).unwrap(), message);
    let wire: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(wire, fixture);
    insta::assert_json_snapshot!(name, wire);
}
