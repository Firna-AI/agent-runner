//! The gateway client with a mocked lookup and a loopback upstream.

use std::future::IntoFuture as _;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::header::HOST;
use axum::http::{HeaderValue, Request, StatusCode};
use reqwest::Url;
use tokio::net::TcpListener;
use unimock::{MockFn as _, Unimock, matching};

use crate::destination::{AddressRule, LookupMock};

use super::{GatewayClient, ModelHttp as _};

/// The request line and the `host` header of a request that the upstream got.
type Received = (String, Option<HeaderValue>);

#[tokio::test]
async fn request_to_a_host_name_connects_to_the_address_of_the_checked_lookup() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let lookup = Arc::new(Unimock::new(
        LookupMock::lookup
            .some_call(matching!("upstream.test"))
            .returns(Ok(vec![address])),
    ));
    let client =
        GatewayClient::new(AddressRule::Public { loopback: true }, lookup.clone()).unwrap();
    let url = Url::parse(&format!(
        "http://upstream.test:{}/v1/models",
        address.port()
    ))
    .unwrap();
    let (upstream, received) = recording_upstream();

    let status = tokio::select! {
        sent = client.send(url, Request::new(Bytes::new())) => {
            sent.map(|answer| answer.status()).map_err(|error| error.to_string())
        }
        served = axum::serve(listener, upstream).into_future() => {
            Err(format!("the upstream stopped: {served:?}"))
        }
    };

    assert_eq!(status, Ok(StatusCode::ACCEPTED));
    let host = HeaderValue::from_str(&format!("upstream.test:{}", address.port())).unwrap();
    assert_eq!(
        *received.lock().unwrap(),
        [("GET /v1/models".to_owned(), Some(host))]
    );
}

/// An upstream that records each request and answers `202 Accepted`.
fn recording_upstream() -> (Router, Arc<Mutex<Vec<Received>>>) {
    let received = Arc::new(Mutex::new(Vec::new()));
    let upstream = Router::new().fallback({
        let received = received.clone();
        move |request: Request<Body>| {
            received.lock().unwrap().push((
                format!("{} {}", request.method(), request.uri()),
                request.headers().get(HOST).cloned(),
            ));
            async { StatusCode::ACCEPTED }
        }
    });
    (upstream, received)
}
