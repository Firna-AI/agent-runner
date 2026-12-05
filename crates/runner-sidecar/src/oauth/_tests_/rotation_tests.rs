//! OAuth rotation with a mocked provider, store, and clock.

use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use unimock::{MockFn as _, Unimock, matching};

use crate::clock::ClockMock;
use crate::jobs::Jobs;
use crate::logins::{
    LoginId, LoginRefusal, LoginStore, LoginStoreError, LoginStoreMock, ModelCredential,
    ModelLogin, TokenLock, TokenLockMock, Tokens,
};

use super::provider::{RefreshError, RefreshMock};
use super::{OAuth, SelectError};

#[tokio::test(start_paused = true)]
async fn waiting_for_a_held_local_mutex_returns_login_unavailable() {
    let oauth = Arc::new(OAuth::new(
        Arc::new(Unimock::new(())),
        Arc::new(Unimock::new(())),
        Arc::new(Unimock::new(())),
        Jobs::default(),
    ));
    let id = LoginId::Model("test-login".to_owned());
    let _held = oauth.rotations.entry(id).unwrap().lock().await;
    let observed = login("previous-access", "previous-refresh", 0);
    let waiting = oauth.model("test-login", &observed, false);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(matches!(
        futures_util::poll!(&mut waiting),
        Poll::Ready(Err(SelectError::Unavailable))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_failed_save_holds_the_rotation_until_it_can_be_committed() {
    let previous = login("previous-access", "previous-refresh", 30_000);
    let saved = Arc::new(Mutex::new(previous.clone()));
    let lock = Unimock::new((
        TokenLockMock::save
            .next_call(matching!((expected, tokens)
                if expected.refresh_token.expose() == "previous-refresh"
                    && tokens.refresh_token.expose() == "rotated-refresh"))
            .returns(Err(LoginStoreError::Unavailable)),
        TokenLockMock::save
            .next_call(matching!((expected, tokens)
                if expected.refresh_token.expose() == "previous-refresh"
                    && tokens.refresh_token.expose() == "rotated-refresh"))
            .answers_arc(save_answer(saved.clone())),
    ));
    let (oauth, jobs) = services(lock, saved);

    assert!(matches!(
        oauth.model("test-login", &previous, false).await,
        Err(SelectError::Unavailable)
    ));
    assert!(matches!(
        oauth.model("test-login", &previous, false).await,
        Err(SelectError::Unavailable)
    ));
    jobs.finish().await;
    let usable = oauth
        .model("test-login", &previous, false)
        .await
        .ok()
        .unwrap();
    assert_eq!(
        usable.oauth_tokens().unwrap().access_token,
        SensitiveString::new("fresh-access")
    );
}

#[tokio::test]
async fn canceling_the_request_keeps_the_rotation_job_alive() {
    let previous = login("previous-access", "previous-refresh", 3_000_000);
    let saved = Arc::new(Mutex::new(previous.clone()));
    let lock = Unimock::new(
        TokenLockMock::save
            .some_call(matching!((expected, tokens)
                if expected.refresh_token.expose() == "previous-refresh"
                    && tokens.refresh_token.expose() == "rotated-refresh"))
            .answers_arc(save_answer(saved.clone()))
            .once(),
    );
    let (oauth, jobs) = services(lock, saved.clone());

    {
        let requester = oauth.model("test-login", &previous, true);
        tokio::pin!(requester);
        assert!(matches!(futures_util::poll!(&mut requester), Poll::Pending));
    }
    jobs.finish().await;
    let current = saved.lock().unwrap().clone();
    assert_eq!(
        current.oauth_tokens().unwrap().refresh_token,
        SensitiveString::new("rotated-refresh")
    );
    let usable = oauth
        .model("test-login", &previous, false)
        .await
        .ok()
        .unwrap();
    assert_eq!(
        usable.oauth_tokens().unwrap().access_token,
        SensitiveString::new("fresh-access")
    );
}

#[tokio::test]
async fn canceling_the_request_still_reports_a_refused_refresh() {
    let observed = login("previous-access", "previous-refresh", 0);
    let lock: Box<dyn TokenLock> = Box::new(Unimock::new(()));
    let reports = Arc::new(Mutex::new(Vec::new()));
    let store = Unimock::new((
        LoginStoreMock::lock_tokens
            .some_call(matching!((LoginId::Model(id)) if id == "test-login"))
            .returns(Ok(lock))
            .once(),
        LoginStoreMock::model_login
            .each_call(matching!("test-login"))
            .returns(Ok(Some(observed.clone()))),
        LoginStoreMock::login_refused
            .each_call(matching!(_, _))
            .answers_arc({
                let reports = reports.clone();
                Arc::new(move |_, id, refusal| {
                    reports.lock().unwrap().push((id.clone(), refusal));
                    Ok(())
                })
            }),
    ));
    let clock = Unimock::new(
        ClockMock::now
            .each_call(matching!())
            .returns(Some(Timestamp::from_millis(1).unwrap())),
    );
    let provider = Unimock::new(
        RefreshMock::refresh
            .some_call(matching!(_, _))
            .returns(Err(RefreshError::Refused))
            .once(),
    );
    let jobs = Jobs::default();
    let oauth = Arc::new(OAuth::new(
        Arc::new(clock),
        Arc::new(provider),
        Arc::new(store),
        jobs.clone(),
    ));

    {
        let requester = oauth.model("test-login", &observed, false);
        tokio::pin!(requester);
        assert!(matches!(futures_util::poll!(&mut requester), Poll::Pending));
    }
    tokio::time::timeout(Duration::from_secs(10), jobs.finish())
        .await
        .expect("finish did not drain the canceled request's refresh");

    let reports = reports.lock().unwrap();
    assert_eq!(reports.len(), 1, "reports after the requester dropped");
    assert!(reports[0].0 == LoginId::Model("test-login".to_owned()));
    assert_eq!(reports[0].1, LoginRefusal::RefreshRefused);
}

fn services(lock: Unimock, saved: Arc<Mutex<ModelLogin>>) -> (Arc<OAuth>, Jobs) {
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
    let jobs = Jobs::default();
    (
        Arc::new(OAuth::new(
            Arc::new(clock),
            Arc::new(provider),
            store(lock, saved),
            jobs.clone(),
        )),
        jobs,
    )
}

fn store(lock: Unimock, saved: Arc<Mutex<ModelLogin>>) -> Arc<dyn LoginStore> {
    let lock: Box<dyn TokenLock> = Box::new(lock);
    Arc::new(Unimock::new((
        LoginStoreMock::lock_tokens
            .some_call(matching!((LoginId::Model(id)) if id == "test-login"))
            .returns(Ok(lock))
            .once(),
        LoginStoreMock::model_login
            .each_call(matching!("test-login"))
            .answers_arc(Arc::new(move |_, _| {
                Ok(Some(saved.lock().unwrap().clone()))
            })),
    )))
}

fn save_answer(
    saved: Arc<Mutex<ModelLogin>>,
) -> Arc<impl Fn(&mut Unimock, &Tokens, &Tokens) -> Result<(), LoginStoreError> + Send + Sync> {
    Arc::new(move |_: &mut Unimock, _: &Tokens, tokens: &Tokens| {
        let mut login = saved.lock().unwrap();
        let ModelCredential::OAuth {
            tokens: current, ..
        } = &mut login.credential
        else {
            panic!("expected an OAuth login");
        };
        *current = tokens.clone();
        Ok(())
    })
}

pub(super) fn login(access: &str, refresh: &str, expiry: i64) -> ModelLogin {
    ModelLogin {
        agent: Agent::Claude,
        upstream: None,
        credential: ModelCredential::OAuth {
            tokens: tokens(access, refresh, expiry),
            account_id: None,
            refresh_url: None,
            client_id: None,
        },
    }
}

pub(super) fn tokens(access: &str, refresh: &str, expiry: i64) -> Tokens {
    Tokens {
        access_token: SensitiveString::new(access),
        refresh_token: SensitiveString::new(refresh),
        expires_at: Timestamp::from_millis(expiry).unwrap(),
    }
}
