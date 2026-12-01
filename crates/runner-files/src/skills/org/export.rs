//! Copy only skill folders and produce independent, sanitized agent views.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use runner_core::protocol::limits::MAX_SKILL_CONTENT_BYTES;
use runner_core::protocol::turns::Agent;
use rustix::fs::FileType;
use tempfile::tempdir;

use crate::error::{Error, Result};
use crate::paths::{RootPath, read_directory};

use super::super::local::{Entry, local_entry, read_skill, valid_name};
use super::super::metadata::FrontMatter;
use super::Snapshot;

const SKILL: &str = "SKILL.md";

pub(super) fn snapshot(checkout: &Path, trusted: bool) -> Result<Snapshot> {
    let checkout = RootPath::open(checkout)?;
    let folders = candidates(checkout.path())?;
    let private = tempdir()?;
    let directory = private.path().canonicalize()?;
    let claude = export(
        checkout.path(),
        &folders,
        &directory.join("claude"),
        Agent::Claude,
        trusted,
    )?;
    let codex = export(
        checkout.path(),
        &folders,
        &directory.join("codex"),
        Agent::Codex,
        false,
    )?;
    Ok(Snapshot {
        _directory: private,
        claude,
        codex,
    })
}

fn candidates(root: &Path) -> Result<Vec<PathBuf>> {
    if root.join(SKILL).symlink_metadata().is_ok() {
        return Ok(vec![PathBuf::new()]);
    }
    let skills = root.join("skills");
    let nested = skills
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir());
    let mut pending = if nested {
        vec![PathBuf::from("skills")]
    } else {
        subfolders(root, Path::new(""))?
    };
    let mut found = Vec::new();
    while let Some(path) = pending.pop() {
        if root.join(&path).join(SKILL).symlink_metadata().is_ok() {
            found.push(path.clone());
        }
        if nested {
            pending.extend(subfolders(root, &path)?);
        }
    }
    found.sort();
    Ok(found)
}

fn subfolders(root: &Path, path: &Path) -> Result<Vec<PathBuf>> {
    Ok(read_directory(&root.join(path))?
        .into_iter()
        .filter(|(name, kind)| !excluded(name) && *kind == FileType::Directory)
        .map(|(name, _)| path.join(name))
        .collect())
}

fn export(
    root: &Path,
    folders: &[PathBuf],
    out: &Path,
    agent: Agent,
    trusted: bool,
) -> Result<Vec<Entry>> {
    fs::create_dir(out)?;
    let mut processed = BTreeSet::new();
    let mut pending = folders.to_vec();
    let mut links = Vec::new();
    while let Some(relative) = pending.pop() {
        if !processed.insert(relative.clone()) {
            continue;
        }
        let target = out.join(&relative);
        fs::create_dir_all(&target)?;
        for (name, kind) in read_directory(&root.join(&relative))? {
            if excluded(&name) {
                continue;
            }
            let child = relative.join(&name);
            let source = root.join(&child);
            let target = out.join(&child);
            if name
                .as_encoded_bytes()
                .eq_ignore_ascii_case(SKILL.as_bytes())
            {
                if let Ok(safe) = safe_text(root, &source, trusted) {
                    fs::write(target, safe)?;
                }
            } else {
                match kind {
                    FileType::Directory => pending.push(child),
                    FileType::RegularFile => {
                        fs::copy(source, target)?;
                    }
                    FileType::Symlink => links.push(child),
                    _ => {}
                }
            }
        }
    }
    for relative in links {
        let Ok(canonical) = root.join(&relative).canonicalize() else {
            continue;
        };
        let Ok(target) = canonical.strip_prefix(root) else {
            continue;
        };
        let target = out.join(target);
        if target.exists() {
            symlink(target, out.join(relative))?;
        }
    }
    Ok(folders
        .iter()
        .filter_map(|relative| local_entry(out, out.join(relative).join(SKILL), agent).ok())
        .collect())
}

fn safe_text(root: &Path, source: &Path, trusted: bool) -> Result<String> {
    let text = read_skill(root, source, MAX_SKILL_CONTENT_BYTES as u64)?;
    let front = FrontMatter::parse(&text);
    let folder = source
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .ok_or(Error::Unavailable)?;
    let description = front.describe(folder, true);
    if !valid_name(&description.name) {
        return Err(Error::Unavailable);
    }
    let metadata = serde_yaml_ng::to_string(&description).or(Err(Error::Unavailable))?;
    let body = if trusted {
        front.body.to_owned()
    } else {
        inert(front.body)
    };
    Ok(format!("---\n{metadata}---\n{body}"))
}

fn inert(body: &str) -> String {
    let body = body.replace("```!", "``` !");
    let mut safe = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        safe.push(ch);
        if ch == '!' && matches!(chars.peek(), Some('`' | '$')) {
            safe.push(' ');
        }
    }
    safe
}

fn excluded(name: &OsStr) -> bool {
    name.to_str().is_none_or(|name| {
        let name = name.to_ascii_lowercase();
        name.starts_with(".git")
            || matches!(
                name.as_str(),
                ".agents"
                    | ".claude"
                    | ".codex"
                    | ".mcp.json"
                    | ".mcp"
                    | "mcp"
                    | "mcp.json"
                    | "agents"
                    | "commands"
                    | "hooks"
                    | "rules"
                    | "settings"
                    | "settings.json"
                    | "settings.local.json"
                    | "agents.md"
                    | "claude.md"
                    | "config.toml"
                    | "hooks.json"
            )
    })
}
