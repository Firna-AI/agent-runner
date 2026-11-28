//! List bounded workspace skills and open their text through the root boundary.

use std::fs;
use std::path::{Path, PathBuf};

use runner_core::protocol::limits::{MAX_SKILL_CONTENT_BYTES, MAX_SKILL_NAME_CHARS};
use runner_core::protocol::optional_reports::Skill;
use runner_core::protocol::turns::Agent;
use rustix::fs::FileType;

use crate::error::{Error, Result};
use crate::paths::{RootPath, git_name, read_directory, read_limited, text};
use crate::watch::SkillPaths;

use super::metadata::FrontMatter;

const SKILL_FILE: &str = "SKILL.md";
const LIMIT: u64 = MAX_SKILL_CONTENT_BYTES as u64;

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) skill: Skill,
    pub(super) path: PathBuf,
    scope: PathBuf,
}

impl Entry {
    pub(super) fn new(scope: &Path, path: PathBuf, skill: Skill) -> Result<Self> {
        if !valid_name(&skill.name) || path.file_name().is_none_or(|name| name != SKILL_FILE) {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            skill,
            path,
            scope: scope.to_owned(),
        })
    }

    pub(super) fn read(&self, limit: u64) -> Result<String> {
        read_skill(&self.scope, &self.path, limit)
    }
}

#[derive(Default)]
pub(super) struct LocalSkills {
    pub(super) entries: Vec<Entry>,
    pub(super) paths: SkillPaths,
}

pub(super) fn local(root: &Path, agent: Agent) -> LocalSkills {
    let Ok(root) = RootPath::open(root) else {
        return LocalSkills::default();
    };
    let locations: &[(&str, usize)] = match agent {
        Agent::Claude => &[(".claude/skills", 1)],
        Agent::Codex => &[(".agents/skills", 6), (".codex/skills", 6)],
    };
    let mut scan = LocalSkills::default();
    for (folder, depth) in locations {
        let mut pending = vec![(root.path().join(folder), 0)];
        while let Some((folder, level)) = pending.pop() {
            let Some(physical) = discovery_path(&root, &folder, &mut scan.paths) else {
                continue;
            };
            if agent == Agent::Codex || level == 1 {
                let file = folder.join(SKILL_FILE);
                discovery_path(&root, &file, &mut scan.paths);
                if let Ok(entry) = local_entry(root.path(), file, agent) {
                    scan.entries.push(entry);
                }
            }
            if level < *depth
                && let Ok(children) = read_directory(&physical)
            {
                pending.extend(children.into_iter().filter_map(|(name, kind)| {
                    (matches!(kind, FileType::Directory | FileType::Symlink) && !git_name(&name))
                        .then(|| (folder.join(name), level + 1))
                }));
            }
        }
    }
    scan.entries
        .sort_by(|left, right| left.path.cmp(&right.path));
    scan
}

fn discovery_path(
    root: &RootPath,
    original: &Path,
    dependencies: &mut SkillPaths,
) -> Option<PathBuf> {
    let relative = original.strip_prefix(root.path()).ok()?.to_str()?;
    match root.resolve(relative) {
        Ok(resolved) => {
            if resolved.path != original {
                let linked = resolved.path.strip_prefix(root.path()).ok()?.to_str()?;
                dependencies.linked.insert(linked.to_owned());
            }
            Some(resolved.path)
        }
        Err(_) => {
            dependencies.unresolved |= original
                .ancestors()
                .take_while(|path| *path != root.path())
                .any(|path| {
                    path.symlink_metadata()
                        .is_ok_and(|metadata| metadata.is_symlink())
                });
            None
        }
    }
}

pub(super) fn local_entry(root: &Path, path: PathBuf, agent: Agent) -> Result<Entry> {
    let source = read_skill(root, &path, LIMIT)?;
    let folder = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|part| part.to_str())
        .ok_or(Error::Unavailable)?;
    let description = FrontMatter::parse(&source).describe(folder, agent == Agent::Claude);
    if (agent == Agent::Claude && description.user_invocable == Some(false))
        || (agent == Agent::Codex && description.description.is_empty())
    {
        return Err(Error::Unavailable);
    }
    let skill = Skill {
        name: description.name,
        description: description.description,
        manual_only: (agent == Agent::Claude && description.disable_model_invocation == Some(true))
            .then_some(true),
    };
    Entry::new(root, path, skill)
}

pub(super) fn read_skill(scope: &Path, path: &Path, limit: u64) -> Result<String> {
    let root = RootPath::open(scope)?;
    let original = path
        .strip_prefix(scope)
        .or(Err(Error::Unavailable))?
        .to_str()
        .ok_or(Error::Unavailable)?;
    let resolved = root.resolve(original)?;
    if !resolved.exists {
        return Err(Error::Missing);
    }
    let bytes = read_limited(root.regular_file(&resolved.path)?, limit.min(LIMIT))?;
    text(&bytes).map(str::to_owned).ok_or(Error::Unavailable)
}

pub(super) fn provider_entry(root: &Path, path: PathBuf, skill: Skill) -> Result<Entry> {
    if !path.is_absolute() {
        return Err(Error::Unavailable);
    }
    let root = fs::canonicalize(root)?;
    let scope = if path.starts_with(&root) {
        root
    } else {
        if !path.components().all(|part| !git_name(part.as_os_str())) {
            return Err(Error::Unavailable);
        }
        let canonical = path.canonicalize()?;
        if canonical != path || canonical.file_name().is_none_or(|name| name != SKILL_FILE) {
            return Err(Error::Unavailable);
        }
        canonical.parent().ok_or(Error::Unavailable)?.to_owned()
    };
    let entry = Entry::new(&scope, path, skill)?;
    entry.read(LIMIT)?;
    Ok(entry)
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_SKILL_NAME_CHARS
        && !name.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}
