//! Observe a successful model response and hand its usage to the gateway's jobs.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::HeaderMap;
use http_body::{Body as HttpBody, Frame, SizeHint};
use tokio::runtime::Handle;
use tokio_util::task::TaskTracker;

use crate::token::Claims;

use super::answer::Answer;
use super::{ModelUsage, UsageSink};

const PARTIAL_WARNING: &str = "Could not read the complete usage of a model answer";

/// Pass every frame of a model body through while reading its usage.
pub(crate) struct MeteredBody {
    inner: Body,
    report: Option<Report>,
}

struct Report {
    sink: Arc<dyn UsageSink>,
    tracker: TaskTracker,
    runtime: Handle,
    answer: Answer,
    record: ModelUsage,
}

impl MeteredBody {
    /// Observe the body with the response headers and the logged-in turn's verified claims.
    pub(crate) fn wrap(
        inner: Body,
        headers: &HeaderMap,
        claims: &Claims,
        sink: Arc<dyn UsageSink>,
        tracker: TaskTracker,
    ) -> Body {
        let Ok(runtime) = Handle::try_current() else {
            tracing::warn!("{PARTIAL_WARNING}");
            return inner;
        };
        Body::new(Self {
            inner,
            report: Some(Report {
                sink,
                tracker,
                runtime,
                answer: Answer::new(claims.agent, headers),
                record: ModelUsage::new(
                    claims.turn_id.clone(),
                    claims.login_id.clone(),
                    claims.agent,
                ),
            }),
        })
    }

    fn report(&mut self, ended: bool) {
        let Some(Report {
            sink,
            tracker,
            runtime,
            answer,
            mut record,
        }) = self.report.take()
        else {
            return;
        };
        answer.finish(&mut record, ended);
        if record.partial {
            tracing::warn!("{PARTIAL_WARNING}");
        }
        tracker.spawn_on(
            async move {
                if sink.record(record).await.is_err() {
                    tracing::warn!("Could not record the usage of a model answer");
                }
            },
            &runtime,
        );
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
                if let (Some(report), Some(bytes)) = (&mut this.report, frame.data_ref()) {
                    report.answer.observe(bytes);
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
        self.report(self.inner.is_end_stream());
    }
}

#[cfg(test)]
#[path = "_tests_/body_tests.rs"]
mod body_tests;
