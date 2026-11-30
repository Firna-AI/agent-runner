//! Authorization rejects an expired token after its deny entry is pruned.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::SigningKey;
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;

use crate::token::{Claims, Keyring, sign};

use super::permits_at;

#[test]
fn a_signature_checked_before_expiry_cannot_authorize_after_pruning() {
    let signing = SigningKey::from_bytes(&[42; 32]);
    let keyring = Keyring::load(BTreeMap::from([(
        "fixture".to_owned(),
        URL_SAFE_NO_PAD.encode(signing.verifying_key().as_bytes()),
    )]))
    .unwrap();
    let expiry = Timestamp::from_millis(200).unwrap();
    let claims = Claims {
        kid: "fixture".to_owned(),
        agent: Agent::Codex,
        login_id: "fixture-login".to_owned(),
        turn_id: TurnId::new("fixture-turn").unwrap(),
        exp: expiry,
        github_login_id: None,
    };
    let token = sign(&claims, LoginKind::ApiKey, &signing).unwrap();
    let before = Timestamp::from_millis(199).unwrap();
    let valid_signature = keyring.verify(token.expose(), before).unwrap();
    let mut entries = BTreeMap::from([(valid_signature.fingerprint.clone(), expiry)]);
    assert!(!permits_at(&entries, &valid_signature, before));
    entries.retain(|_, expires_at| *expires_at > expiry);
    assert!(!permits_at(&entries, &valid_signature, expiry));
}
