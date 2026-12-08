//! Frame transparency and failure delivery at the metered body boundary.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, header};
use futures_util::{StreamExt as _, stream};
use http_body::{Body as _, Frame};
use http_body_util::{BodyExt as _, Full, StreamBody};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tracing::Level;
use tracing::instrument::WithSubscriber as _;
use unimock::{MockFn as _, Unimock, matching};

use crate::hooks::RequestId;
use crate::jobs::Jobs;
use crate::token::Claims;
use crate::tracing_capture::{Capture, Fields};

use super::super::{ModelUsage, RawUsage, TokenUsage, UsageSink, UsageSinkError, UsageSinkMock};
use super::MeteredBody;

const JSON: &str = r#"{"model":"example","usage":{"input_tokens":7}}"#;
const PARTIAL_JSON: &str = r#"{"model":"example","usage":{"input_tokens":7}"#;
const PARTIAL_WARNING: &str = "Could not read the complete usage of a model answer";
const HANG_GUARD: Duration = Duration::from_secs(10);

#[tokio::test]
async fn forwards_trailers_and_body_metadata() {
    let trailers = HeaderMap::from_iter([(
        header::ETAG,
        HeaderValue::from_static("\"fixture-trailer\""),
    )]);
    let inner = Body::new(
        Full::new(Bytes::from_static(JSON.as_bytes()))
            .with_trailers(std::future::ready(Some(Ok(trailers.clone())))),
    );
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(inner, sink);
    tokio::time::timeout(HANG_GUARD, async {
        assert_eq!(body.size_hint().exact(), Some(JSON.len() as u64));
        assert!(!body.is_end_stream());
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, JSON);
        let frame = body.frame().await.unwrap().unwrap();
        assert_eq!(frame.into_trailers().unwrap(), trailers);
        assert!(body.frame().await.is_none());
        jobs.finish().await;
        assert_eq!(records.try_recv(), Ok(expected(false)));
        assert_eq!(records.try_recv().ok(), None);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test]
async fn forwards_an_upstream_error_and_reports_partial_usage_once() {
    let upstream = StreamBody::new(stream::iter([
        Ok(Frame::data(Bytes::from_static(JSON.as_bytes()))),
        Err(io::Error::other("fixture read failed")),
    ]));
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(Body::new(upstream), sink);
    tokio::time::timeout(HANG_GUARD, async {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, JSON);
        let frame = body.frame().await.unwrap();
        assert_eq!(frame.unwrap_err().to_string(), "fixture read failed");
        jobs.finish().await;
        assert_eq!(records.try_recv(), Ok(expected(true)));
        assert_eq!(records.try_recv().ok(), None);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test]
async fn reports_complete_usage_after_a_dropped_body_reads_the_rest() {
    let prefix = r#"{"model":"example","usage":{"#;
    let (send_tail, tail) = oneshot::channel();
    let frames = stream::iter([Ok(Frame::data(Bytes::from_static(prefix.as_bytes())))])
        .chain(stream::once(async move { tail.await.map(Frame::data) }));
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(Body::new(StreamBody::new(frames)), sink);
    tokio::time::timeout(HANG_GUARD, async {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, prefix);
        drop(body);
        let sent = send_tail.send(Bytes::from_static(br#""input_tokens":7}}"#));

        assert_eq!(records.recv().await, Some(expected(false)));
        assert_eq!(sent, Ok(()));
        jobs.finish().await;
        assert_eq!(records.try_recv().ok(), None);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test]
async fn reports_retained_usage_once_when_the_drain_hits_a_read_error() {
    let (send_error, error) = oneshot::channel();
    let first = Ok(Frame::data(Bytes::from_static(JSON.as_bytes())));
    let tail = stream::once(async move { Err(error.await.unwrap()) });
    let upstream = StreamBody::new(stream::iter([first]).chain(tail));
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(Body::new(upstream), sink);
    tokio::time::timeout(HANG_GUARD, async {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, JSON);
        drop(body);
        send_error
            .send(io::Error::other("fixture read failed"))
            .unwrap();

        assert_eq!(records.recv().await, Some(expected(true)));
        jobs.finish().await;
        assert_eq!(records.try_recv().ok(), None);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test]
async fn reports_usage_once_when_the_body_is_dropped_outside_tokio() {
    let first = Ok::<_, io::Error>(Frame::data(Bytes::from_static(JSON.as_bytes())));
    let inner = StreamBody::new(stream::iter([first]).chain(stream::pending()));
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(Body::new(inner), sink.clone());
    tokio::time::timeout(HANG_GUARD, async {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, JSON);

        let (dropped, completed) = oneshot::channel();
        let thread = std::thread::spawn(move || {
            drop(body);
            dropped.send(()).unwrap();
        });
        completed.await.unwrap();
        thread.join().unwrap();

        jobs.finish().await;
        assert_eq!(records.try_recv(), Ok(expected(true)));
        assert_eq!(records.try_recv().ok(), None);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn partial_usage_warns_in_the_poll_subscriber() {
    let capture = Capture::default();
    let (sink, mut records) = recording_sink(Ok(()));
    let (mut body, jobs) = wrap(Body::from(PARTIAL_JSON), sink.clone());
    tokio::time::timeout(HANG_GUARD, async {
        let data = body
            .frame()
            .with_subscriber(capture.dispatcher())
            .await
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        assert_eq!(data, PARTIAL_JSON);
        jobs.finish().await;
        assert_eq!(records.try_recv(), Ok(expected(true)));
        assert_eq!(records.try_recv().ok(), None);
        assert_eq!(capture.events().as_slice(), &[warning(PARTIAL_WARNING)]);
    })
    .await
    .expect("metered body test hung");
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_partial_usage_logs_one_warning() {
    assert_usage_warnings(PARTIAL_JSON, Ok(()), true, &[warning(PARTIAL_WARNING)]).await;
}

#[tokio::test(flavor = "current_thread")]
async fn refused_complete_usage_logs_one_warning() {
    assert_usage_warnings(
        JSON,
        Err(UsageSinkError),
        false,
        &[warning("Could not record the usage of a model answer")],
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_complete_usage_logs_no_warning() {
    assert_usage_warnings(JSON, Ok(()), false, &[]).await;
}

async fn assert_usage_warnings(
    bytes: &'static str,
    result: Result<(), UsageSinkError>,
    partial: bool,
    warnings: &[(Level, Fields)],
) {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let (sink, mut records) = recording_sink(result);
    let (body, jobs) = wrap(Body::from(bytes), sink);
    tokio::time::timeout(HANG_GUARD, async {
        assert_eq!(body.collect().await.unwrap().to_bytes(), bytes);
        jobs.finish().await;
        assert_eq!(records.try_recv(), Ok(expected(partial)));
        assert_eq!(records.try_recv().ok(), None);
        let events = capture.events();
        let captured: Vec<_> = events
            .iter()
            .filter(|(level, _)| *level == Level::WARN)
            .collect();
        assert_eq!(captured, warnings.iter().collect::<Vec<_>>());
    })
    .await
    .expect("metered body test hung");
}

fn warning(message: &str) -> (Level, Fields) {
    (
        Level::WARN,
        Fields(vec![("message".to_owned(), message.to_owned())]),
    )
}

fn wrap(inner: Body, sink: Arc<dyn UsageSink>) -> (Body, Jobs) {
    let headers = HeaderMap::from_iter([(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    )]);
    let claims = Claims {
        kid: "fixture".to_owned(),
        agent: Agent::Claude,
        login_id: "body-login".to_owned(),
        turn_id: TurnId::new("body-turn").unwrap(),
        exp: Timestamp::from_millis(1).unwrap(),
        github_login_id: None,
    };
    let jobs = Jobs::default();
    let request = RequestId::from_u128(1);
    let (body, metered) = MeteredBody::wrap(inner, &headers, &claims, request, sink, jobs.clone());
    assert!(metered);
    (body, jobs)
}

fn recording_sink(
    result: Result<(), UsageSinkError>,
) -> (Arc<Unimock>, mpsc::UnboundedReceiver<ModelUsage>) {
    let (reported, records) = mpsc::unbounded_channel();
    let sink = Unimock::new(
        UsageSinkMock::record
            .each_call(matching!(_))
            .answers_arc(Arc::new(move |_, usage| {
                reported.send(usage).unwrap();
                result
            })),
    );
    (Arc::new(sink), records)
}

fn expected(partial: bool) -> ModelUsage {
    ModelUsage {
        turn_id: TurnId::new("body-turn").unwrap(),
        login_id: "body-login".to_owned(),
        agent: Agent::Claude,
        request_id: RequestId::from_u128(1),
        model: Some("example".to_owned()),
        tokens: TokenUsage {
            input: Some(7),
            ..TokenUsage::default()
        },
        provider_usage: Some(RawUsage(r#"{"input_tokens":7}"#.to_owned())),
        provider_tool_usage: None,
        service_tier: None,
        web_searches: None,
        partial,
    }
}
