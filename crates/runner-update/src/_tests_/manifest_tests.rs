//! Signed manifest tests with in-process keys and no external services.

use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{Ed25519KeyPair, KeyPair};
use runner_core::protocol::handshake::PROTOCOL_VERSION;
use serde_json::json;

use crate::Error;

use super::{Key, verify};

#[test]
fn accepts_a_rotation_key_and_refuses_a_modified_signed_payload() {
    let retired = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
    let next = Ed25519KeyPair::from_seed_unchecked(&[2; 32]).unwrap();
    let keys = [("older", &retired), ("newer", &next)].map(|(id, pair)| Key {
        id: id.to_owned(),
        bytes: pair.public_key().as_ref().try_into().unwrap(),
    });
    let payload = br#"{"version":"1.4.0","protocolVersion":1,"target":"test-target","features":[],"parts":[{"name":"agent-runner","url":"agent-runner","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sizeBytes":29}]}"#;
    let mut envelope = json!({
        "payload": STANDARD.encode(payload),
        "signatures": [
            {"keyId": "unknown", "signature": STANDARD.encode(retired.sign(payload).as_ref())},
            {"keyId": "newer", "signature": STANDARD.encode(next.sign(payload).as_ref())},
        ]
    });
    let verified = verify(&serde_json::to_vec(&envelope).unwrap(), &keys).unwrap();
    assert_eq!(verified.protocol_version, PROTOCOL_VERSION);
    let changed = String::from_utf8(payload.to_vec())
        .unwrap()
        .replace("1.4.0", "1.4.1");
    envelope["payload"] = json!(STANDARD.encode(changed));
    assert!(matches!(
        verify(&serde_json::to_vec(&envelope).unwrap(), &keys),
        Err(Error::Signature)
    ));
}
