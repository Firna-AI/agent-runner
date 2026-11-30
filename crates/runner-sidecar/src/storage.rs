//! Atomic replacement of private JSON files.

use std::fs::File;
use std::io::{self, Write as _};
use std::path::Path;

use serde::Serialize;
use tempfile::NamedTempFile;

pub(crate) fn replace_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let directory = File::open(parent)?;
    let mut staged = NamedTempFile::new_in(parent)?;
    serde_json::to_writer(staged.as_file_mut(), data)?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    directory.sync_all()
}
