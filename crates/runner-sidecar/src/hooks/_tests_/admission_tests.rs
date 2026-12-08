//! The end call of a request that goes while its start call runs.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::mpsc;
use tokio_util::task::TaskTracker;
use unimock::{MockFn as _, Unimock, matching};

use crate::token::Claims;

use super::super::request::RequestHooksMock;
use super::super::{RequestEnd, RequestHooks, RequestId, RequestRefusal, RequestStart, Route};
use super::admit;

const ID: RequestId = RequestId::from_u128(7);
const HANG_GUARD: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_request_that_goes_gets_one_end_call_only_when_its_start_admitted_it() {
    let admitted_end = RequestEnd::new(ID, None, false);
    for (outcome, sent_before_the_request_goes, ends) in [
        (Ok(()), true, vec![admitted_end]),
        (Ok(()), false, vec![admitted_end]),
        (Err(RequestRefusal::Busy), true, vec![]),
        (Err(RequestRefusal::Busy), false, vec![]),
    ] {
        let case =
            format!("{outcome:?}, sent before the request goes: {sent_before_the_request_goes}");
        let (ended, mut recorded) = mpsc::unbounded_channel();
        let mock = Unimock::new((
            RequestHooksMock::start
                .each_call(matching!(_))
                .returns(outcome),
            RequestHooksMock::end
                .each_call(matching!(_))
                .answers_arc(Arc::new(move |_, end| ended.send(end).unwrap())),
        ));
        let hooks: Arc<dyn RequestHooks> = Arc::new(mock.no_verify_in_drop());
        let tracker = TaskTracker::new();
        let request = request();
        tokio::time::timeout(HANG_GUARD, async {
            {
                let mut admission = pin!(admit(Some(&hooks), &tracker, &request));
                assert!(futures_util::poll!(&mut admission).is_pending(), "{case}");
                if sent_before_the_request_goes {
                    tracker.close();
                    tracker.wait().await;
                }
            }
            tracker.close();
            tracker.wait().await;
        })
        .await
        .expect("admission test hung");
        let mut calls = Vec::new();
        while let Ok(end) = recorded.try_recv() {
            calls.push(end);
        }
        assert_eq!(calls, ends, "{case}");
    }
}

fn request() -> RequestStart {
    let claims = Claims {
        kid: "fixture".to_owned(),
        agent: Agent::Claude,
        login_id: "admission-login".to_owned(),
        turn_id: TurnId::new("admission-turn").unwrap(),
        exp: Timestamp::from_millis(1).unwrap(),
        github_login_id: None,
    };
    RequestStart::new(ID, claims, Route::ClaudeMessages, Bytes::from_static(b"{}"))
}
