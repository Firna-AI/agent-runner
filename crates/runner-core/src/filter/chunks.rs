//! Filter one text stream while retaining an unfinished credential match.

use crate::error::Error;

use super::{OutputFilter, text};

#[derive(Default)]
pub(crate) struct Chunks {
    held: String,
    held_mask: usize,
}

#[cfg(test)]
#[path = "../_tests_/chunk_filter_tests.rs"]
mod chunk_filter_tests;

impl Chunks {
    pub(crate) fn push(
        &mut self,
        output: &OutputFilter,
        chunk: &str,
        finished: bool,
    ) -> Result<String, Error> {
        self.held.push_str(chunk);
        let filter = output.0.lock().or(Err(Error::Task))?;
        let masked = text::filter(&self.held, finished, &filter.patterns, &[], self.held_mask);
        self.held = masked.held;
        self.held_mask = masked.held_mask;
        Ok(masked.shown)
    }
}
