//! Bounded Git versions and patches for one safely resolved path.

use std::fs;
use std::path::Path;

use git2::{Diff, DiffFormat, ErrorCode, FileMode, Patch, Tree};
use runner_core::protocol::files::reads::{DiffContent, FileDiff};
use runner_core::protocol::limits::MAX_FILE_CONTENT_BYTES;

use crate::error::{Error, Result, check_size};
use crate::paths::{RootPath, read_limited, text};

use super::{Git, git_path};

const LIMIT: u64 = MAX_FILE_CONTENT_BYTES as u64;

impl Git {
    pub(crate) fn diff(
        &self,
        root: &RootPath,
        request: &FileDiff,
        base: Option<&str>,
    ) -> Result<DiffContent> {
        let path = request.path.as_str();
        let resolved = root.resolve(path)?;
        let (base_branch, base) = self.base(request.base_branch.as_deref().or(base))?;
        let comparison = self.comparison(&base, &[])?;
        let changed = comparison
            .deltas()
            .find(|delta| delta.new_file().path_bytes().and_then(git_path) == Some(path));
        let old_path = changed
            .as_ref()
            .and_then(|delta| delta.old_file().path_bytes().and_then(git_path))
            .unwrap_or(path);
        if old_path != path {
            root.resolve(old_path)?;
        }
        let old = self.old_version(&base, old_path)?;
        let new = if resolved.exists {
            let physical = root.path().join(path);
            let meta = physical.symlink_metadata()?;
            let bytes = if meta.is_symlink() {
                fs::read_link(physical)?
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec()
            } else if changed
                .as_ref()
                .is_some_and(|delta| delta.new_file().mode() == FileMode::Commit)
            {
                let child = RootPath::open(&physical)?;
                let git = Self::open(&child)?.ok_or(Error::Unavailable)?;
                format!(
                    "Subproject commit {}\n",
                    git.repo.head()?.peel_to_commit()?.id()
                )
                .into_bytes()
            } else {
                read_limited(root.regular_file(&resolved.path)?, LIMIT)?
            };
            check_size(bytes.len() as u64, LIMIT)?;
            Some(bytes)
        } else {
            None
        };
        if old.is_none() && new.is_none() {
            return Err(Error::Missing);
        }
        let patch = if changed.is_some() {
            let scoped = self.comparison(&base, &[old_path, path])?;
            scoped_patch(&scoped, path)?
        } else if old != new {
            buffer_patch(path, old.as_deref(), new.as_deref())?
        } else {
            String::new()
        };
        let old_text = old.as_deref().and_then(text);
        let new_text = new.as_deref().and_then(text);
        Ok(DiffContent {
            path: request.path.clone(),
            display_path: None,
            base_branch,
            display_base_branch: None,
            patch,
            old_content: old_text.map(str::to_owned),
            new_content: new_text.map(str::to_owned),
            binary: (old.is_some() && old_text.is_none()) || (new.is_some() && new_text.is_none()),
        })
    }

    fn old_version(&self, base: &Tree<'_>, path: &str) -> Result<Option<Vec<u8>>> {
        let entry = match base.get_path(Path::new(path)) {
            Ok(entry) => entry,
            Err(error) if error.code() == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if entry.filemode() == i32::from(FileMode::Commit) {
            return Ok(Some(
                format!("Subproject commit {}\n", entry.id()).into_bytes(),
            ));
        }
        let (size, kind) = self.repo.odb()?.read_header(entry.id())?;
        if kind != git2::ObjectType::Blob {
            return Err(Error::Unavailable);
        }
        check_size(size as u64, LIMIT)?;
        Ok(Some(self.repo.find_blob(entry.id())?.content().to_vec()))
    }
}

fn scoped_patch(diff: &Diff<'_>, path: &str) -> Result<String> {
    let mut bytes = Vec::new();
    let result = diff.print(DiffFormat::Patch, |delta, _, line| {
        if delta.new_file().path_bytes().and_then(git_path) != Some(path) {
            return true;
        }
        if matches!(line.origin(), ' ' | '+' | '-') {
            bytes.push(line.origin() as u8);
        }
        let remaining = LIMIT as usize + 1 - bytes.len();
        bytes.extend_from_slice(&line.content()[..line.content().len().min(remaining)]);
        bytes.len() <= LIMIT as usize
    });
    check_size(bytes.len() as u64, LIMIT)?;
    result?;
    patch_text(&bytes)
}

fn buffer_patch(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> Result<String> {
    let path = Path::new(path);
    let mut patch = Patch::from_buffers(
        old.unwrap_or_default(),
        old.map(|_| path),
        new.unwrap_or_default(),
        new.map(|_| path),
        None,
    )?;
    patch_text(patch.to_buf()?.as_ref())
}

fn patch_text(bytes: &[u8]) -> Result<String> {
    check_size(bytes.len() as u64, LIMIT)?;
    let patch = String::from_utf8_lossy(bytes).into_owned();
    check_size(patch.len() as u64, LIMIT)?;
    Ok(patch)
}
