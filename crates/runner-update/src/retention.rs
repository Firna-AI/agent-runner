//! Keep the releases needed to start, roll back, or apply an update.

use std::cmp::Ordering;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use semver::Version;

use crate::Error;
use crate::files::Directory;
use crate::install::Install;

impl Install {
    pub(super) fn collect_installed(
        &self,
        current: &Version,
        previous: Option<&Version>,
    ) -> Result<(), Error> {
        collect(&self.releases(), |version| {
            Ok(version != current && Some(version) != previous)
        })
    }

    pub(super) fn collect_staged(&self, current: &Version) -> Result<(), Error> {
        collect(&self.staged_path(), |version| {
            Ok(version.cmp_precedence(current) != Ordering::Greater || self.failed(version)?)
        })
    }
}

fn collect(path: &Path, obsolete: impl Fn(&Version) -> Result<bool, Error>) -> Result<(), Error> {
    let _directory = Directory::open(path)?;
    for entry in fs::read_dir(path).or(Err(Error::Store))? {
        let entry = entry.or(Err(Error::Store))?;
        let name = entry.file_name();
        let Some(version) = name.to_str().and_then(|name| Version::parse(name).ok()) else {
            continue;
        };
        if obsolete(&version)? && entry.file_type().or(Err(Error::Store))?.is_dir() {
            match fs::remove_dir_all(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Store),
            }
        }
    }
    Ok(())
}
