//! Merge complete provider usage objects within the capture limit.

use std::collections::BTreeMap;
use std::io::{self, Write};

use serde::Serializer as _;
use serde_json::value::RawValue;

use super::RawUsage;

/// Maximum bytes of JSON text in one capture or the merged usage.
pub(super) const USAGE_CAP: usize = 16_384;

/// The merged provider objects for one answer.
#[derive(Default)]
pub(super) struct UsageObjects {
    /// The merged `usage` object.
    pub(super) usage: ProviderUsage,
    /// The merged `tool_usage` object.
    pub(super) tool_usage: ProviderUsage,
}

/// The complete objects accepted for one usage field so far.
#[derive(Default)]
pub(super) struct ProviderUsage(Option<BTreeMap<String, Box<RawValue>>>);

impl ProviderUsage {
    /// Apply all keys of a complete object if the projected JSON fits the cap.
    pub(super) fn merge(&mut self, bytes: &[u8]) -> bool {
        let Ok(incoming) = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(bytes) else {
            return false;
        };
        let retained = self
            .0
            .iter()
            .flat_map(BTreeMap::iter)
            .filter(|(key, _)| !incoming.contains_key(*key));
        let mut serializer = serde_json::Serializer::new(ByteBudget(USAGE_CAP));
        if serializer
            .collect_map(retained.chain(incoming.iter()))
            .is_err()
        {
            return false;
        }
        self.0.get_or_insert_default().extend(incoming);
        true
    }

    /// Serialize the merged object if any complete object was accepted.
    pub(super) fn into_raw(self) -> Option<RawUsage> {
        let text = serde_json::to_string(&self.0?).ok()?;
        Some(RawUsage(text))
    }
}

/// Count serialized bytes without storing the JSON or copying the retained keys.
struct ByteBudget(usize);

impl Write for ByteBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
