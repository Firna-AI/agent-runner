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
use tokio::runtime::Builder;
use tokio::sync::mpsc::unbounded_channel;
use unimock::{MockFn, Unimock, matching};

use crate::error::Error;
use crate::revocation::{DEFAULT_RETENTION, RevocationStore, RevocationStoreError, VerifiedToken};
use crate::token::{Claims, Keyring, sign};

use super::{DenyList, RevokedTokens, WriteRevocationsMock};

#[test]
fn a_signature_checked_before_expiry_cannot_authorize_after_pruning() {
    let expiry = Timestamp::from_millis(200).unwrap();
    let before = Timestamp::from_millis(199).unwrap();
    let corrected = Timestamp::from_millis(198).unwrap();
    let valid_signature = verified("fixture-turn", before, expiry);
    let unrelated = verified("unrelated", corrected, before);
    let mut records = RevokedTokens {
        entries: BTreeMap::from([(valid_signature.digest().to_owned(), expiry)]),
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
    let expected = BTreeMap::from([(token.digest().to_owned(), expiry)]);
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let file = Unimock::new(
        WriteRevocationsMock::write
            .each_call(matching!(_))
            .answers_arc({
                let attempts = attempts.clone();
                Arc::new(move |_, records| {
                    let mut attempts = attempts.lock().unwrap();
                    attempts.push(records.entries.clone());
                    if attempts.len() == 1 {
                        return Err(Error::Revocations);
                    }
                    Ok(())
                })
            }),
    );
    let list = DenyList::new(
        RevokedTokens::default(),
        Box::new(file.clone()),
        0,
        DEFAULT_RETENTION,
    );

    assert!(matches!(
        list.revoke(&token).await,
        Err(RevocationStoreError)
    ));
    assert_eq!(
        attempts.lock().unwrap().as_slice(),
        slice::from_ref(&expected)
    );
    list.revoke(&verified("revoked", now, expiry))
        .await
        .unwrap();
    assert_eq!(*attempts.lock().unwrap(), [expected.clone(), expected]);
}

/// Keep the mock on the test thread while the runtime drains disk writes.
#[test]
fn queued_revocation_denies_immediately_and_saves_both_records() {
    let now = Timestamp::from_millis(199).unwrap();
    let expiry = Timestamp::from_millis(200).unwrap();
    let (snapshots, mut writes) = unbounded_channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let file = Unimock::new(
        WriteRevocationsMock::write
            .each_call(matching!(_))
            .answers_arc(Arc::new(move |_, records| {
                snapshots
                    .send(records.entries.clone())
                    .or(Err(Error::Revocations))?;
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .or(Err(Error::Revocations))
            })),
    );
    let writer = file.clone();
    let runtime = Builder::new_current_thread().enable_time().build().unwrap();
    runtime.block_on(async move {
        let list = DenyList::new(
            RevokedTokens::default(),
            Box::new(writer),
            0,
            DEFAULT_RETENTION,
        );
        let revoked = verified("revoked", now, expiry);
        let queued = verified("queued", now, expiry);
        let other = verified("other", now, expiry);
        let mut revoking = pin!(list.revoke(&revoked));
        let mut context = Context::from_waker(Waker::noop());
        assert!(revoking.as_mut().poll(&mut context).is_pending());
        let first = tokio::time::timeout(Duration::from_secs(10), writes.recv())
            .await
            .expect("revocation never reached the write")
            .unwrap();
        assert_eq!(
            first,
            BTreeMap::from([(revoked.digest().to_owned(), expiry)])
        );

        let pending_write = revoking.as_mut().poll(&mut context);
        let permits_other = list.permits(&other).await.unwrap();
        let permits_revoked = list.permits(&revoked).await.unwrap();
        let mut waiting = pin!(list.revoke(&queued));
        assert!(waiting.as_mut().poll(&mut context).is_pending());
        let permits_queued = list.permits(&queued).await.unwrap();
        release.send(()).unwrap();
        assert!(pending_write.is_pending());
        revoking.await.unwrap();
        assert!(permits_other);
        assert!(!permits_revoked);
        assert!(!permits_queued);

        let (saved, ()) = tokio::join!(waiting, async {
            let second = tokio::time::timeout(Duration::from_secs(10), writes.recv())
                .await
                .expect("queued revocation never reached the write")
                .unwrap();
            assert_eq!(
                second,
                BTreeMap::from([
                    (revoked.digest().to_owned(), expiry),
                    (queued.digest().to_owned(), expiry)
                ])
            );
            release.send(()).unwrap();
        });
        saved.unwrap();
    });
}

fn verified(turn_id: &str, now: Timestamp, expiry: Timestamp) -> VerifiedToken {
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
