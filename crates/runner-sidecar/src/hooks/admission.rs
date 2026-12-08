//! The start call and the end call of the request hooks for one request.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::Response;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio_util::task::TaskTracker;

use crate::refusal::Refusal;

use super::{RequestEnd, RequestHooks, RequestId, RequestRefusal, RequestStart};

/// The answer of the gateway, and whether the usage sink gets a record of
/// it.
pub(crate) struct Reply {
    pub(crate) response: Response,
    pub(crate) records_usage: bool,
}

impl Reply {
    /// An answer that gives no usage record.
    pub(crate) fn unmetered(response: Response) -> Self {
        Self {
            response,
            records_usage: false,
        }
    }
}

/// A request that the start hook admitted, or a request of a gateway
/// without hooks. An admitted request owes one end call: its answer makes
/// the call, or its drop makes the call with no status.
pub(crate) struct Admission(Option<HookCalls>);

impl Admission {
    /// Give the response of the answer, and call the end hook with its
    /// status in the background.
    pub(crate) fn answer(mut self, answer: Result<Reply, Refusal>) -> Response {
        let reply = answer.unwrap_or_else(|refusal| Reply::unmetered(refusal.response()));
        if let Some(calls) = self.0.take() {
            calls.end(Some(reply.response.status()), reply.records_usage);
        }
        reply.response
    }
}

impl Drop for Admission {
    /// Call the end hook with no status when the request ends with no
    /// answer, for example when the agent leaves it.
    fn drop(&mut self) {
        if let Some(calls) = self.0.take() {
            calls.end(None, false);
        }
    }
}

/// Run the start hook on the gateway tracker, and wait for its outcome.
/// The start call runs to its end, also when the request goes first. An
/// admission that the request does not read drops, so the end hook then
/// gets no status.
pub(crate) async fn admit(
    hooks: Option<&Arc<dyn RequestHooks>>,
    tracker: &TaskTracker,
    request: &RequestStart,
) -> Result<Admission, Refusal> {
    let Some(hooks) = hooks else {
        return Ok(Admission(None));
    };
    let Ok(runtime) = Handle::try_current() else {
        return Err(Refusal::Hook(RequestRefusal::Unavailable));
    };
    let calls = HookCalls {
        hooks: hooks.clone(),
        tracker: tracker.clone(),
        runtime: runtime.clone(),
        id: request.id,
    };
    let (outcome, admission) = oneshot::channel();
    tracker.spawn_on(calls.start(request.clone(), outcome), &runtime);
    match admission.await {
        Ok(Ok(admission)) => Ok(admission),
        Ok(Err(refusal)) => Err(Refusal::Hook(refusal)),
        Err(_) => Err(Refusal::Hook(RequestRefusal::Unavailable)),
    }
}

/// The hooks and the tracker of one request, for its start and end calls.
struct HookCalls {
    hooks: Arc<dyn RequestHooks>,
    tracker: TaskTracker,
    runtime: Handle,
    id: RequestId,
}

impl HookCalls {
    /// Call the start hook, and send its outcome to the request. Only an
    /// admission carries the end call. When the request is gone, the send
    /// fails and the admission drops here, inside this tracked task, so
    /// that the shutdown waits for its end call.
    async fn start(
        self,
        request: RequestStart,
        outcome: oneshot::Sender<Result<Admission, RequestRefusal>>,
    ) {
        let admitted = self.hooks.start(request).await;
        let _ = outcome.send(admitted.map(|()| Admission(Some(self))));
    }

    /// Call the end hook on the gateway tracker.
    fn end(self, status: Option<StatusCode>, records_usage: bool) {
        let Self {
            hooks,
            tracker,
            runtime,
            id,
        } = self;
        let end = RequestEnd::new(id, status, records_usage);
        tracker.spawn_on(async move { hooks.end(end).await }, &runtime);
    }
}

#[cfg(test)]
#[path = "_tests_/admission_tests.rs"]
mod admission_tests;
