//! Assemble complete releases before publishing them to staging or installation.

use std::fs::{File, Permissions};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use semver::Version;
use tempfile::TempDir;

use crate::Error;
use crate::files::{Directory, copy_part, executable};
use crate::install::MANIFEST_FILE;
use crate::manifest::Part;

pub(super) struct Assembly {
    temp: TempDir,
    parent: Directory,
    pub(super) directory: Directory,
}

impl Assembly {
    pub(super) fn new(parent: &Path) -> Result<Self, Error> {
        let parent_dir = Directory::open(parent)?;
        let temp = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(parent)
            .or(Err(Error::Store))?;
        let name = temp
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::Store)?;
        let directory = parent_dir.child(name)?.ok_or(Error::Store)?;
        directory.check_owned()?;
        Ok(Self {
            temp,
            parent: parent_dir,
            directory,
        })
    }

    pub(super) fn finish(self, version: &Version, manifest: &[u8]) -> Result<(), Error> {
        let mut file = self.directory.create(MANIFEST_FILE)?;
        file.write_all(manifest).or(Err(Error::Store))?;
        readable(&file)?;
        self.directory.publish_permissions()?;
        let name = self
            .temp
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::Store)?;
        self.parent.publish(name, &version.to_string())
    }
}

pub(super) fn reuse(directory: &Directory, part: &Part, target: &mut File) -> Result<bool, Error> {
    let Some(source) = directory.file(part.name.file())? else {
        return Ok(false);
    };
    match copy_part(source, target, part) {
        Ok(()) => Ok(true),
        Err(Error::Part) => {
            target.set_len(0).or(Err(Error::Store))?;
            target.seek(SeekFrom::Start(0)).or(Err(Error::Store))?;
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn copy_verified(
    source: &Directory,
    target: &Directory,
    part: &Part,
) -> Result<(), Error> {
    let name = part.name.file();
    let source = source.file(name).or(Err(Error::Part))?.ok_or(Error::Part)?;
    let mut file = target.create(name)?;
    copy_part(source, &mut file, part)?;
    executable(&file)
}

pub(super) fn readable(file: &File) -> Result<(), Error> {
    file.set_permissions(Permissions::from_mode(0o644))
        .or(Err(Error::Store))?;
    file.sync_all().or(Err(Error::Store))
}
