//! OAuth rotation with a mocked provider, store, and clock.

use std::sync::Arc;
use std::task::Poll;

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use unimock::{MockFn as _, Unimock, matching};
use url::Url;

use crate::clock::ClockMock;

use super::provider::{Format, RefreshMock, RefreshRequest};
use super::store::TokenStoreMock;
use super::{Login, LoginUnavailable, OAuth, Tokens};

#[tokio::test]
async fn a_failed_save_holds_the_rotation_until_it_can_be_committed() {
    let clock = Unimock::new(
        ClockMock::now
            .each_call(matching!())
            .returns(Some(Timestamp::from_millis(1).unwrap())),
    );
    let provider = Unimock::new(
        RefreshMock::refresh
            .some_call(
                matching!((_, previous) if previous.refresh_token.expose() == "previous-refresh"),
            )
            .returns(Ok(tokens("fresh-access", "rotated-refresh", 3_600_000)))
            .once(),
    );
    let store = Unimock::new((
        TokenStoreMock::save
            .next_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Err(LoginUnavailable)),
        TokenStoreMock::save
            .next_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Ok(())),
    ));
    let oauth = Arc::new(OAuth::new(Arc::new(clock), Arc::new(provider)));
    let login = Login::new(
        RefreshRequest {
            endpoint: Url::parse("https://auth.example/refresh").unwrap(),
            client_id: "test-client".to_owned(),
            client_secret: None,
            format: Format::Claude,
        },
        Arc::new(store),
        tokens("previous-access", "previous-refresh", 30_000),
    )
    .unwrap();

    assert!(matches!(login.current(&oauth).await, Err(LoginUnavailable)));
    let usable = login.current(&oauth).await.unwrap();
    assert_eq!(usable.access_token, SensitiveString::new("fresh-access"));
}

#[tokio::test]
async fn canceling_the_request_keeps_the_rotation_job_alive() {
    let clock = Unimock::new(
        ClockMock::now
            .each_call(matching!())
            .returns(Some(Timestamp::from_millis(1).unwrap())),
    );
    let provider = Unimock::new(
        RefreshMock::refresh
            .some_call(
                matching!((_, previous) if previous.refresh_token.expose() == "previous-refresh"),
            )
            .returns(Ok(tokens("fresh-access", "rotated-refresh", 3_600_000)))
            .once(),
    );
    let store = Unimock::new(
        TokenStoreMock::save
            .some_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Ok(()))
            .once(),
    );
    let oauth = Arc::new(OAuth::new(Arc::new(clock), Arc::new(provider)));
    let login = Login::new(
        RefreshRequest {
            endpoint: Url::parse("https://auth.example/refresh").unwrap(),
            client_id: "test-client".to_owned(),
            client_secret: None,
            format: Format::Claude,
        },
        Arc::new(store),
        tokens("previous-access", "previous-refresh", 0),
    )
    .unwrap();

    {
        let requester = login.current(&oauth);
        tokio::pin!(requester);
        assert!(matches!(futures_util::poll!(&mut requester), Poll::Pending));
    }
    oauth.finish().await;
    let usable = login.current(&oauth).await.unwrap();
    assert_eq!(usable.access_token, SensitiveString::new("fresh-access"));
}

fn tokens(access: &str, refresh: &str, expiry: i64) -> Tokens {
    Tokens {
        access_token: SensitiveString::new(access),
        refresh_token: SensitiveString::new(refresh),
        expires_at: Timestamp::from_millis(expiry).unwrap(),
    }
}
