//! Capture real file content in private Git trees for turn comparisons.

use std::fs;
use std::io;
use std::path::Path;

use git2::{FileMode, Index, IndexEntry, Oid, Repository};
use runner_core::protocol::files::reports::{ChangeKind, TurnChangedFile};
use runner_core::protocol::ids::RootId;
use runner_core::protocol::wire::Count;
use runner_core::{FileCheckpoint, RootSettings, ServiceError, TurnFiles, async_trait};
use tempfile::{TempDir, tempdir};

use crate::error::{Error, Result};
use crate::paths::RootPath;
use crate::tree::is_context;

use super::changes::{WorkingPaths, changed_file};
use super::work_tree::{WorkingEntry, working_entry};
use super::{Git, detect_renames, index_entry, require_git};

const GITLINK: u32 = 0o160000;

pub(crate) struct Checkpoints(Vec<Baseline>);

struct Baseline {
    root: RootSettings,
    context: bool,
    private: TempDir,
    before: Oid,
}

impl Checkpoints {
    pub(crate) fn new(roots: &[RootSettings], context: Option<&RootId>) -> Result<Option<Self>> {
        let mut baselines = Vec::new();
        for setting in roots {
            let root = RootPath::open(&setting.path)?;
            let Some(git) = Git::open(&root)? else {
                continue;
            };
            let private = tempdir()?;
            let repo = Repository::init_bare(private.path())?;
            let context = context == Some(&setting.id);
            let before = capture(&git, &root, &repo, &git.working_paths()?, context)?;
            baselines.push(Baseline {
                root: setting.clone(),
                private,
                before,
                context,
            });
        }
        Ok((!baselines.is_empty()).then_some(Self(baselines)))
    }

    fn collect(self) -> Result<TurnFiles> {
        let mut files = Vec::new();
        for baseline in self.0 {
            files.extend(baseline.changes()?);
        }
        Ok(TurnFiles {
            files,
            omitted_file_count: Count::ZERO,
        })
    }
}

#[async_trait]
impl FileCheckpoint for Checkpoints {
    async fn changes(self: Box<Self>) -> std::result::Result<TurnFiles, ServiceError> {
        tokio::task::spawn_blocking(move || self.collect())
            .await
            .or(Err(ServiceError))?
            .or(Err(ServiceError))
    }
}

impl Baseline {
    fn changes(&self) -> Result<Vec<TurnChangedFile>> {
        let root = RootPath::open(&self.root.path)?;
        let git = require_git(&root)?;
        let paths = git.working_paths()?;
        let private = Repository::open_bare(self.private.path())?;
        let before = private.find_tree(self.before)?;
        let after = private.find_tree(capture(&git, &root, &private, &paths, self.context)?)?;
        let mut diff = private.diff_tree_to_tree(Some(&before), Some(&after), None)?;
        detect_renames(&mut diff)?;
        let mut files = Vec::new();
        for (index, delta) in diff.deltas().enumerate() {
            if let Some(mut file) = changed_file(&diff, index, &delta)? {
                if file.change == ChangeKind::Added && !paths.tracked.contains_key(&file.path) {
                    file.change = ChangeKind::Untracked;
                }
                files.push(TurnChangedFile {
                    root_id: self.root.id.clone(),
                    file,
                });
            }
        }
        files.sort_by(|left, right| left.file.path.cmp(&right.file.path));
        Ok(files)
    }
}

fn capture(
    git: &Git,
    root: &RootPath,
    private: &Repository,
    paths: &WorkingPaths,
    context: bool,
) -> Result<Oid> {
    let mut index = Index::new()?;
    for (path, mode) in &paths.tracked {
        if let Some(entry) = checkpoint_entry(git, root, private, path, *mode)? {
            index.add(&entry)?;
        }
    }
    for path in &paths.untracked {
        if paths.tracked.contains_key(path) || (context && is_context(path)) {
            continue;
        }
        if let Some(entry) = checkpoint_entry(git, root, private, path, 0)? {
            index.add(&entry)?;
        }
    }
    Ok(index.write_tree_to(private)?)
}

fn checkpoint_entry(
    git: &Git,
    root: &RootPath,
    private: &Repository,
    relative: &str,
    git_mode: u32,
) -> Result<Option<IndexEntry>> {
    let path = root.path().join(relative);
    let (mode, id) = match working_entry(root, &path)? {
        Some(WorkingEntry::Link) => {
            let link = fs::read_link(&path)?;
            (
                u32::from(FileMode::Link),
                private.blob(link.as_os_str().as_encoded_bytes())?,
            )
        }
        Some(WorkingEntry::File(mut file, mode)) => {
            let mut blob = private.blob_writer(None)?;
            io::copy(&mut file, &mut blob)?;
            (u32::from(mode), blob.commit()?)
        }
        Some(WorkingEntry::Directory) if git_mode == GITLINK => {
            (GITLINK, submodule_id(git, private, relative, &path)?)
        }
        Some(WorkingEntry::Directory) | None => return Ok(None),
    };
    Ok(Some(index_entry(relative, mode, id)))
}

fn submodule_id(git: &Git, private: &Repository, relative: &str, path: &Path) -> Result<Oid> {
    let root = RootPath::open(path)?;
    if let Some(child) = Git::open(&root)? {
        let head = child.repo.head()?.peel_to_commit()?.id();
        let tree = capture(&child, &root, private, &child.working_paths()?, false)?;
        return Ok(private.blob(format!("{head}\n{tree}").as_bytes())?);
    }
    git.repo
        .index()?
        .get_path(Path::new(relative), 0)
        .map(|entry| entry.id)
        .ok_or(Error::Unavailable)
}
