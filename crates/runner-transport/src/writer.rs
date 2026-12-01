//! Per-connection guard against writes after a partial or failed frame.

use crate::error::Error;

pub(crate) struct Writer<W> {
    stream: W,
    usable: bool,
}

impl<W> Writer<W> {
    pub(crate) fn new(stream: W) -> Self {
        Self {
            stream,
            usable: true,
        }
    }

    pub(crate) fn begin(&mut self) -> Result<&mut W, Error> {
        if !self.usable {
            return Err(Error::WriteUnusable);
        }
        self.usable = false;
        Ok(&mut self.stream)
    }

    pub(crate) fn complete(&mut self) {
        self.usable = true;
    }
}
