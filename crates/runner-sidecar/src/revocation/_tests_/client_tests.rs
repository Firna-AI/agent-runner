//! The revocation target for an agent gateway base URL.

use url::Url;

use super::Client;

#[test]
fn revocation_url_preserves_the_prefix_of_a_plain_http_gateway() {
    let target =
        Client::revocation_url("http://gateway.example:8765/prefix/v1/model/claude/#local");
    assert_eq!(
        target.as_ref().map(Url::as_str).ok(),
        Some("http://gateway.example:8765/prefix/v1/turn/revoke"),
    );
}
