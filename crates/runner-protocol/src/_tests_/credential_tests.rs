//! The machine and gateway credential input requirements.

use serde_json::json;

use crate::credentials::TurnCredential;

#[test]
fn machine_credential_ignores_gateway_fields() {
    let decoded = serde_json::from_value(json!({
        "loginKind": "machine",
        "gatewayUrl": {"extra": true},
        "token": 3,
        "account": "ignored",
        "promptCacheTtl": "ignored",
        "gitCredentialUrl": []
    }));
    assert_eq!(decoded.ok(), Some(TurnCredential::Machine));
}

#[test]
fn gateway_credential_requires_url_and_token() {
    for login_kind in ["token", "api-key"] {
        for credential in [
            json!({"loginKind": login_kind, "token": "fixture"}),
            json!({"loginKind": login_kind, "gatewayUrl": "https://example.test"}),
        ] {
            let error = serde_json::from_value::<TurnCredential>(credential)
                .err()
                .map(|error| error.to_string());
            assert_eq!(
                error.as_deref(),
                Some("[runner-protocol/credentials] gateway credentials require a URL and a token")
            );
        }
    }
}
