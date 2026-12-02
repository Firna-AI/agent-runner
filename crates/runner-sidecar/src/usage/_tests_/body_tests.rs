//! Frame transparency and failure delivery at the metered body boundary.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, header};
use futures_util::stream;
use http_body::{Body as _, Frame};
use http_body_util::{BodyExt as _, Full, StreamBody};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::mpsc;
use unimock::{MockFn as _, Unimock, matching};

use crate::jobs::Jobs;
use crate::token::Claims;

use super::super::{ModelUsage, TokenUsage, UsageSinkMock};
use super::MeteredBody;

const JSON: &str = r#"{"model":"example","usage":{"input_tokens":7}}"#;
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
    let (mut body, jobs, mut records) = wrap(inner);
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
    let (mut body, jobs, mut records) = wrap(Body::new(upstream));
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

fn wrap(inner: Body) -> (Body, Jobs, mpsc::UnboundedReceiver<ModelUsage>) {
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
    let (reported, records) = mpsc::unbounded_channel();
    let sink = Unimock::new(
        UsageSinkMock::record
            .each_call(matching!(_))
            .answers_arc(Arc::new(move |_, usage| {
                reported.send(usage).unwrap();
                Ok(())
            })),
    );
    let body = MeteredBody::wrap(
        inner,
        &headers,
        &claims,
        Arc::new(sink),
        jobs.tracker.clone(),
    );
    (body, jobs, records)
}

fn expected(partial: bool) -> ModelUsage {
    ModelUsage {
        turn_id: TurnId::new("body-turn").unwrap(),
        login_id: "body-login".to_owned(),
        agent: Agent::Claude,
        model: Some("example".to_owned()),
        tokens: TokenUsage {
            input: Some(7),
            ..TokenUsage::default()
        },
        partial,
    }
}
