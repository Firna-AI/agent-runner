//! Handshake, acknowledgment, and refusal snapshots.

use serde_json::json;

use crate::refusals::RefusalMarker;

message_snapshot!(
    hello,
    json!({
        "type": "hello",
        "protocolVersion": 1,
        "runnerId": "runner-7f3a",
        "streamId": "stream-1",
        "processStartId": "process-1",
        "release": {
            "version": "1.4.0", "target": "x86_64-unknown-linux-musl", "features": ["boat"]
        },
        "agents": [
            {"agent": "claude", "version": "2.1.318", "loginKinds": ["token", "api-key"]},
            {"agent": "codex", "version": "0.140.0", "loginKinds": ["api-key"]}
        ],
        "roots": ["repo", "notes"],
        "capabilities": ["attachments", "contextFolder", "ports", "skills", "update", "messageNotices"],
        "extensions": ["acme"]
    })
);

message_snapshot!(
    welcome,
    json!({
        "type": "welcome",
        "protocolVersion": 1,
        "acceptedProtocolVersions": [1, 2],
        "streamId": "stream-1",
        "confirmedThrough": 0,
        "capabilities": ["attachments", "skills"],
        "extensions": ["acme"],
        "tools": [{
            "name": "lookup-note",
            "description": "Find a note by title.",
            "inputSchema": {
                "type": "object",
                "properties": {"title": {"type": "string"}},
                "required": ["title"]
            }
        }]
    })
);

message_snapshot!(
    hello_with_stop_and_budgets,
    json!({
        "type": "hello",
        "protocolVersion": 1,
        "runnerId": "runner-7f3a",
        "streamId": "stream-1",
        "processStartId": "process-1",
        "release": {"version": "1.4.0", "target": "x86_64-unknown-linux-musl", "features": []},
        "agents": [],
        "roots": ["repo"],
        "capabilities": [],
        "extensions": [],
        "commandBudget": 32,
        "noticeBudget": 16,
        "stopCancel": true
    })
);

message_snapshot!(
    welcome_with_stop_and_budgets,
    json!({
        "type": "welcome",
        "protocolVersion": 1,
        "acceptedProtocolVersions": [1],
        "streamId": "stream-1",
        "confirmedThrough": 0,
        "capabilities": [],
        "extensions": [],
        "tools": [],
        "commandBudget": 32,
        "noticeBudget": 16,
        "stopCancel": true
    })
);

message_snapshot!(
    confirm,
    json!({
        "type": "confirm", "streamId": "stream-1", "throughEventNumber": 42
    })
);

#[test]
fn refusal_marker() {
    let fixture = json!({
        "streamId": "stream-1",
        "eventNumber": 42,
        "eventType": "files.snapshot",
        "reason": "too_large",
        "repairFailed": true
    });
    let marker: RefusalMarker = serde_json::from_value(fixture.clone()).unwrap();
    let encoded = serde_json::to_value(marker).unwrap();
    assert_eq!(encoded, fixture);
    insta::assert_json_snapshot!("refusal_marker", encoded);
}
