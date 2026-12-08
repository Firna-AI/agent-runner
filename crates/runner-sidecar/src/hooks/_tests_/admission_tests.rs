//! The end call of a request that goes after its start call admitted it.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::task::TaskTracker;
use unimock::{MockFn as _, Unimock, matching};

use crate::token::Claims;

use super::super::request::RequestHooksMock;
use super::super::{RequestEnd, RequestHooks, RequestId, RequestStart, Route};
use super::admit;

const ID: RequestId = RequestId::from_u128(7);
const HANG_GUARD: Duration = Duration::from_secs(10);

#[tokio::test]
async fn request_that_goes_before_it_reads_an_admission_gets_one_end_call() {
    let (ended, mut ends) = mpsc::unbounded_channel();
    let hooks: Arc<dyn RequestHooks> = Arc::new(Unimock::new((
        RequestHooksMock::start
            .each_call(matching!(_))
            .returns(Ok(())),
        RequestHooksMock::end
            .each_call(matching!(_))
            .answers_arc(Arc::new(move |_, end| ended.send(end).unwrap())),
    )));
    let tracker = TaskTracker::new();
    let request = request();
    tokio::time::timeout(HANG_GUARD, async {
        {
            let mut admission = pin!(admit(Some(&hooks), &tracker, &request));
            assert!(futures_util::poll!(&mut admission).is_pending());
            tracker.close();
            tracker.wait().await;
            assert_eq!(ends.try_recv(), Err(TryRecvError::Empty));
        }
        tracker.wait().await;
        assert_eq!(ends.try_recv(), Ok(RequestEnd::new(ID, None, false)));
        assert_eq!(ends.try_recv(), Err(TryRecvError::Empty));
    })
    .await
    .expect("admission test hung");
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
