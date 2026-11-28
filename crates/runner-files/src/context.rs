//! Prepare the optional context directory and preserve local Git excludes.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rustix::fs::{FlockOperation, OFlags, flock};

use crate::error::{Error, Result};
use crate::git::Git;
use crate::paths::RootPath;
use crate::tree::CONTEXT;

pub(crate) fn prepare(path: &Path) -> Result<()> {
    let root = RootPath::open(path)?;
    let context = root.path().join(CONTEXT);
    let dirs = directory(&context).and_then(|()| directory(&context.join("attachments")));
    let exclude = add_git_exclude(&root);
    dirs.and(exclude)
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if path.symlink_metadata()?.is_dir() {
                Ok(())
            } else {
                Err(Error::Unavailable)
            }
        }
        Err(error) => Err(error.into()),
    }
}

fn add_git_exclude(root: &RootPath) -> Result<()> {
    let Some(git) = Git::open(root)? else {
        return Ok(());
    };
    let info = git.repo.commondir().join("info");
    directory(&info)?;
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(info.join("exclude"))?;
    if !file.metadata()?.is_file() {
        return Err(Error::Unavailable);
    }
    flock(&file, FlockOperation::LockExclusive)?;
    append_exclude(&mut file)
}

fn append_exclude(file: &mut File) -> Result<()> {
    let mut existing = Vec::new();
    file.read_to_end(&mut existing)?;
    if existing
        .split(|byte| *byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == b"/.context/")
    {
        return Ok(());
    }
    let rule: &[u8] = if existing.is_empty() || existing.ends_with(b"\n") {
        b"/.context/\n"
    } else {
        b"\n/.context/\n"
    };
    file.write_all(rule)?;
    Ok(())
}
