//! Approval answers at the deadline are ignored even before the timer wakes.

use std::path::PathBuf;
use std::sync::Arc;

use runner_protocol::ids::{RequestId, ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::Timestamp;
use tokio::sync::{oneshot, watch};
use unimock::{MockFn, Unimock, matching};

use crate::filter::OutputFilter;
use crate::secrets::{HelperCommands, Tools};
use crate::services::ClockMock;

use super::super::registry::Decision;

#[test]
fn ignores_an_answer_at_the_deadline_before_the_timer_is_polled() {
    let tools = Tools::new(HelperCommands::new(PathBuf::new()), PathBuf::new());
    let config = tools.config();
    let (_stop, cancellation) = watch::channel(false);
    let turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    };
    let filter = OutputFilter::default();
    let process = tools
        .activate(&config, turn, Arc::from([]), None, cancellation, &filter)
        .unwrap();
    process.ready();
    let session = tools.authenticate(&config.key()).unwrap();
    let request = RequestId::new("pending").unwrap();
    let expiry = Timestamp::from_millis(90_123).unwrap();
    let mut approval = tools
        .approvals
        .begin(request.clone(), session, Some(expiry))
        .unwrap();
    let clock = Unimock::new(ClockMock::now.some_call(matching!()).returns(Ok(expiry)));
    tools
        .approvals
        .answer(&request, &clock, || Decision::Deny(None))
        .unwrap();
    assert!(matches!(
        approval.receive.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
}
