//! Capture confined versions and render a patch from private Git objects.

use std::path::{Path, PathBuf};

use git2::{
    Delta, DiffOptions, ErrorCode, FileMode, Index, ObjectType, Odb, Oid, Repository, Tree,
    TreeWalkMode, TreeWalkResult,
};
use runner_core::file_service::{CapturedDiff, CapturedPatch};
use runner_core::protocol::files::reads::FileDiff;
use runner_core::protocol::limits::MAX_FILE_CONTENT_BYTES;

use crate::error::{Error, Result, check_size};
use crate::paths::{RootPath, read_limited, valid_relative};

use super::patch;
use super::work_tree::{WorkingEntry, working_entry};
use super::{Git, detect_renames, git_path, index_entry};

const LIMIT: u64 = MAX_FILE_CONTENT_BYTES as u64;

#[derive(PartialEq)]
struct Version {
    bytes: Vec<u8>,
    mode: u32,
    gitlink: Option<Oid>,
}

impl Git {
    pub(crate) fn diff(
        &self,
        root: &RootPath,
        request: &FileDiff,
        base: Option<&str>,
    ) -> Result<CapturedDiff> {
        let entry = resolve_git_entry(root, &request.path)?;
        let path = entry
            .strip_prefix(root.path())
            .ok()
            .and_then(Path::to_str)
            .ok_or(Error::Unavailable)?;
        let (base_branch, base) = self.base(request.base_branch.as_deref(), base)?;
        let mut old = match &base {
            Some(base) => self.old_version(base, path)?,
            None => None,
        };
        let new = capture_version(root, &entry)?;
        if old.is_none() && new.is_none() {
            return Err(Error::Missing);
        }
        let patch = if old == new {
            CapturedPatch::default()
        } else {
            self.render_patch(root, base.as_ref(), path, &mut old, new.as_ref())?
        };
        Ok(CapturedDiff {
            path: request.path.clone(),
            base_branch,
            patch,
            old: old.map(|version| version.bytes),
            new: new.map(|version| version.bytes),
        })
    }

    fn old_version(&self, base: &Tree<'_>, path: &str) -> Result<Option<Version>> {
        let entry = match base.get_path(Path::new(path)) {
            Ok(entry) => entry,
            Err(error) if error.code() == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match entry.kind() {
            Some(ObjectType::Tree) => return Ok(None),
            Some(ObjectType::Commit) => return Ok(Some(Version::gitlink(entry.id()))),
            _ => {}
        }
        let (size, kind) = self.repo.odb()?.read_header(entry.id())?;
        if kind != ObjectType::Blob {
            return Err(Error::Unavailable);
        }
        check_size(size as u64, LIMIT)?;
        Ok(Some(Version {
            bytes: self.repo.find_blob(entry.id())?.content().to_vec(),
            mode: entry.filemode() as u32,
            gitlink: None,
        }))
    }

    fn render_patch(
        &self,
        root: &RootPath,
        base: Option<&Tree<'_>>,
        path: &str,
        old: &mut Option<Version>,
        new: Option<&Version>,
    ) -> Result<CapturedPatch> {
        let odb = Odb::new()?;
        odb.add_new_mempack_backend(10)?;
        let candidates = if let (Some(base), None, Some(_)) = (base, old.as_ref(), new) {
            let candidates = deleted_entries(root, base)?;
            if !candidates.is_empty() {
                let objects = self.repo.commondir().join("objects");
                odb.add_disk_alternate(objects.to_str().ok_or(Error::Unavailable)?)?;
                Some(candidates)
            } else {
                None
            }
        } else {
            None
        };
        let private = Repository::from_odb(odb)?;
        let after = snapshot(&private, path, new)?;
        let source = match candidates {
            Some(mut candidates) => rename_source(&private, &mut candidates, &after)?,
            None => None,
        };
        if let (Some(source), Some(base)) = (&source, base) {
            *old = self.old_version(base, source)?;
        }
        let before = snapshot(&private, source.as_deref().unwrap_or(path), old.as_ref())?;
        let mut options = DiffOptions::new();
        options.include_typechange(true).max_size(0);
        let mut diff =
            private.diff_tree_to_tree(Some(&before), Some(&after), Some(&mut options))?;
        detect_renames(&mut diff)?;
        patch::capture(
            &diff,
            old.as_ref().map(|version| version.bytes.as_slice()),
            new.map(|version| version.bytes.as_slice()),
        )
    }
}

impl Version {
    fn gitlink(id: Oid) -> Self {
        Self {
            bytes: format!("Subproject commit {id}\n").into_bytes(),
            mode: u32::from(FileMode::Commit),
            gitlink: Some(id),
        }
    }
}

fn resolve_git_entry(root: &RootPath, path: &str) -> Result<PathBuf> {
    if !valid_relative(path) {
        return Err(Error::Unavailable);
    }
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let directory = if parent.is_empty() {
        root.path().to_owned()
    } else {
        root.resolve(parent)?.path
    };
    Ok(directory.join(name))
}

fn capture_version(root: &RootPath, path: &Path) -> Result<Option<Version>> {
    let (bytes, mode) = match working_entry(root, path)? {
        None => return Ok(None),
        Some(WorkingEntry::Link) => (root.read_link(path)?.into_encoded_bytes(), FileMode::Link),
        Some(WorkingEntry::Directory) => {
            let nested = RootPath::open(path)?;
            if nested.path() != path {
                return Err(Error::Unavailable);
            }
            let Some(git) = Git::open(&nested)? else {
                return Ok(None);
            };
            let id = git.repo.head()?.peel_to_commit()?.id();
            return Ok(Some(Version::gitlink(id)));
        }
        Some(WorkingEntry::File(file, mode)) => (read_limited(file, LIMIT)?, mode),
    };
    check_size(bytes.len() as u64, LIMIT)?;
    Ok(Some(Version {
        bytes,
        mode: u32::from(mode),
        gitlink: None,
    }))
}

fn deleted_entries(root: &RootPath, base: &Tree<'_>) -> Result<Index> {
    let mut deleted = Index::new()?;
    let mut failure = None;
    let walked = base.walk(TreeWalkMode::PreOrder, |prefix, entry| {
        let Ok(name) = entry.name() else {
            return TreeWalkResult::Skip;
        };
        let path = format!("{prefix}{name}");
        if git_path(path.as_bytes()).is_none() {
            return TreeWalkResult::Skip;
        }
        if entry.kind() != Some(ObjectType::Tree)
            && root.resolve(&path).is_ok_and(|resolved| !resolved.exists)
            && let Err(error) =
                deleted.add(&index_entry(&path, entry.filemode() as u32, entry.id()))
        {
            failure = Some(error);
            return TreeWalkResult::Abort;
        }
        TreeWalkResult::Ok
    });
    if let Some(error) = failure {
        return Err(error.into());
    }
    walked?;
    Ok(deleted)
}

fn rename_source(
    private: &Repository,
    deleted: &mut Index,
    after: &Tree<'_>,
) -> Result<Option<String>> {
    let before = private.find_tree(deleted.write_tree_to(private)?)?;
    let mut diff = private.diff_tree_to_tree(Some(&before), Some(after), None)?;
    detect_renames(&mut diff)?;
    Ok(diff
        .deltas()
        .find(|delta| delta.status() == Delta::Renamed)
        .and_then(|delta| delta.old_file().path_bytes().and_then(git_path))
        .map(str::to_owned))
}

fn snapshot<'a>(
    private: &'a Repository,
    path: &str,
    version: Option<&Version>,
) -> Result<Tree<'a>> {
    let mut index = Index::new()?;
    if let Some(version) = version {
        let id = match version.gitlink {
            Some(id) => id,
            None => private.blob(&version.bytes)?,
        };
        index.add(&index_entry(path, version.mode, id))?;
    }
    Ok(private.find_tree(index.write_tree_to(private)?)?)
}
