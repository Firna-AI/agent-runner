//! Codec framing, forward compatibility, and safe error output.

use serde_json::json;

use crate::backend_tools::BackendToolOffer;
use crate::codec::{Message, decode, decode_welcome, encode};
use crate::commands::{BuiltinCommand, Command};
use crate::error::Error;
use crate::handshake::{Capability, KnownCapability, PROTOCOL_VERSION};
use crate::ids::{AttachmentId, RootId, ThreadId};
use crate::sensitive::JsonObject;

#[test]
fn command_budget_rejects_grants_without_usable_credit() {
    for input in [
        r#"{"type":"command.budget","commands":0}"#,
        r#"{"type":"command.budget","commands":0,"notices":0}"#,
    ] {
        let result = decode(input.as_bytes());
        assert!(
            matches!(result, Err(Error::InvalidJson { .. })),
            "{input}: {result:?}"
        );
    }

    for input in [
        r#"{"type":"command.budget","commands":1}"#,
        r#"{"type":"command.budget","commands":0,"notices":1}"#,
    ] {
        let grant = decode(input.as_bytes()).unwrap();
        assert!(matches!(grant, Message::CommandBudget(_)), "{grant:?}");
        assert_eq!(encode(&grant).unwrap(), input.as_bytes());
    }
}

#[test]
fn opaque_object_constructor_rejects_nested_integers_outside_the_safe_range() {
    for number in [
        json!(9_007_199_254_740_992_u64),
        json!(-9_007_199_254_740_992_i64),
        json!(i64::MIN),
        json!(u64::MAX),
    ] {
        let fields = json!({"items": [{"value": number}]});
        let result = JsonObject::new(fields.as_object().unwrap().clone());
        assert_eq!(
            result,
            Err(Error::InvalidNumber {
                kind: "opaque integer"
            }),
            "{number}"
        );
    }
    let fields =
        json!({"items": [-9_007_199_254_740_991_i64, 9_007_199_254_740_991_u64, 1.25, 1e100]});
    let fields = fields.as_object().unwrap();
    assert_eq!(JsonObject::new(fields.clone()).unwrap().fields(), fields);
}

#[test]
fn opaque_command_decode_rejects_unsafe_integers_and_preserves_floats() {
    for number in ["9007199254740993", "-9007199254740993"] {
        let input =
            format!(r#"{{"type":"ext.acme.op","commandId":"cmd","items":[{{"value":{number}}}]}}"#);
        assert!(
            matches!(decode(input.as_bytes()), Err(Error::InvalidJson { .. })),
            "decoded {number}"
        );
    }
    let input = br#"{"type":"ext.acme.op","commandId":"cmd","items":[-9007199254740991,9007199254740991,9007199254740992.0,1.25,1e100]}"#;
    let decoded = decode(input).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&encode(&decoded).unwrap()).unwrap(),
        serde_json::from_slice::<serde_json::Value>(input).unwrap(),
    );
}

#[test]
fn preserves_unknown_types_at_both_message_boundaries() {
    for (input, name) in [
        (
            json!({"type": "new.command", "commandId": "cmd"}),
            "new.command",
        ),
        (
            json!({
                "type": "event", "streamId": "stream", "eventNumber": 1, "occurredAt": 0,
                "event": {"type": "new.event"}
            }),
            "new.event",
        ),
    ] {
        assert_eq!(
            decode(input.to_string().as_bytes()).unwrap_err(),
            Error::UnknownType {
                type_name: name.to_owned()
            }
        );
    }
}

#[test]
fn ignores_new_fields_and_preserves_new_capability_names() {
    let input = json!({
        "type": "hello", "protocolVersion": 1, "runnerId": "r1", "streamId": "s1",
        "processStartId": "p1",
        "release": {"version": "1.4.0", "target": "x86_64-unknown-linux-musl", "features": []},
        "agents": [], "roots": ["repo"], "capabilities": ["skills", "futureCapability"],
        "extensions": [], "futureField": {"value": 3}
    });
    let message = decode(input.to_string().as_bytes()).unwrap();
    let Message::Hello(hello) = &message else {
        panic!("expected hello");
    };
    assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
    assert_eq!(
        hello.capabilities,
        [
            Capability::Known(KnownCapability::Skills),
            Capability::Unknown("futureCapability".to_owned()),
        ]
    );
    let mut expected = input;
    expected.as_object_mut().unwrap().remove("futureField");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&encode(&message).unwrap()).unwrap(),
        expected
    );
}

#[test]
fn requires_one_object_and_valid_utf8() {
    assert_eq!(
        decode(br#"["confirm"]"#).unwrap_err(),
        Error::ExpectedObject
    );
    assert!(matches!(
        decode(
            br#"{"type":"stats.read","commandId":"cmd"}{"type":"stats.read","commandId":"cmd"}"#
        ),
        Err(Error::InvalidJson { .. })
    ));
    assert!(matches!(
        decode(br#"{"type":"stop","type":"stats.read","commandId":"cmd"}"#),
        Err(Error::InvalidJson { .. })
    ));
    assert!(matches!(
        decode(br#"{"type":"stats.read","commandId":"\ud800"}"#),
        Err(Error::InvalidJson { .. })
    ));
    let mut input = br#"{"type":"stats.read","commandId":"cmd","extra":""#.to_vec();
    let offset = input.len();
    input.extend_from_slice(b"\xff\"}");
    assert_eq!(decode(&input).unwrap_err(), Error::InvalidUtf8 { offset });
}

#[test]
fn secret_grants_keep_wire_values_and_redact_debug_output() {
    let wire = br#"{"type":"secret.grant","commandId":"cmd","requestId":"req","values":{"KEY":"example-private-value"}}"#;
    let message = decode(wire).unwrap();
    let Message::Command(Command::Builtin(BuiltinCommand::SecretGrant(grant))) = &message else {
        panic!("expected grant");
    };
    assert_eq!(
        grant.values.values().next().unwrap().expose(),
        "example-private-value"
    );
    let debug = format!("{message:?}");
    assert!(debug.contains("[redacted]"));
    assert!(!debug.contains("example-private-value"));
    assert_eq!(encode(&message).unwrap(), wire);
}

#[test]
fn credential_and_mcp_values_are_redacted_in_debug_output() {
    let wire = json!({
        "type": "turn", "commandId": "cmd", "threadId": "thread", "turnId": "turn",
        "choice": {"agent": "claude", "model": "sonnet", "effort": "low", "fast": false},
        "message": {"id": "message", "text": "sample"},
        "credential": {
            "gatewayUrl": "https://gateway.example.test", "loginKind": "api-key", "token": "sample-private-token"
        },
        "mcpServers": {
            "local": {
                "command": "sample-private-command", "args": ["sample-private-argument"],
                "env": {"sample-private-env-key": "sample-private-env"}
            },
            "remote": {
                "url": "https://mcp.example.test/sample-private-url",
                "headers": {"sample-private-header-key": "sample-private-header"}
            }
        }
    });
    let message = decode(wire.to_string().as_bytes()).unwrap();
    let debug = format!("{message:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&encode(&message).unwrap()).unwrap(),
        wire
    );
    assert!(debug.contains("[redacted]"));
    for secret in [
        "sample-private-command",
        "sample-private-argument",
        "sample-private-url",
        "sample-private-token",
        "sample-private-env",
        "sample-private-header",
    ] {
        assert!(!debug.contains(secret), "Debug exposed {secret}");
    }
}

#[test]
fn welcome_decodes_valid_tools_even_when_other_entries_are_invalid() {
    let wire = json!({
        "type": "welcome", "protocolVersion": 1, "acceptedProtocolVersions": [1],
        "streamId": "stream", "confirmedThrough": 0, "capabilities": [], "extensions": [],
        "tools": [
            {"name": "invalid tool", "description": "private offer", "inputSchema": {}},
            {"name": "lookup-note", "description": "Find a note.", "inputSchema": {}},
            {"name": "wrong-schema", "description": "private schema", "inputSchema": []},
            "private entry"
        ]
    });
    let wire = wire.to_string();
    let result = decode(wire.as_bytes());
    assert!(
        matches!(&result, Ok(Message::Welcome(welcome)) if welcome.tools.len() == 1
        && welcome.tools[0].name.as_str() == "lookup-note"),
        "valid tool missing from {result:?}"
    );
    assert!(!format!("{result:?}").contains("private"));
    let offer = decode_welcome(wire.as_bytes()).unwrap().unwrap();
    assert!(matches!(
        offer.tools.as_slice(),
        [
            BackendToolOffer::Invalid(()),
            BackendToolOffer::Valid(_),
            BackendToolOffer::Invalid(()),
            BackendToolOffer::Invalid(()),
        ]
    ));
    assert!(!format!("{offer:?}").contains("private"));
}

#[test]
fn decoding_errors_do_not_expose_untrusted_values() {
    let unknown = decode(br#"{"type":"sample-secret-in-type"}"#).unwrap_err();
    assert_eq!(
        unknown,
        Error::UnknownType {
            type_name: "sample-secret-in-type".to_owned()
        }
    );
    let malformed =
        decode(br#"{"type":"stats.read","commandId":{"key":"sample-secret-in-input"}}"#)
            .unwrap_err();
    assert!(matches!(malformed, Error::InvalidJson { .. }));
    for error in [unknown, malformed] {
        let display = error.to_string();
        assert!(display.starts_with("[runner-protocol]"));
        assert!(!format!("{error:?} {display}").contains("sample-secret"));
    }
}

#[test]
fn rejects_a_reply_with_the_wrong_boolean_discriminator() {
    let input = br##"{"type":"skill.read.result","commandId":"cmd","ok":false,"text":"# Review"}"##;
    assert!(matches!(decode(input), Err(Error::InvalidJson { .. })));
}

#[test]
fn id_newtypes_enforce_documented_constraints() {
    assert_eq!(
        ThreadId::new("").unwrap_err(),
        Error::InvalidId { kind: "thread ID" }
    );
    assert_eq!(
        RootId::new("Notes").unwrap_err(),
        Error::InvalidId { kind: "root ID" }
    );
    assert_eq!(
        AttachmentId::new("../notes").unwrap_err(),
        Error::InvalidId {
            kind: "attachment ID"
        }
    );
    assert_eq!(AttachmentId::new("file_1-A").unwrap().as_str(), "file_1-A");
}
