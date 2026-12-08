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
/// without hooks. An admitted request owes one end call.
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
/// The start call runs to its end, also when the request goes first. When
/// it admits a request that is gone, the end hook then gets no status.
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
        runtime,
        id: request.id,
    };
    let (outcome, receiver) = oneshot::channel();
    let start = calls.clone().start(request.clone(), outcome);
    tracker.spawn_on(start, &calls.runtime);
    let mut pending = Pending {
        receiver,
        calls: Some(calls),
    };
    let outcome = (&mut pending.receiver).await;
    let calls = pending.calls.take();
    match outcome {
        Ok(Ok(())) => Ok(Admission(calls)),
        Ok(Err(refusal)) => Err(Refusal::Hook(refusal)),
        Err(_) => Err(Refusal::Hook(RequestRefusal::Unavailable)),
    }
}

/// The hooks and the tracker of one request, for its start and end calls.
#[derive(Clone)]
struct HookCalls {
    hooks: Arc<dyn RequestHooks>,
    tracker: TaskTracker,
    runtime: Handle,
    id: RequestId,
}

impl HookCalls {
    /// Call the start hook, and send its outcome to the request. When the
    /// request is gone and the hook admitted it, call the end hook here.
    async fn start(
        self,
        request: RequestStart,
        outcome: oneshot::Sender<Result<(), RequestRefusal>>,
    ) {
        let admitted = self.hooks.start(request).await;
        if let Err(Ok(())) = outcome.send(admitted) {
            self.hooks.end(RequestEnd::new(self.id, None, false)).await;
        }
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

/// The wait of a request for the outcome of its start call.
struct Pending {
    receiver: oneshot::Receiver<Result<(), RequestRefusal>>,
    calls: Option<HookCalls>,
}

impl Drop for Pending {
    /// When the request goes before it reads an outcome that admitted it,
    /// call the end hook with no status. Closing the channel first makes
    /// each later send fail, so that the start task then calls the end hook
    /// in place of this drop.
    fn drop(&mut self) {
        let Some(calls) = self.calls.take() else {
            return;
        };
        self.receiver.close();
        if let Ok(Ok(())) = self.receiver.try_recv() {
            calls.end(None, false);
        }
    }
}

#[cfg(test)]
#[path = "_tests_/admission_tests.rs"]
mod admission_tests;
