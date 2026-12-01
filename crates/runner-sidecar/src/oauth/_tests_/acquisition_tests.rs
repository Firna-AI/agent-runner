//! Classify a login removed during rotation-right acquisition.

use std::sync::Arc;

use runner_protocol::wire::Timestamp;
use unimock::{MockFn as _, Unimock, matching};

use crate::clock::ClockMock;
use crate::jobs::Jobs;
use crate::logins::{LoginId, LoginStoreError, LoginStoreMock};

use super::rotation_tests::login;
use super::{OAuth, SelectError};

#[tokio::test]
async fn a_superseded_rotation_acquisition_reports_a_missing_login() {
    let observed = login("previous-access", "previous-refresh", 0);
    let store = Unimock::new((
        LoginStoreMock::model_login
            .each_call(matching!("removed-login"))
            .returns(Ok(Some(observed.clone()))),
        LoginStoreMock::lock_tokens
            .some_call(matching!((LoginId::Model(id)) if id == "removed-login"))
            .returns(Err(LoginStoreError::Superseded))
            .once(),
    ));
    let clock = Unimock::new(
        ClockMock::now
            .each_call(matching!())
            .returns(Some(Timestamp::from_millis(1).unwrap())),
    );
    let oauth = Arc::new(OAuth::new(
        Arc::new(clock),
        Arc::new(Unimock::new(())),
        Arc::new(store),
        Jobs::default(),
    ));

    assert!(matches!(
        oauth.model("removed-login", &observed, false).await,
        Err(SelectError::UnknownLogin)
    ));
}
