//! The signed envelope and the release fields it authenticates.

use std::collections::BTreeSet;

use base64::{Engine, engine::general_purpose::STANDARD};
use data_encoding::HEXLOWER;
use ring::signature::{ED25519, UnparsedPublicKey};
use runner_core::protocol::handshake::{ProtocolVersion, Release};
use semver::Version;
use serde::Deserialize;
use url::Url;

use crate::Error;

pub(super) const MAX_MANIFEST: usize = 1024 * 1024;

pub(super) struct Key {
    pub(super) id: String,
    pub(super) bytes: [u8; 32],
}

pub(super) fn embedded_keys() -> Result<Vec<Key>, Error> {
    let text = option_env!("RUNNER_UPDATE_PUBLIC_KEYS").unwrap_or_default();
    let mut ids = BTreeSet::new();
    text.split(',')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (id, value) = entry.split_once('=').ok_or(Error::Build)?;
            let bytes = STANDARD.decode(value).or(Err(Error::Build))?;
            if id.is_empty() || !ids.insert(id) {
                return Err(Error::Build);
            }
            Ok(Key {
                id: id.to_owned(),
                bytes: bytes.try_into().or(Err(Error::Build))?,
            })
        })
        .collect()
}

pub(super) struct Build {
    pub(super) version: Version,
    target: String,
    features: Vec<String>,
    keys: Vec<Key>,
}

impl Build {
    pub(super) fn new(mut release: Release, keys: Vec<Key>) -> Result<Self, Error> {
        release.features.sort();
        release.features.dedup();
        Ok(Self {
            version: Version::parse(&release.version).or(Err(Error::Build))?,
            target: release.target,
            features: release.features,
            keys,
        })
    }

    pub(super) fn manifest_url(&self, mut base: Url) -> Result<Url, Error> {
        let features = if self.features.is_empty() {
            "base".to_owned()
        } else {
            self.features.join("+")
        };
        base.path_segments_mut()
            .or(Err(Error::Configuration))?
            .pop_if_empty()
            .extend([&self.target, &features, "manifest.json"]);
        Ok(base)
    }

    pub(super) fn verify(&self, bytes: &[u8]) -> Result<Manifest, Error> {
        let manifest = verify(bytes, &self.keys)?;
        if manifest.target != self.target || manifest.features != self.features {
            return Err(Error::BuildMismatch);
        }
        Ok(manifest)
    }
}

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signatures: Vec<Signature>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Signature {
    key_id: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Manifest {
    pub(super) version: Version,
    pub(super) protocol_version: ProtocolVersion,
    target: String,
    features: Vec<String>,
    pub(super) parts: Vec<Part>,
}

impl Manifest {
    pub(super) fn accepts_protocol(&self, accepted: &[ProtocolVersion]) -> Result<(), Error> {
        if accepted.contains(&self.protocol_version) {
            Ok(())
        } else {
            Err(Error::Protocol)
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Name {
    #[serde(rename = "agent-runner")]
    Runner,
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
}

impl Name {
    pub(super) const fn file(self) -> &'static str {
        match self {
            Self::Runner => "agent-runner",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Part {
    pub(super) name: Name,
    pub(super) url: String,
    #[serde(deserialize_with = "sha256")]
    pub(super) sha256: [u8; 32],
    pub(super) size_bytes: u64,
}

fn sha256<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<[u8; 32], D::Error> {
    let text = String::deserialize(deserializer)?;
    let mut digest = [0; 32];
    if text.len() != 64 || HEXLOWER.decode_mut(text.as_bytes(), &mut digest).is_err() {
        return Err(serde::de::Error::custom("expected lowercase SHA-256"));
    }
    Ok(digest)
}

fn verify(bytes: &[u8], keys: &[Key]) -> Result<Manifest, Error> {
    let envelope: Envelope = serde_json::from_slice(bytes).or(Err(Error::Manifest))?;
    let payload = STANDARD.decode(envelope.payload).or(Err(Error::Manifest))?;
    let trusted = envelope.signatures.iter().any(|signature| {
        let Some(key) = keys.iter().find(|key| key.id == signature.key_id) else {
            return false;
        };
        STANDARD
            .decode(&signature.signature)
            .is_ok_and(|signature| {
                UnparsedPublicKey::new(&ED25519, key.bytes)
                    .verify(&payload, &signature)
                    .is_ok()
            })
    });
    if !trusted {
        return Err(Error::Signature);
    }
    let manifest: Manifest = serde_json::from_slice(&payload).or(Err(Error::Manifest))?;
    let mut parts = BTreeSet::new();
    if manifest.parts.iter().any(|part| !parts.insert(part.name)) || !parts.contains(&Name::Runner)
    {
        return Err(Error::Manifest);
    }
    Ok(manifest)
}

#[cfg(test)]
#[path = "_tests_/manifest_tests.rs"]
mod manifest_tests;
