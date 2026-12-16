//! Git relay policy behind the private runner server.

use std::sync::Arc;

use runner_protocol::credentials::{GatewayCredential, LoginKind};
use runner_protocol::sensitive::SensitiveString;
use unimock::{MockFn as _, Unimock, matching};

use crate::Services;

use super::GatewayMock;

#[tokio::test]
async fn git_relay_uses_the_turn_credential_and_masks_the_result() {
    let gateway = Unimock::new(
        GatewayMock::request.next_call(matching!(
            ("https://gateway.example/v1/git/credential", token) if token.expose() == "test-turn"
        )).returns(Some(SensitiveString::new("test-github-token"))),
    );
    let services = Services {
        git_credentials: Some(Arc::new(gateway)),
        ..Services::default()
    };
    let result = services
        .git_credential(&turn(Some("https://gateway.example/v1/git/credential")))
        .await;
    assert_eq!(result, Some(SensitiveString::new("test-github-token")));
    assert_eq!(
        services.filter.text("value=test-github-token").unwrap(),
        "value=[redacted]"
    );
}

#[tokio::test]
async fn git_relay_without_a_route_returns_no_credential() {
    let services = Services {
        git_credentials: Some(Arc::new(Unimock::new(()))),
        ..Services::default()
    };
    assert_eq!(services.git_credential(&turn(None)).await, None);
}

fn turn(url: Option<&str>) -> GatewayCredential {
    GatewayCredential {
        gateway_url: "https://gateway.example/v1/model/claude".to_owned(),
        token: SensitiveString::new("test-turn"),
        login_kind: LoginKind::ApiKey,
        account: None,
        prompt_cache_ttl: None,
        git_credential_url: url.map(str::to_owned),
    }
}
