//! Classify work-tree paths for file diffs and checkpoint trees.

use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use git2::FileMode;
use rustix::fs::FileType;

use crate::error::{Error, Result};
use crate::paths::{RootPath, missing_entry};

pub(super) enum WorkingEntry {
    Link,
    File(File, FileMode),
    Directory,
}

pub(super) fn working_entry(root: &RootPath, path: &Path) -> Result<Option<WorkingEntry>> {
    let parent = path.parent().ok_or(Error::Unavailable)?;
    match parent.canonicalize() {
        Ok(canonical) if canonical == parent => {}
        Ok(_) => return Ok(None),
        Err(error) if missing_entry(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let entry = match root.entry_type(path) {
        Ok(FileType::Symlink) => WorkingEntry::Link,
        Ok(FileType::RegularFile) => {
            let file = root.regular_file(path)?;
            let mode = if file.metadata()?.permissions().mode() & 0o100 != 0 {
                FileMode::BlobExecutable
            } else {
                FileMode::Blob
            };
            WorkingEntry::File(file, mode)
        }
        Ok(FileType::Directory) => WorkingEntry::Directory,
        Err(Error::Missing) => return Ok(None),
        Ok(_) => return Err(Error::Unavailable),
        Err(error) => return Err(error),
    };
    Ok(Some(entry))
}
