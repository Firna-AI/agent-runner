//! Observe a successful model response and hand its usage to the gateway's jobs.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::HeaderMap;
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt as _;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use crate::hooks::RequestId;
use crate::jobs::Jobs;
use crate::token::Claims;
use crate::warning::Warning;

use super::answer::Answer;
use super::{ModelUsage, UsageSink};

/// Pass every frame of a model body through while reading its usage.
pub(crate) struct MeteredBody {
    inner: Body,
    report: Option<Report>,
    jobs: Jobs,
    runtime: Handle,
}

struct Report {
    sink: Arc<dyn UsageSink>,
    answer: Answer,
    record: ModelUsage,
}

impl MeteredBody {
    /// Observe the body with the response headers, the logged-in turn's
    /// verified claims, and the ID of its request. Also return whether the
    /// sink gets a record of the body.
    pub(crate) fn wrap(
        inner: Body,
        headers: &HeaderMap,
        claims: &Claims,
        request: RequestId,
        sink: Arc<dyn UsageSink>,
        jobs: Jobs,
    ) -> (Body, bool) {
        let Ok(runtime) = Handle::try_current() else {
            Warning::IncompleteUsage.log();
            return (inner, false);
        };
        let body = Body::new(Self {
            inner,
            report: Some(Report {
                sink,
                answer: Answer::new(claims.agent, headers),
                record: ModelUsage::new(
                    claims.turn_id.clone(),
                    claims.login_id.clone(),
                    claims.agent,
                    request,
                ),
            }),
            jobs,
            runtime,
        });
        (body, true)
    }

    fn report(&mut self, ended: bool) {
        if let Some(report) = self.report.take() {
            self.jobs
                .tracker
                .spawn_on(report.finish(ended), &self.runtime);
        }
    }
}

impl HttpBody for MeteredBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        let next = Pin::new(&mut this.inner).poll_frame(cx);
        match &next {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(report) = &mut this.report {
                    report.observe(frame);
                }
                if this.inner.is_end_stream() {
                    this.report(true);
                }
            }
            Poll::Ready(Some(Err(_))) => this.report(false),
            Poll::Ready(None) => this.report(true),
            Poll::Pending => {}
        }
        next
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for MeteredBody {
    fn drop(&mut self) {
        if self.inner.is_end_stream() {
            self.report(true);
        } else if let Some(mut report) = self.report.take() {
            let inner = std::mem::replace(&mut self.inner, Body::empty());
            let stopping = self.jobs.stopping.clone();
            self.jobs.tracker.spawn_on(
                async move {
                    let ended = report.read_to_end(inner, stopping).await;
                    report.finish(ended).await;
                },
                &self.runtime,
            );
        }
    }
}

impl Report {
    fn observe(&mut self, frame: &Frame<Bytes>) {
        if let Some(bytes) = frame.data_ref() {
            self.answer.observe(bytes);
        }
    }

    /// Consume and release the upstream body before the sink receives the record.
    async fn read_to_end(&mut self, mut inner: Body, stopping: CancellationToken) -> bool {
        while !inner.is_end_stream() {
            tokio::select! {
                biased;
                () = stopping.cancelled() => return false,
                frame = inner.frame() => match frame {
                    Some(Ok(frame)) => self.observe(&frame),
                    Some(Err(_)) => return false,
                    None => return true,
                },
            }
        }
        true
    }

    /// Finish the answer and log partial usage in the caller's scope before returning the sink future.
    fn finish(self, ended: bool) -> impl Future<Output = ()> + Send {
        let Self {
            sink,
            answer,
            mut record,
        } = self;
        answer.finish(&mut record, ended);
        if record.partial {
            Warning::IncompleteUsage.log();
        }
        async move {
            if sink.record(record).await.is_err() {
                Warning::UsageRecordFailed.log();
            }
        }
    }
}

#[cfg(test)]
#[path = "_tests_/body_tests.rs"]
mod body_tests;
