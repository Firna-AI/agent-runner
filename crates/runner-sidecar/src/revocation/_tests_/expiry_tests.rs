//! Authorization during revocation and after expiry.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::SigningKey;
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::Notify;
use unimock::{MockFn, Unimock, matching};

use crate::clock::ClockMock;
use crate::error::Error;
use crate::token::{Claims, Keyring, Verified, sign};

use super::{DenyList, RevokedTokens, WriteRevocations};

#[test]
fn a_signature_checked_before_expiry_cannot_authorize_after_pruning() {
    let expiry = Timestamp::from_millis(200).unwrap();
    let before = Timestamp::from_millis(199).unwrap();
    let valid_signature = verified("fixture-turn", before, expiry);
    let mut records = RevokedTokens {
        entries: BTreeMap::from([(valid_signature.fingerprint.clone(), expiry)]),
        ..Default::default()
    };
    assert!(!records.permits_at(&valid_signature, before));
    assert!(records.prune(expiry));
    assert!(records.entries.is_empty());
    assert!(!records.permits_at(&valid_signature, expiry));
    let saved = serde_json::to_vec(&records).unwrap();
    let restored: RevokedTokens = serde_json::from_slice(&saved).unwrap();
    assert!(!restored.permits_at(&valid_signature, before));
}

#[tokio::test]
async fn permits_checks_both_tokens_while_revocation_is_waiting_for_its_write() {
    let now = Timestamp::from_millis(199).unwrap();
    let expiry = Timestamp::from_millis(200).unwrap();
    let clock = Unimock::new(ClockMock::now.each_call(matching!()).returns(Some(now)));
    let entered = Arc::new(Notify::new());
    let (release, released) = mpsc::channel();
    let list = DenyList::new(
        RevokedTokens::default(),
        Box::new(HeldWrite {
            entered: entered.clone(),
            released: Mutex::new(released),
        }),
        false,
    );
    let revoked = verified("revoked", now, expiry);
    let other = verified("other", now, expiry);
    let mut revoking = pin!(list.revoke(verified("revoked", now, expiry)));
    let mut context = Context::from_waker(Waker::noop());
    assert!(revoking.as_mut().poll(&mut context).is_pending());
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("revocation never reached the write");

    let pending_write = revoking.as_mut().poll(&mut context);
    let permits_other = pin!(list.permits(&other, &clock)).poll(&mut context);
    let permits_revoked = pin!(list.permits(&revoked, &clock)).poll(&mut context);
    release.send(()).unwrap();
    assert!(pending_write.is_pending());
    revoking.await.unwrap();
    assert_eq!(permits_other, Poll::Ready(true));
    assert_eq!(permits_revoked, Poll::Ready(false));
}

struct HeldWrite {
    entered: Arc<Notify>,
    released: Mutex<mpsc::Receiver<()>>,
}

impl WriteRevocations for HeldWrite {
    fn write(&self, _: &RevokedTokens) -> Result<(), Error> {
        self.entered.notify_one();
        self.released
            .lock()
            .unwrap()
            .recv()
            .or(Err(Error::Revocations))
    }
}

fn verified(turn_id: &str, now: Timestamp, expiry: Timestamp) -> Verified {
    let signing = SigningKey::from_bytes(&[42; 32]);
    let keyring = Keyring::load(BTreeMap::from([(
        "fixture".to_owned(),
        URL_SAFE_NO_PAD.encode(signing.verifying_key().as_bytes()),
    )]))
    .unwrap();
    let claims = Claims {
        kid: "fixture".to_owned(),
        agent: Agent::Codex,
        login_id: "fixture-login".to_owned(),
        turn_id: TurnId::new(turn_id).unwrap(),
        exp: expiry,
        github_login_id: None,
    };
    let token = sign(&claims, LoginKind::ApiKey, &signing).unwrap();
    keyring.verify(token.expose(), now).unwrap()
}
