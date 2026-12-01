//! OAuth rotation with a mocked provider, store, and clock.

use std::sync::{Arc, Mutex};
use std::task::Poll;

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use unimock::{MockFn as _, Unimock, matching};
use url::Url;

use crate::clock::ClockMock;
use crate::logins::{
    LoginId, LoginStore, LoginStoreError, LoginStoreMock, TokenLock, TokenLockMock, Tokens,
};

use super::provider::{Format, RefreshMock, RefreshRequest};
use super::{LoginUnavailable, OAuth};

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
    let previous = tokens("previous-access", "previous-refresh", 30_000);
    let lock = Unimock::new((
        TokenLockMock::tokens
            .some_call(matching!())
            .returns(Ok(previous.clone()))
            .once(),
        TokenLockMock::save
            .next_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Err(LoginStoreError)),
        TokenLockMock::save
            .next_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Ok(())),
    ));
    let oauth = Arc::new(OAuth::new(Arc::new(clock), Arc::new(provider), store(lock)));
    let id = LoginId::Model("test-login".to_owned());
    let spec = refresh_request();

    assert!(matches!(
        oauth.current(&id, &spec, &previous).await,
        Err(LoginUnavailable)
    ));
    let usable = oauth.current(&id, &spec, &previous).await.unwrap();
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
    let previous = tokens("previous-access", "previous-refresh", 0);
    let saved = Arc::new(Mutex::new(previous.clone()));
    let lock = Unimock::new((
        TokenLockMock::tokens
            .some_call(matching!())
            .returns(Ok(previous.clone()))
            .once(),
        TokenLockMock::save
            .some_call(matching!((tokens) if tokens.refresh_token.expose() == "rotated-refresh"))
            .answers_arc({
                let saved = saved.clone();
                Arc::new(move |_, tokens| {
                    *saved.lock().unwrap() = tokens.clone();
                    Ok(())
                })
            })
            .once(),
    ));
    let oauth = Arc::new(OAuth::new(Arc::new(clock), Arc::new(provider), store(lock)));
    let id = LoginId::Model("test-login".to_owned());
    let spec = refresh_request();

    {
        let requester = oauth.current(&id, &spec, &previous);
        tokio::pin!(requester);
        assert!(matches!(futures_util::poll!(&mut requester), Poll::Pending));
    }
    oauth.finish().await;
    let observed = saved.lock().unwrap().clone();
    assert_eq!(
        observed.refresh_token,
        SensitiveString::new("rotated-refresh")
    );
    let usable = oauth.current(&id, &spec, &observed).await.unwrap();
    assert_eq!(usable.access_token, SensitiveString::new("fresh-access"));
}

fn store(lock: Unimock) -> Arc<dyn LoginStore> {
    let lock: Box<dyn TokenLock> = Box::new(lock);
    Arc::new(Unimock::new(
        LoginStoreMock::lock_tokens
            .some_call(matching!((LoginId::Model(id)) if id == "test-login"))
            .returns(Ok(lock))
            .once(),
    ))
}

fn refresh_request() -> RefreshRequest {
    RefreshRequest {
        endpoint: Url::parse("https://auth.example/refresh").unwrap(),
        client_id: "test-client".to_owned(),
        client_secret: None,
        format: Format::Claude,
    }
}

fn tokens(access: &str, refresh: &str, expiry: i64) -> Tokens {
    Tokens {
        access_token: SensitiveString::new(access),
        refresh_token: SensitiveString::new(refresh),
        expires_at: Timestamp::from_millis(expiry).unwrap(),
    }
}
