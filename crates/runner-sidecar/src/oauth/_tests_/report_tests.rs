//! A refused login report can fail without exposing provider data.

use std::sync::Arc;
use std::time::Duration;

use tracing::Level;
use unimock::{MockFn as _, Unimock, matching};

use crate::jobs::Jobs;
use crate::logins::{LoginId, LoginRefusal, LoginStoreError, LoginStoreMock};
use crate::tracing_capture::{Capture, Fields};

use super::OAuth;

#[tokio::test]
async fn a_failed_refusal_report_logs_only_the_fixed_warning() {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let store = Unimock::new(
        LoginStoreMock::login_refused
            .some_call(matching!((LoginId::Model(id), LoginRefusal::Unauthorized) if id == "fixture-login"))
            .returns(Err(LoginStoreError::Unavailable))
            .once(),
    );
    let jobs = Jobs::default();
    let oauth = OAuth::new(
        Arc::new(Unimock::new(())),
        Arc::new(Unimock::new(())),
        Arc::new(store),
        jobs.clone(),
    );

    oauth.report_refusal(
        LoginId::Model("fixture-login".to_owned()),
        LoginRefusal::Unauthorized,
    );
    tokio::time::timeout(Duration::from_secs(10), jobs.finish())
        .await
        .expect("finish did not drain the refusal report");
    assert_eq!(
        capture.events().as_slice(),
        [(
            Level::WARN,
            Fields(vec![(
                "message".to_owned(),
                "Could not report a refused login".to_owned(),
            )])
        )]
    );
}
