//! Publish a checked file and its metadata together by renaming a private directory.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, PathBuf};

use runner_core::protocol::ids::AttachmentId;
use runner_core::protocol::limits::MAX_COMMAND_BYTES;
use rustix::fs::{AtFlags, Mode, OFlags, mkdirat, open, openat, renameat, statat, unlinkat};
use rustix::io::Errno;
use uuid::Uuid;

use crate::error::{Error, Result};

use super::{METADATA_NAME, Metadata, safe_name};

const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const READ_FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const CREATE_FILE: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) struct Directory {
    path: PathBuf,
    fd: OwnedFd,
}

impl Directory {
    pub(super) fn create(path: PathBuf) -> Result<Self> {
        let mut parts = path.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(Error::Unavailable);
        }
        let mut fd = open("/", DIRECTORY, Mode::empty())?;
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(Error::Unavailable);
            };
            fd = match openat(&fd, name, DIRECTORY, Mode::empty()) {
                Ok(directory) => directory,
                Err(Errno::NOENT) => {
                    match mkdirat(&fd, name, Mode::RWXU) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(error) => return Err(error.into()),
                    }
                    openat(&fd, name, DIRECTORY, Mode::empty())?
                }
                Err(error) => return Err(error.into()),
            };
        }
        Ok(Self { path, fd })
    }

    pub(super) fn has_attachment(&self, id: &AttachmentId) -> Result<bool> {
        match statat(&self.fd, id.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => self.open_attachment(id).map(|_| true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn open_attachment(&self, id: &AttachmentId) -> Result<(PathBuf, Metadata)> {
        let dir = openat(&self.fd, id.as_str(), DIRECTORY, Mode::empty())?;
        let metadata = File::from(openat(&dir, METADATA_NAME, READ_FILE, Mode::empty())?);
        if !metadata.metadata()?.is_file() {
            return Err(Error::Unavailable);
        }
        let mut bytes = Vec::new();
        metadata
            .take(MAX_COMMAND_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_COMMAND_BYTES {
            return Err(Error::Unavailable);
        }
        let metadata: Metadata = serde_json::from_slice(&bytes).or(Err(Error::Unavailable))?;
        let name = safe_name(&metadata.name);
        let file = File::from(openat(&dir, name.as_str(), READ_FILE, Mode::empty())?).metadata()?;
        if !file.is_file() || file.len() != metadata.size_bytes.get() {
            return Err(Error::Missing);
        }
        Ok((self.path.join(id.as_str()).join(name), metadata))
    }
}

pub(super) struct StagedFile {
    directory: Directory,
    staging: OwnedFd,
    name: String,
    filename: String,
    file: File,
    published: bool,
}

impl StagedFile {
    pub(super) fn create(directory: Directory, filename: String) -> Result<Self> {
        let name = format!(".incoming-{}", Uuid::new_v4());
        mkdirat(&directory.fd, name.as_str(), Mode::RWXU)?;
        let result = (|| {
            let staging = openat(&directory.fd, name.as_str(), DIRECTORY, Mode::empty())?;
            let file = File::from(openat(
                &staging,
                filename.as_str(),
                CREATE_FILE,
                Mode::RUSR | Mode::WUSR,
            )?);
            Ok((staging, file))
        })();
        let (staging, file) = match result {
            Ok(files) => files,
            Err(error) => {
                let _ = unlinkat(&directory.fd, name.as_str(), AtFlags::REMOVEDIR);
                return Err(error);
            }
        };
        Ok(Self {
            directory,
            staging,
            name,
            filename,
            file,
            published: false,
        })
    }

    pub(super) fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.file.write_all(bytes)?;
        Ok(())
    }

    pub(super) fn publish(&mut self, id: &AttachmentId, metadata: &Metadata) -> Result<()> {
        let file = File::from(openat(
            &self.staging,
            METADATA_NAME,
            CREATE_FILE,
            Mode::RUSR | Mode::WUSR,
        )?);
        serde_json::to_writer(&file, metadata).or(Err(Error::Unavailable))?;
        self.file.sync_all()?;
        file.sync_all()?;
        renameat(
            &self.directory.fd,
            self.name.as_str(),
            &self.directory.fd,
            id.as_str(),
        )?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = unlinkat(&self.staging, self.filename.as_str(), AtFlags::empty());
            let _ = unlinkat(&self.staging, METADATA_NAME, AtFlags::empty());
            let _ = unlinkat(&self.directory.fd, self.name.as_str(), AtFlags::REMOVEDIR);
        }
    }
}
