//! Rejection markers identify access tokens and expire without another request.

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;

use super::{LoginId, Rotations, Tokens};

#[tokio::test]
async fn pruning_forgets_an_expired_rejection_for_an_idle_login() {
    let rotations = Rotations::default();
    let id = LoginId::Model("removed-login".to_owned());
    let expires = Timestamp::from_millis(20).unwrap();
    let before = Timestamp::from_millis(19).unwrap();
    let tokens = Tokens {
        access_token: SensitiveString::new("rejected"),
        refresh_token: SensitiveString::new("previous-refresh"),
        expires_at: expires,
    };
    {
        let mut entry = rotations.entry(id.clone()).unwrap().lock().await;
        entry.state.reject(&tokens, before);
        let revised = Tokens {
            refresh_token: SensitiveString::new("current-refresh"),
            ..tokens
        };
        assert!(entry.state.rejected(&revised));
    }
    rotations.prune(before);
    assert!(rotations.0.lock().unwrap().contains_key(&id));
    rotations.prune(expires);
    assert!(!rotations.0.lock().unwrap().contains_key(&id));
}
