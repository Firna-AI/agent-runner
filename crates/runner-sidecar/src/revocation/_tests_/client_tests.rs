//! The revocation target for an agent gateway base URL.

use url::Url;

use super::{Client, Unavailable};

#[test]
fn revocation_url_preserves_the_prefix_of_a_plain_http_gateway() {
    let target =
        Client::revocation_url("http://gateway.example:8765/prefix/v1/model/claude/#local");
    assert_eq!(
        target.as_ref().map(Url::as_str).ok(),
        Some("http://gateway.example:8765/prefix/v1/turn/revoke"),
    );
}

#[test]
fn revocation_url_refuses_targets_the_http_client_cannot_send() {
    let long_base = format!(
        "http://gateway.example/{}/v1/model/codex",
        "a".repeat(70_000)
    );
    let refused = [
        "http://{gateway}/v1/model/codex",
        long_base.as_str(),
        "https://gateway.example/unsupported",
    ]
    .map(|base| matches!(Client::revocation_url(base), Err(Unavailable)));
    assert_eq!(refused, [true, true, true]);
}
