//! Capture confined versions and render a patch from private Git objects.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use git2::{
    Delta, Diff, DiffFormat, DiffOptions, ErrorCode, FileMode, Index, ObjectType, Odb, Oid,
    Repository, Tree, TreeWalkMode, TreeWalkResult,
};
use runner_core::protocol::files::reads::{DiffContent, FileDiff};
use runner_core::protocol::limits::MAX_FILE_CONTENT_BYTES;
use rustix::fs::FileType;

use crate::error::{Error, Result, check_size};
use crate::paths::{RootPath, read_limited, text, valid_relative};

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
    ) -> Result<DiffContent> {
        let entry = resolve_git_entry(root, &request.path)?;
        let path = entry
            .strip_prefix(root.path())
            .ok()
            .and_then(Path::to_str)
            .ok_or(Error::Unavailable)?;
        let (base_branch, base) = self.base(request.base_branch.as_deref(), base)?;
        let mut old = self.old_version(&base, path)?;
        let new = capture_version(root, &entry)?;
        if old.is_none() && new.is_none() {
            return Err(Error::Missing);
        }
        let patch = if old == new {
            String::new()
        } else {
            self.render_patch(root, &base, path, &mut old, new.as_ref())?
        };
        let old_text = old.as_ref().and_then(|version| text(&version.bytes));
        let new_text = new.as_ref().and_then(|version| text(&version.bytes));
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

    fn old_version(&self, base: &Tree<'_>, path: &str) -> Result<Option<Version>> {
        let entry = match base.get_path(Path::new(path)) {
            Ok(entry) => entry,
            Err(error) if error.code() == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if entry.kind() == Some(ObjectType::Commit) {
            return Ok(Some(Version::gitlink(entry.id())));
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
        base: &Tree<'_>,
        path: &str,
        old: &mut Option<Version>,
        new: Option<&Version>,
    ) -> Result<String> {
        let odb = Odb::new()?;
        odb.add_new_mempack_backend(10)?;
        let candidates = if old.is_none() && new.is_some() {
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
        if let Some(source) = &source {
            *old = self.old_version(base, source)?;
        }
        let before = snapshot(&private, source.as_deref().unwrap_or(path), old.as_ref())?;
        let mut options = DiffOptions::new();
        options.include_typechange(true).max_size(0);
        let mut diff =
            private.diff_tree_to_tree(Some(&before), Some(&after), Some(&mut options))?;
        detect_renames(&mut diff)?;
        patch_text(&diff)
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
    let kind = match root.entry_type(path) {
        Ok(kind) => kind,
        Err(Error::Missing) => return Ok(None),
        Err(error) => return Err(error),
    };
    let (bytes, mode) = match kind {
        FileType::Symlink => (root.read_link(path)?.into_encoded_bytes(), FileMode::Link),
        FileType::Directory => {
            let nested = RootPath::open(path)?;
            if nested.path() != path {
                return Err(Error::Unavailable);
            }
            let git = Git::open(&nested)?.ok_or(Error::Unavailable)?;
            let id = git.repo.head()?.peel_to_commit()?.id();
            return Ok(Some(Version::gitlink(id)));
        }
        FileType::RegularFile => {
            let file = root.regular_file(path)?;
            let mode = if file.metadata()?.permissions().mode() & 0o100 != 0 {
                FileMode::BlobExecutable
            } else {
                FileMode::Blob
            };
            (read_limited(file, LIMIT)?, mode)
        }
        _ => return Err(Error::Unavailable),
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

fn patch_text(diff: &Diff<'_>) -> Result<String> {
    let mut bytes = Vec::new();
    let result = diff.print(DiffFormat::Patch, |_, _, line| {
        if matches!(line.origin(), ' ' | '+' | '-') {
            bytes.push(line.origin() as u8);
        }
        let remaining = LIMIT as usize + 1 - bytes.len();
        bytes.extend_from_slice(&line.content()[..line.content().len().min(remaining)]);
        bytes.len() <= LIMIT as usize
    });
    check_size(bytes.len() as u64, LIMIT)?;
    result?;
    let patch = String::from_utf8_lossy(&bytes).into_owned();
    check_size(patch.len() as u64, LIMIT)?;
    Ok(patch)
}
