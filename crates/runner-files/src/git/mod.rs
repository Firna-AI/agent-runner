//! Read-only inspection of Git work trees and private turn trees.

mod changes;
mod checkpoint;
mod diff;
mod patch;
mod work_tree;

use std::path::Path;

use git2::{
    Diff, DiffFindOptions, DiffOptions, ErrorCode, IndexEntry, IndexTime, Oid, Repository,
    RepositoryOpenFlags, Tree,
};

use crate::error::{Error, Result};
use crate::paths::{RootPath, valid_relative};

pub(crate) use changes::{WorkingPaths, select_changes};
pub(crate) use checkpoint::Checkpoints;

pub(crate) struct Git {
    pub(crate) repo: Repository,
}

impl Git {
    pub(crate) fn open(root: &RootPath) -> Result<Option<Self>> {
        let repo = match Repository::open_ext(
            root.path(),
            RepositoryOpenFlags::NO_SEARCH,
            [] as [&Path; 0],
        ) {
            Ok(repo) => repo,
            Err(error)
                if error.code() == ErrorCode::NotFound
                    && matches!(root.path().join(".git").symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        match repo.workdir() {
            Some(path) if path.canonicalize()? == root.path() => Ok(Some(Self { repo })),
            _ => Ok(None),
        }
    }

    fn base(
        &self,
        requested: Option<&str>,
        configured: Option<&str>,
    ) -> Result<(Option<String>, Option<Tree<'_>>)> {
        let head = match self.repo.head() {
            Ok(head) => head,
            Err(error) if error.code() == ErrorCode::UnbornBranch => return Ok((None, None)),
            Err(error) => return Err(error.into()),
        };
        let setting = head
            .shorthand()
            .ok()
            .filter(|_| head.is_branch())
            .map(|name| format!("branch.{name}.gh-merge-base"));
        let config = self.repo.config()?.snapshot()?;
        let branch = requested.or_else(|| {
            setting
                .as_deref()
                .and_then(|key| config.get_str(key).ok())
                .filter(|value| !value.is_empty())
                .or(configured)
        });
        let commit = head.peel_to_commit()?;
        let Some(branch) = branch else {
            return Ok((None, Some(commit.tree()?)));
        };
        let base = match self
            .repo
            .find_reference(&format!("refs/remotes/origin/{branch}"))
        {
            Ok(reference) => reference.peel_to_commit()?,
            Err(error) if error.code() == ErrorCode::NotFound => {
                self.repo.revparse_single(branch)?.peel_to_commit()?
            }
            Err(error) => return Err(error.into()),
        };
        let merge_base = self.repo.merge_base(commit.id(), base.id())?;
        Ok((
            Some(branch.to_owned()),
            Some(self.repo.find_commit(merge_base)?.tree()?),
        ))
    }

    fn comparison(&self, tree: Option<&Tree<'_>>) -> Result<Diff<'_>> {
        let mut options = DiffOptions::new();
        options
            .include_typechange(true)
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .show_untracked_content(true)
            .max_size(0);
        let mut diff = self
            .repo
            .diff_tree_to_workdir_with_index(tree, Some(&mut options))?;
        detect_renames(&mut diff)?;
        Ok(diff)
    }
}

fn index_entry(path: &str, mode: u32, id: Oid) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

fn detect_renames(diff: &mut Diff<'_>) -> Result<()> {
    diff.find_similar(Some(
        DiffFindOptions::new().renames(true).for_untracked(true),
    ))?;
    Ok(())
}

fn git_path(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|path| valid_relative(path))
}

fn require_git(root: &RootPath) -> Result<Git> {
    Git::open(root)?.ok_or(Error::Unavailable)
}
