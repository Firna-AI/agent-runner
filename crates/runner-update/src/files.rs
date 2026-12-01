//! Open staged files without following links and verify the bytes that are copied.

use std::fs::{File, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use ring::digest::{Context, SHA256};
use rustix::fs::{self, CWD, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tempfile::NamedTempFile;

use crate::Error;
use crate::manifest::Part;

pub(super) struct Directory(File);

impl Directory {
    pub(super) fn open(path: &Path) -> Result<Self, Error> {
        let fd = fs::openat(
            CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .or(Err(Error::Store))?;
        Ok(Self(File::from(fd)))
    }

    pub(super) fn child(&self, path: &str) -> Result<Option<Self>, Error> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        match fs::openat(&self.0, path, flags, Mode::empty()) {
            Ok(fd) => Ok(Some(Self(File::from(fd)))),
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(None),
            Err(_) => Err(Error::Store),
        }
    }

    pub(super) fn file(&self, path: &str) -> Result<Option<File>, Error> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let fd = match fs::openat(&self.0, path, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::LOOP | Errno::NXIO) => return Ok(None),
            Err(_) => return Err(Error::Store),
        };
        let file = File::from(fd);
        let metadata = file.metadata().or(Err(Error::Store))?;
        Ok(metadata.is_file().then_some(file))
    }

    pub(super) fn create(&self, name: &str) -> Result<File, Error> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let fd = fs::openat(&self.0, name, flags, Mode::RUSR | Mode::WUSR).or(Err(Error::Store))?;
        Ok(File::from(fd))
    }

    pub(super) fn read(&self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Error> {
        let Some(file) = self.file(name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .or(Err(Error::Store))?;
        if bytes.len() > limit {
            return Err(Error::Store);
        }
        Ok(Some(bytes))
    }

    pub(super) fn json<T: DeserializeOwned>(
        &self,
        name: &str,
        limit: usize,
    ) -> Result<Option<T>, Error> {
        self.read(name, limit)?
            .map(|bytes| serde_json::from_slice(&bytes).or(Err(Error::Store)))
            .transpose()
    }

    pub(super) fn check_owned(&self) -> Result<(), Error> {
        let meta = self.0.metadata().or(Err(Error::Store))?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(Error::Store);
        }
        Ok(())
    }

    pub(super) fn publish_permissions(&self) -> Result<(), Error> {
        self.0
            .set_permissions(Permissions::from_mode(0o755))
            .or(Err(Error::Store))?;
        self.sync()
    }

    pub(super) fn sync(&self) -> Result<(), Error> {
        self.0.sync_all().or(Err(Error::Store))
    }

    pub(super) fn publish(&self, source: &str, destination: &str) -> Result<(), Error> {
        match fs::renameat_with(
            &self.0,
            source,
            &self.0,
            destination,
            fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {}
            Err(Errno::EXIST) => {
                fs::renameat_with(
                    &self.0,
                    source,
                    &self.0,
                    destination,
                    fs::RenameFlags::EXCHANGE,
                )
                .or(Err(Error::Store))?;
            }
            Err(_) => return Err(Error::Store),
        }
        self.sync()
    }
}

pub(super) fn write_json(
    directory: &Path,
    name: &str,
    value: &impl Serialize,
) -> Result<(), Error> {
    let mut file = NamedTempFile::new_in(directory).or(Err(Error::Store))?;
    serde_json::to_writer(file.as_file_mut(), value).or(Err(Error::Store))?;
    file.as_file()
        .set_permissions(Permissions::from_mode(0o644))
        .or(Err(Error::Store))?;
    file.as_file().sync_all().or(Err(Error::Store))?;
    file.persist(directory.join(name)).or(Err(Error::Store))?;
    Directory::open(directory)?.sync()
}

pub(super) struct PartDigest<'a> {
    part: &'a Part,
    hash: Context,
    remaining: u64,
}

impl<'a> PartDigest<'a> {
    pub(super) fn new(part: &'a Part) -> Self {
        Self {
            part,
            hash: Context::new(&SHA256),
            remaining: part.size_bytes,
        }
    }

    pub(super) fn add(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len() as u64)
            .ok_or(Error::Part)?;
        self.hash.update(bytes);
        Ok(())
    }

    pub(super) fn finish(self) -> Result<(), Error> {
        if self.remaining != 0 || self.hash.finish().as_ref() != self.part.sha256 {
            return Err(Error::Part);
        }
        Ok(())
    }
}

pub(super) fn copy_part(
    mut source: File,
    target: &mut dyn Write,
    part: &Part,
) -> Result<(), Error> {
    if source.metadata().or(Err(Error::Store))?.len() != part.size_bytes {
        return Err(Error::Part);
    }
    let mut digest = PartDigest::new(part);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let size = source.read(&mut buffer).or(Err(Error::Store))?;
        if size == 0 {
            break;
        }
        let bytes = &buffer[..size];
        digest.add(bytes)?;
        target.write_all(bytes).or(Err(Error::Store))?;
    }
    digest.finish()
}

pub(super) fn executable(file: &File) -> Result<(), Error> {
    file.set_permissions(Permissions::from_mode(0o755))
        .or(Err(Error::Store))?;
    file.sync_all().or(Err(Error::Store))
}
