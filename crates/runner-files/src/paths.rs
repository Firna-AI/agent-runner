//! Confine file reads to a root and to regular files opened through directory descriptors.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use runner_core::file_service::FileFingerprint;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, open, openat, readlinkat, statat};

use crate::error::{Error, Result, check_size};

pub(crate) struct RootPath(PathBuf);

pub(crate) struct ResolvedPath {
    pub(crate) path: PathBuf,
    pub(crate) exists: bool,
}

impl RootPath {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let path = fs::canonicalize(path)?;
        open_absolute_directory(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn resolve(&self, relative: &str) -> Result<ResolvedPath> {
        if !valid_relative(relative) {
            return Err(Error::Unavailable);
        }
        let mut current = self.0.clone();
        for component in relative.split('/') {
            current.push(component);
            match fs::symlink_metadata(&current) {
                Ok(info) if info.is_symlink() => {
                    current = fs::canonicalize(&current).or(Err(Error::Unavailable))?;
                    self.checked_relative(&current)?;
                }
                Ok(_) => {}
                Err(error) if missing_entry(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        self.checked_relative(&current)?;
        let exists = match fs::symlink_metadata(&current) {
            Ok(_) => true,
            Err(error) if missing_entry(&error) => false,
            Err(error) => return Err(error.into()),
        };
        Ok(ResolvedPath {
            path: current,
            exists,
        })
    }

    pub(crate) fn regular_file(&self, path: &Path) -> Result<File> {
        let (directory, name) = self.open_entry(path)?;
        let file = File::from(openat(
            directory,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err(Error::Unavailable);
        }
        Ok(file)
    }

    pub(crate) fn entry_type(&self, path: &Path) -> Result<FileType> {
        let (directory, name) = self.open_entry(path)?;
        let mode = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode;
        Ok(FileType::from_raw_mode(mode))
    }

    pub(crate) fn file_fingerprint(&self, relative: &str) -> Result<FileFingerprint> {
        let resolved = self.resolve(relative)?;
        let (directory, name) = self.open_entry(&resolved.path)?;
        let stat = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Error::Unavailable);
        }
        Ok(FileFingerprint {
            device: stat.st_dev as u64,
            inode: stat.st_ino as u64,
            size: stat.st_size as i64,
            change_time: (stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        })
    }

    pub(crate) fn read_link(&self, path: &Path) -> Result<OsString> {
        let (directory, name) = self.open_entry(path)?;
        let target = OsString::from_vec(readlinkat(directory, name, Vec::new())?.into_bytes());
        let parent = path.parent().ok_or(Error::Unavailable)?;
        let resolved = parent
            .join(&target)
            .canonicalize()
            .or(Err(Error::Unavailable))?;
        self.checked_relative(&resolved)?;
        Ok(target)
    }

    fn open_entry<'a>(&self, path: &'a Path) -> Result<(OwnedFd, &'a OsStr)> {
        let relative = self.checked_relative(path)?;
        let parent = relative.parent().ok_or(Error::Unavailable)?;
        let name = relative.file_name().ok_or(Error::Unavailable)?;
        Ok((open_absolute_directory(&self.0.join(parent))?, name))
    }

    fn checked_relative<'a>(&self, path: &'a Path) -> Result<&'a Path> {
        let relative = path.strip_prefix(&self.0).or(Err(Error::Unavailable))?;
        if relative.components().any(|part| git_name(part.as_os_str())) {
            return Err(Error::Unavailable);
        }
        Ok(relative)
    }
}

pub(crate) fn open_absolute_directory(path: &Path) -> Result<OwnedFd> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(Error::Unavailable);
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = open("/", flags, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(Error::Unavailable);
        };
        directory = openat(directory, name, flags, Mode::empty())?;
    }
    Ok(directory)
}

pub(crate) fn read_directory(path: &Path) -> Result<Vec<(OsString, FileType)>> {
    let fd = open_absolute_directory(path)?;
    let mut entries = Vec::new();
    for entry in Dir::read_from(&fd)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                FileType::from_raw_mode(statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
            }
            kind => kind,
        };
        entries.push((OsString::from_vec(name.to_bytes().to_vec()), kind));
    }
    Ok(entries)
}

pub(crate) fn valid_relative(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains('\0')
            && !git_name(OsStr::new(part))
    })
}

pub(crate) fn missing_entry(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

pub(crate) fn git_name(part: &OsStr) -> bool {
    if cfg!(target_os = "macos") {
        part.as_encoded_bytes().eq_ignore_ascii_case(b".git")
    } else {
        part == ".git"
    }
}

pub(crate) fn read_limited(file: File, limit: u64) -> Result<Vec<u8>> {
    check_size(file.metadata()?.len(), limit)?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    check_size(bytes.len() as u64, limit)?;
    Ok(bytes)
}

pub(crate) fn text(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}
