//! Process-local credentials and event filtering before persistence.

#[cfg(any(test, target_os = "linux"))]
mod chunks;
mod fields;
mod streaming;
mod text;

use std::ops::Range;
use std::sync::Mutex;

use runner_protocol::events::Event;
use runner_protocol::files::reports::SnapshotReport;
use runner_protocol::sensitive::{JsonObject, SensitiveString};

use crate::error::Error;

use self::streaming::Sanitizer;
use self::text::Pattern;

#[cfg(target_os = "linux")]
pub(crate) use self::chunks::Chunks;

/// Masks registered values without exposing them through a diagnostic or state file.
#[derive(Default)]
pub struct OutputFilter(Mutex<Sanitizer>);

impl OutputFilter {
    /// Register a token, including its runs of 21 or more Unicode scalars.
    pub fn register_token(&self, token: &SensitiveString) -> Result<(), Error> {
        self.register(token, true)
    }

    /// Register a secret value for exact-copy masking.
    pub fn register_secret(&self, secret: &SensitiveString) -> Result<(), Error> {
        self.register(secret, false)
    }

    fn register(&self, value: &SensitiveString, fragments: bool) -> Result<(), Error> {
        let mut filter = self.0.lock().or(Err(Error::Task))?;
        if !value.expose().is_empty() {
            if let Some(existing) = filter
                .patterns
                .iter_mut()
                .find(|pattern| pattern.value == value.expose())
            {
                existing.fragments |= fragments;
            } else {
                filter.patterns.push(Pattern {
                    value: value.expose().to_owned(),
                    fragments,
                });
            }
        }
        Ok(())
    }

    /// Mask a complete field or diagnostic before it leaves the runner.
    pub fn text(&self, text: &str) -> Result<String, Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        Ok(text::field(text, &filter.patterns).shown)
    }

    pub(crate) fn match_ranges<const N: usize>(
        &self,
        sources: [&[u8]; N],
    ) -> Result<[Vec<Range<usize>>; N], Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        Ok(sources.map(|source| {
            let mut ranges = Vec::new();
            let mut offset = 0;
            for chunk in source.utf8_chunks() {
                text::match_ranges(chunk.valid(), &filter.patterns, offset, &mut ranges);
                offset += chunk.valid().len() + chunk.invalid().len();
            }
            ranges
        }))
    }

    pub(crate) fn bytes(&self, source: &[u8]) -> Result<Vec<u8>, Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        let mut masked = Vec::with_capacity(source.len());
        for chunk in source.utf8_chunks() {
            masked.extend_from_slice(
                text::field(chunk.valid(), &filter.patterns)
                    .shown
                    .as_bytes(),
            );
            masked.extend_from_slice(chunk.invalid());
        }
        Ok(masked)
    }

    pub(crate) fn identity(&self, value: &str) -> Result<(), Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        if text::field(value, &filter.patterns).matched {
            return Err(Error::Identity);
        }
        Ok(())
    }

    pub(crate) fn object(&self, object: JsonObject) -> Result<JsonObject, Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        fields::object(object, &|raw| text::field(raw, &filter.patterns).shown)
    }

    pub(crate) fn event(&self, event: Event) -> Result<Vec<Event>, Error> {
        self.0.lock().or(Err(Error::Task))?.accept(event)
    }

    pub(crate) fn snapshot(&self, report: &mut SnapshotReport) -> Result<(), Error> {
        let filter = self.0.lock().or(Err(Error::Task))?;
        fields::snapshot(report, &|raw| text::field(raw, &filter.patterns).shown);
        Ok(())
    }
}

#[cfg(test)]
#[path = "../_tests_/filter_tests.rs"]
mod filter_tests;
