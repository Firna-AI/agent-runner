//! The signed turn-token representation, shared by issuers and gateways.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::error::{Error, InvalidToken};

const CLAUDE_SUBSCRIPTION: &str = "sk-ant-oat01-";
const ANTHROPIC_KEY: &str = "sk-ant-api-";
const OPENAI: &str = "sk-";
const VERSION: &str = "tt1.";

/// The claims in an Ed25519-signed turn token.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claims {
    /// The ID of the public verification key.
    pub kid: String,
    /// The only agent this token can authenticate.
    pub agent: Agent,
    /// The provider login available to this turn.
    pub login_id: String,
    /// The backend's turn ID.
    pub turn_id: TurnId,
    /// The instant at which new requests lose access.
    pub exp: Timestamp,
    /// The GitHub login available to this turn, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_login_id: Option<String>,
}

impl Claims {
    fn check_ids(&self) -> Result<(), InvalidToken> {
        if self.kid.is_empty()
            || self.login_id.is_empty()
            || self.github_login_id.as_ref().is_some_and(String::is_empty)
        {
            return Err(InvalidToken);
        }
        Ok(())
    }
}

/// Sign the exact wire representation with the backend's private Ed25519 key.
pub fn sign(
    claims: &Claims,
    kind: LoginKind,
    signing_key: &SigningKey,
) -> Result<SensitiveString, InvalidToken> {
    claims.check_ids()?;
    let json = serde_json::to_vec(claims).or(Err(InvalidToken))?;
    let prefix = prefix_for(claims.agent, kind);
    let signed = format!("{prefix}{VERSION}{}", URL_SAFE_NO_PAD.encode(json));
    let signature = signing_key.sign(signed.as_bytes());
    Ok(SensitiveString::new(format!(
        "{signed}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )))
}

pub(crate) struct Verified {
    pub(crate) claims: Claims,
    pub(crate) fingerprint: String,
    pub(crate) checked_at: Timestamp,
    prefix: &'static str,
}

impl Verified {
    pub(crate) fn check_login(&self, agent: Agent, kind: LoginKind) -> Result<(), InvalidToken> {
        if self.claims.agent != agent || self.prefix != prefix_for(agent, kind) {
            return Err(InvalidToken);
        }
        Ok(())
    }
}

pub(crate) struct Keyring(BTreeMap<String, VerifyingKey>);

impl Keyring {
    pub(crate) fn load(keys: BTreeMap<String, String>) -> Result<Self, Error> {
        if keys.is_empty() {
            return Err(Error::Settings);
        }
        let mut verified = BTreeMap::new();
        for (id, raw) in keys {
            let bytes: [u8; 32] = URL_SAFE_NO_PAD
                .decode(raw)
                .or(Err(Error::Settings))?
                .try_into()
                .or(Err(Error::Settings))?;
            let key = VerifyingKey::from_bytes(&bytes).or(Err(Error::Settings))?;
            if id.is_empty() || key.is_weak() {
                return Err(Error::Settings);
            }
            verified.insert(id, key);
        }
        Ok(Self(verified))
    }

    pub(crate) fn verify(&self, token: &str, now: Timestamp) -> Result<Verified, InvalidToken> {
        let (prefix, claims) = [CLAUDE_SUBSCRIPTION, ANTHROPIC_KEY, OPENAI]
            .into_iter()
            .find_map(|prefix| {
                token
                    .strip_prefix(prefix)?
                    .strip_prefix(VERSION)
                    .map(|rest| (prefix, rest))
            })
            .ok_or(InvalidToken)?;
        let (encoded_claims, encoded_signature) = claims.split_once('.').ok_or(InvalidToken)?;
        let signature = URL_SAFE_NO_PAD
            .decode(encoded_signature)
            .or(Err(InvalidToken))?;
        let signature = Signature::from_slice(&signature).or(Err(InvalidToken))?;
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded_claims)
            .or(Err(InvalidToken))?;
        let claims: Claims = serde_json::from_slice(&decoded).or(Err(InvalidToken))?;
        let signed = &token[..token.len() - encoded_signature.len() - 1];
        let key = self.0.get(&claims.kid).ok_or(InvalidToken)?;
        key.verify_strict(signed.as_bytes(), &signature)
            .or(Err(InvalidToken))?;
        claims.check_ids()?;
        if now >= claims.exp {
            return Err(InvalidToken);
        }
        Ok(Verified {
            claims,
            fingerprint: URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes())),
            checked_at: now,
            prefix,
        })
    }
}

pub(crate) fn contains_token_marker(text: &str) -> bool {
    ["sk-ant-oat01-tt1.", "sk-ant-api-tt1.", "sk-tt1."]
        .into_iter()
        .any(|marker| text.contains(marker))
}

fn prefix_for(agent: Agent, kind: LoginKind) -> &'static str {
    match (agent, kind) {
        (Agent::Claude, LoginKind::Token) => CLAUDE_SUBSCRIPTION,
        (Agent::Claude, LoginKind::ApiKey) => ANTHROPIC_KEY,
        (Agent::Codex, _) => OPENAI,
    }
}
