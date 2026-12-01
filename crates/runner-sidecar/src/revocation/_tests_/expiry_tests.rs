//! Authorization during revocation and after expiry.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::slice;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Waker};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::SigningKey;
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use unimock::{MockFn, Unimock, matching};

use crate::clock::ClockMock;
use crate::error::Error;
use crate::token::{Claims, Keyring, Verified, sign};

use super::{DEFAULT_RETENTION, DenyList, RevokedTokens, WriteRevocations};

#[test]
fn a_signature_checked_before_expiry_cannot_authorize_after_pruning() {
    let expiry = Timestamp::from_millis(200).unwrap();
    let before = Timestamp::from_millis(199).unwrap();
    let corrected = Timestamp::from_millis(198).unwrap();
    let valid_signature = verified("fixture-turn", before, expiry);
    let unrelated = verified("unrelated", corrected, before);
    let mut records = RevokedTokens {
        entries: BTreeMap::from([(valid_signature.fingerprint.clone(), expiry)]),
        ..Default::default()
    };
    assert!(!records.permits_at(&valid_signature, before));
    assert!(!records.prune(
        Timestamp::from_millis(86_400_198).unwrap(),
        DEFAULT_RETENTION
    ));
    assert!(records.permits_at(&unrelated, corrected));
    assert!(!records.permits_at(&valid_signature, corrected));
    assert!(records.clone().prune(
        Timestamp::from_millis(5_200).unwrap(),
        Duration::from_secs(5)
    ));
    assert!(records.prune(
        Timestamp::from_millis(86_400_200).unwrap(),
        DEFAULT_RETENTION
    ));
    assert!(records.entries.is_empty());
    assert!(!records.permits_at(&valid_signature, expiry));
    let saved = serde_json::to_vec(&records).unwrap();
    let restored: RevokedTokens = serde_json::from_slice(&saved).unwrap();
    assert!(!restored.permits_at(&valid_signature, before));
    assert!(!restored.permits_at(&unrelated, corrected));
}

#[tokio::test]
async fn revoke_retries_a_failed_write_for_the_same_token() {
    let now = Timestamp::from_millis(199).unwrap();
    let expiry = Timestamp::from_millis(200).unwrap();
    let token = verified("revoked", now, expiry);
    let expected = BTreeMap::from([(token.fingerprint.clone(), expiry)]);
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let list = DenyList::new(
        RevokedTokens::default(),
        Box::new(FailFirstWrite(attempts.clone())),
        0,
        DEFAULT_RETENTION,
    );

    assert!(matches!(list.revoke(token).await, Err(Error::Revocations)));
    assert_eq!(
        attempts.lock().unwrap().as_slice(),
        slice::from_ref(&expected)
    );
    list.revoke(verified("revoked", now, expiry)).await.unwrap();
    assert_eq!(*attempts.lock().unwrap(), [expected.clone(), expected]);
}

struct FailFirstWrite(Arc<Mutex<Vec<BTreeMap<String, Timestamp>>>>);

impl WriteRevocations for FailFirstWrite {
    fn write(&self, records: &RevokedTokens) -> Result<(), Error> {
        let mut attempts = self.0.lock().unwrap();
        attempts.push(records.entries.clone());
        if attempts.len() == 1 {
            return Err(Error::Revocations);
        }
        Ok(())
    }
}

#[tokio::test]
async fn queued_revocation_denies_immediately_and_saves_after_disconnect() {
    let now = Timestamp::from_millis(199).unwrap();
    let expiry = Timestamp::from_millis(200).unwrap();
    let clock = Unimock::new(ClockMock::now.each_call(matching!()).returns(Some(now)));
    let (snapshots, mut writes) = unbounded_channel();
    let (release, released) = mpsc::channel();
    let list = DenyList::new(
        RevokedTokens::default(),
        Box::new(HeldWrite {
            snapshots,
            released: Mutex::new(released),
        }),
        0,
        DEFAULT_RETENTION,
    );
    let revoked = verified("revoked", now, expiry);
    let queued = verified("queued", now, expiry);
    let other = verified("other", now, expiry);
    let mut revoking = pin!(list.revoke(verified("revoked", now, expiry)));
    let mut context = Context::from_waker(Waker::noop());
    assert!(revoking.as_mut().poll(&mut context).is_pending());
    let first = tokio::time::timeout(Duration::from_secs(10), writes.recv())
        .await
        .expect("revocation never reached the write")
        .unwrap();
    assert_eq!(
        first,
        BTreeMap::from([(revoked.fingerprint.clone(), expiry)])
    );

    let pending_write = revoking.as_mut().poll(&mut context);
    let permits_other = list.permits(&other, &clock);
    let permits_revoked = list.permits(&revoked, &clock);
    let permits_queued = {
        let mut waiting = pin!(list.revoke(verified("queued", now, expiry)));
        assert!(waiting.as_mut().poll(&mut context).is_pending());
        list.permits(&queued, &clock)
    };
    release.send(()).unwrap();
    assert!(pending_write.is_pending());
    revoking.await.unwrap();
    assert!(permits_other);
    assert!(!permits_revoked);
    assert!(!permits_queued);

    let second = tokio::time::timeout(Duration::from_secs(10), writes.recv())
        .await
        .expect("queued revocation never reached the write")
        .unwrap();
    assert_eq!(
        second,
        BTreeMap::from([(revoked.fingerprint, expiry), (queued.fingerprint, expiry)])
    );
    release.send(()).unwrap();
}

struct HeldWrite {
    snapshots: UnboundedSender<BTreeMap<String, Timestamp>>,
    released: Mutex<mpsc::Receiver<()>>,
}

impl WriteRevocations for HeldWrite {
    fn write(&self, records: &RevokedTokens) -> Result<(), Error> {
        self.snapshots
            .send(records.entries.clone())
            .or(Err(Error::Revocations))?;
        self.released
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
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
