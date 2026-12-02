//! Model login authorization at the end of an upload.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::http::StatusCode;
use futures_util::{StreamExt as _, stream};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_sidecar::revocation::{RevocationStore, RevocationStoreError, VerifiedToken};
use tokio::sync::oneshot;

use super::assert_error;
use super::support::stores::{
    MemoryLogins, MemoryRevocations, api_login, codex_request, embedded, turn,
};
use super::support::{Server, client};

#[tokio::test]
async fn an_api_key_login_removed_during_upload_is_refused_before_forwarding() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = Server::start(Router::new().fallback({
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::Relaxed);
            async { StatusCode::OK }
        }
    }))
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let (permitted, authorized) = oneshot::channel();
    let revocations = Arc::new(ObservePermit {
        store: MemoryRevocations::default(),
        permitted: Mutex::new(Some(permitted)),
    });
    let sidecar = Server::start(embedded(logins.clone(), revocations).router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "removed-during-upload");
    let (waiting, incomplete) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let upload = stream::iter([Ok(Bytes::from_static(b"{"))]).chain(stream::once(async {
        waiting.send(()).unwrap();
        released.await.unwrap();
        Ok::<_, io::Error>(Bytes::from_static(b"}"))
    }));
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let request = tokio::spawn(
        codex_request(&client(), &sidecar, &turn)
            .body(reqwest::Body::wrap_stream(upload))
            .send(),
    );

    tokio::time::timeout(Duration::from_secs(10), async {
        authorized.await.unwrap();
        incomplete.await.unwrap();
    })
    .await
    .expect("the gateway did not reach the incomplete upload");
    logins.remove();
    release.send(()).unwrap();

    assert_error(
        request.await.unwrap().unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "API key removed before forwarding",
    )
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

struct ObservePermit {
    store: MemoryRevocations,
    permitted: Mutex<Option<oneshot::Sender<()>>>,
}

#[async_trait::async_trait]
impl RevocationStore for ObservePermit {
    async fn permits(&self, token: &VerifiedToken) -> Result<bool, RevocationStoreError> {
        let permitted = self.store.permits(token).await?;
        if let Some(signal) = self.permitted.lock().unwrap().take() {
            signal.send(()).unwrap();
        }
        Ok(permitted)
    }

    async fn revoke(&self, token: &VerifiedToken) -> Result<(), RevocationStoreError> {
        self.store.revoke(token).await
    }
}
