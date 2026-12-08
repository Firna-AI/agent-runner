//! A recording double of the request hooks, and a served gateway that uses
//! it with a recording usage sink.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::middleware::{self, Next};
use runner_sidecar::Gateway;
use runner_sidecar::hooks::{
    RequestEnd, RequestHooks, RequestId, RequestRefusal, RequestStart, Route,
};
use runner_sidecar::usage::ModelUsage;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};

use super::stores::{MemoryLogins, MemoryRevocations, embedded_with};
use super::usage::{MemoryUsage, guarded};
use super::{Server, gateway_settings};

/// What the start hook got for one request.
#[derive(Debug, PartialEq)]
pub struct Started {
    pub id: RequestId,
    /// The signed claims in their JSON wire form.
    pub claims: Value,
    pub route: Route,
    pub body: Bytes,
}

/// A hooks double that records each call. It can refuse or hold the next
/// start, and hold the next end.
pub struct RecordingHooks {
    starts: mpsc::UnboundedSender<Started>,
    ends: mpsc::UnboundedSender<RequestEnd>,
    next_start: Mutex<Option<NextStart>>,
    next_end: Mutex<Option<oneshot::Receiver<()>>>,
}

enum NextStart {
    Refuse(RequestRefusal),
    Hold(oneshot::Receiver<()>),
    Panic,
}

impl RecordingHooks {
    /// Refuse the next start with this refusal.
    pub fn refuse_next(&self, refusal: RequestRefusal) {
        *self.next_start.lock().unwrap() = Some(NextStart::Refuse(refusal));
    }

    /// Panic in the next start, after its record, so that the start ends
    /// with no outcome.
    pub fn panic_next(&self) {
        *self.next_start.lock().unwrap() = Some(NextStart::Panic);
    }

    /// Hold the next start, after its record, until the test releases it.
    /// The start then admits its request.
    pub fn hold_next_start(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        *self.next_start.lock().unwrap() = Some(NextStart::Hold(held));
        release
    }

    /// Hold the next end, after its record, until the test releases it.
    pub fn hold_next_end(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        *self.next_end.lock().unwrap() = Some(held);
        release
    }
}

#[async_trait::async_trait]
impl RequestHooks for RecordingHooks {
    async fn start(&self, request: RequestStart) -> Result<(), RequestRefusal> {
        let next = self.next_start.lock().unwrap().take();
        let _ = self.starts.send(Started {
            id: request.id,
            claims: serde_json::to_value(&request.claims).unwrap(),
            route: request.route,
            body: request.body,
        });
        match next {
            Some(NextStart::Refuse(refusal)) => Err(refusal),
            Some(NextStart::Panic) => panic!("the start hook fails on purpose"),
            Some(NextStart::Hold(held)) => {
                let _ = held.await;
                Ok(())
            }
            None => Ok(()),
        }
    }

    async fn end(&self, end: RequestEnd) {
        let held = self.next_end.lock().unwrap().take();
        let _ = self.ends.send(end);
        if let Some(held) = held {
            let _ = held.await;
        }
    }
}

/// A served gateway with the recording hooks and a recording usage sink.
pub struct HookedGateway {
    sidecar: Option<Server>,
    gateway: Gateway,
    pub hooks: Arc<RecordingHooks>,
    /// The start calls so far.
    pub starts: mpsc::UnboundedReceiver<Started>,
    /// The end calls so far.
    pub ends: mpsc::UnboundedReceiver<RequestEnd>,
    /// One message for each request that the server dropped before its
    /// answer.
    pub drops: mpsc::UnboundedReceiver<()>,
    records: mpsc::UnboundedReceiver<ModelUsage>,
    _dir: Option<TempDir>,
}

/// The calls and the usage records that remain after `finish`.
pub struct Finished {
    pub starts: Vec<Started>,
    pub ends: Vec<RequestEnd>,
    pub records: Vec<ModelUsage>,
}

impl HookedGateway {
    /// Load the TOML settings and the file stores, with the hooks and the
    /// sink.
    pub async fn load(settings: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let path = gateway_settings(&dir, settings);
        Self::serve(Some(dir), |sink, hooks| async move {
            guarded(Gateway::load_with_hooks(&path, Some(sink), hooks))
                .await
                .unwrap()
        })
        .await
    }

    /// Build an embedded gateway on the memory login store, with the hooks
    /// and the sink.
    pub async fn embedded(logins: Arc<MemoryLogins>) -> Self {
        Self::serve(None, |sink, hooks| async move {
            let revocations = Arc::new(MemoryRevocations::default());
            embedded_with(logins, revocations, Some(sink), Some(hooks))
        })
        .await
    }

    async fn serve<F: Future<Output = Gateway>>(
        dir: Option<TempDir>,
        build: impl FnOnce(Arc<MemoryUsage>, Arc<RecordingHooks>) -> F,
    ) -> Self {
        let (starts, started) = mpsc::unbounded_channel();
        let (ends, ended) = mpsc::unbounded_channel();
        let hooks = Arc::new(RecordingHooks {
            starts,
            ends,
            next_start: Mutex::new(None),
            next_end: Mutex::new(None),
        });
        let (sink, records) = MemoryUsage::new();
        let gateway = build(sink, hooks.clone()).await;
        let (router, drops) = watch_drops(gateway.router());
        Self {
            sidecar: Some(guarded(Server::start(router)).await),
            gateway,
            hooks,
            starts: started,
            ends: ended,
            drops,
            records,
            _dir: dir,
        }
    }

    /// The base URL of the served gateway.
    pub fn url(&self) -> String {
        self.sidecar.as_ref().unwrap().url()
    }

    /// Stop serving, finish the gateway, and take what the channels hold.
    pub async fn finish(mut self) -> Finished {
        self.stop_serving().await;
        guarded(self.gateway.finish()).await;
        self.remaining()
    }

    /// Stop serving, check that the finish of the gateway waits for the
    /// held hook call, release that call, and finish.
    pub async fn finish_held(mut self, release: oneshot::Sender<()>) -> Finished {
        self.stop_serving().await;
        {
            let mut finish = pin!(self.gateway.finish());
            assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
            release.send(()).unwrap();
            guarded(finish).await;
        }
        self.remaining()
    }

    /// Stop serving, then release a held start and the held end call that
    /// follows it. Check that the finish of the gateway waits for each, and
    /// return that end call.
    pub async fn finish_held_start_and_end(
        mut self,
        start: oneshot::Sender<()>,
        end: oneshot::Sender<()>,
    ) -> (RequestEnd, Finished) {
        self.stop_serving().await;
        let ended = {
            let mut finish = pin!(self.gateway.finish());
            assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
            start.send(()).unwrap();
            let ended = guarded(self.ends.recv()).await.unwrap();
            assert_eq!(futures_util::poll!(&mut finish), Poll::Pending);
            end.send(()).unwrap();
            guarded(finish).await;
            ended
        };
        (ended, self.remaining())
    }

    async fn stop_serving(&mut self) {
        if let Some(sidecar) = self.sidecar.take() {
            guarded(sidecar.stop()).await;
        }
    }

    fn remaining(&mut self) -> Finished {
        Finished {
            starts: drain(&mut self.starts),
            ends: drain(&mut self.ends),
            records: drain(&mut self.records),
        }
    }
}

/// Drive the request until the signal, then drop the request, as an agent
/// that closes its connection. Return the output of the signal.
pub async fn leave_at<T, S: Future>(request: impl Future<Output = T>, signal: S) -> S::Output {
    tokio::select! {
        _ = request => panic!("the request ended before the signal"),
        signaled = signal => signaled,
    }
}

/// Send one message for each request that the server drops before the
/// router answers it.
fn watch_drops(router: Router) -> (Router, mpsc::UnboundedReceiver<()>) {
    let (dropped, drops) = mpsc::unbounded_channel();
    let router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
        let watch = DropWatch(Some(dropped.clone()));
        async move {
            let response = next.run(request).await;
            watch.answered();
            response
        }
    }));
    (router, drops)
}

struct DropWatch(Option<mpsc::UnboundedSender<()>>);

impl DropWatch {
    fn answered(mut self) {
        self.0 = None;
    }
}

impl Drop for DropWatch {
    fn drop(&mut self) {
        if let Some(dropped) = self.0.take() {
            let _ = dropped.send(());
        }
    }
}

fn drain<T>(receiver: &mut mpsc::UnboundedReceiver<T>) -> Vec<T> {
    let mut items = Vec::new();
    while let Ok(item) = receiver.try_recv() {
        items.push(item);
    }
    items
}
