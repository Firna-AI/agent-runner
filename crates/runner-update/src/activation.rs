//! Apply a fully reverified release or roll back a previous trial.

use std::cmp::Ordering;
use std::path::PathBuf;

use semver::Version;

use crate::Error;
use crate::files::Directory;
use crate::install::{Install, MANIFEST_FILE};
use crate::manifest::{Build, MAX_MANIFEST, Manifest};
use crate::staging::{Assembly, copy_verified};

/// The result of an install-owner activation command.
#[derive(Debug, Eq, PartialEq)]
pub enum ApplyStatus {
    /// No newer staged release was available.
    Unchanged,
    /// A verified release became active and awaits its first welcome.
    Activated,
    /// The previous release was restored after a failed trial.
    RolledBack,
    /// Run the apply command through this confirmed release to use its embedded keys.
    UseCurrent(PathBuf),
}

impl Install {
    pub(super) fn staged(&self, build: &Build) -> Result<bool, Error> {
        let Some(current) = self.current()?.filter(|current| *current == build.version) else {
            return Ok(false);
        };
        if let Some(trial) = self.trial(&current)?
            && !self.confirmed(&trial)?
        {
            return Ok(false);
        }
        let Some(version) = self.newest(&current)? else {
            return Ok(false);
        };
        self.candidate(build, &version)?;
        Ok(true)
    }

    pub(super) fn apply(&self, build: &Build) -> Result<ApplyStatus, Error> {
        let _locked = self.lock()?;
        let current = self.current()?.ok_or(Error::Store)?;
        if let Some(trial) = self.trial(&current)?
            && (self.failed(&current)? || !self.confirmed(&trial).unwrap_or(false))
        {
            self.record_failure(&current)?;
            self.activate(&trial.previous)?;
            return Ok(ApplyStatus::RolledBack);
        }
        let Some(version) = self.newest(&current)? else {
            return Ok(ApplyStatus::Unchanged);
        };
        if current != build.version {
            return Ok(ApplyStatus::UseCurrent(self.runner(&current)));
        }
        let (staged, bytes, manifest) = self.candidate(build, &version)?;
        let assembly = Assembly::new(&self.releases())?;
        for part in &manifest.parts {
            copy_verified(&staged, &assembly.directory, part)?;
        }
        let welcome = self.last_welcome()?.ok_or(Error::Protocol)?;
        manifest.accepts_protocol(&welcome.accepted)?;
        assembly.finish(&version, &bytes)?;
        self.start_trial(version, current)?;
        Ok(ApplyStatus::Activated)
    }

    fn candidate(
        &self,
        build: &Build,
        version: &Version,
    ) -> Result<(Directory, Vec<u8>, Manifest), Error> {
        let staged = self
            .staging()?
            .child(&version.to_string())?
            .ok_or(Error::Manifest)?;
        let bytes = staged
            .read(MANIFEST_FILE, MAX_MANIFEST)?
            .ok_or(Error::Manifest)?;
        let manifest = build.verify(&bytes)?;
        if manifest.version != *version {
            return Err(Error::Manifest);
        }
        if manifest.version.cmp_precedence(&build.version) != Ordering::Greater {
            return Err(Error::Downgrade);
        }
        let welcome = self.last_welcome()?.ok_or(Error::Protocol)?;
        manifest.accepts_protocol(&welcome.accepted)?;
        Ok((staged, bytes, manifest))
    }
}
