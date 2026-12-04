//! Idle renewal of logins named by the store.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::mpsc;
use tracing::Level;
use unimock::{MockFn as _, Unimock, matching};

use crate::clock::ClockMock;
use crate::jobs::Jobs;
use crate::logins::{LoginId, LoginRefusal, LoginStoreMock, ModelCredential, ModelLogin};
use crate::tracing_capture::{Capture, Fields};

use super::OAuth;
use super::provider::{RefreshError, RefreshMock};
use super::rotation_tests::login;

#[tokio::test(start_paused = true)]
async fn idle_renewal_skips_fixed_tokens_and_reports_bad_oauth_grants() {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let fixed = ModelLogin {
        agent: Agent::Claude,
        upstream: None,
        credential: ModelCredential::FixedToken(SensitiveString::new("fixture-fixed-token")),
    };
    let named = Mutex::new(vec![
        LoginId::Model("idle-fixed".to_owned()),
        LoginId::Model("idle-oauth".to_owned()),
    ]);
    let (each_tick, mut ticks) = mpsc::unbounded_channel();
    let rights = Arc::new(Mutex::new(Vec::<LoginId>::new()));
    let reports = Arc::new(Mutex::new(Vec::new()));
    let store = Unimock::new((
        LoginStoreMock::renewable_logins
            .each_call(matching!())
            .answers_arc(Arc::new(move |_| {
                each_tick.send(()).unwrap();
                Ok(std::mem::take(&mut *named.lock().unwrap()))
            })),
        LoginStoreMock::model_login
            .each_call(matching!("idle-fixed"))
            .returns(Ok(Some(fixed))),
        LoginStoreMock::model_login
            .each_call(matching!("idle-oauth"))
            .returns(Ok(Some(login("old-access", "old-refresh", 0)))),
        LoginStoreMock::lock_tokens
            .each_call(matching!(_))
            .answers_arc({
                let rights = rights.clone();
                Arc::new(move |_, id| {
                    rights.lock().unwrap().push(id.clone());
                    Ok(Box::new(Unimock::new(())))
                })
            }),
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
            .some_call(matching!((_, previous) if previous.refresh_token.expose() == "old-refresh"))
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
        let mut renewal = pin!(oauth.renew());
        for _ in 0..2 {
            tokio::select! {
                () = &mut renewal => panic!("the idle renewal loop returned"),
                tick = tokio::time::timeout(Duration::from_secs(40), ticks.recv()) => {
                    assert_eq!(tick.expect("the next renewal tick did not start"), Some(()));
                }
            }
        }
    }
    jobs.finish().await;

    let renewed_id = LoginId::Model("idle-oauth".to_owned());
    assert!(
        rights.lock().unwrap().as_slice() == [renewed_id.clone()],
        "only the OAuth login should ask for a rotation right"
    );
    let reports = reports.lock().unwrap();
    assert_eq!(reports.len(), 1, "one idle refusal report");
    assert!(reports[0].0 == renewed_id, "the refused OAuth login ID");
    assert_eq!(reports[0].1, LoginRefusal::RefreshRefused);
    assert_eq!(
        capture.events().as_slice(),
        [(
            Level::WARN,
            Fields(vec![(
                "message".to_owned(),
                "Could not refresh a login".to_owned()
            )])
        )]
    );
}
