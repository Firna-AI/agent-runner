//! Apply a fully reverified release or roll back a previous trial.

use std::cmp::Ordering;
use std::path::PathBuf;

use semver::Version;

use crate::Error;
use crate::files::Directory;
use crate::install::{Install, MANIFEST_FILE};
use crate::manifest::{Build, MAX_MANIFEST, Manifest};
use crate::staging::{Assembly, copy_verified};

/// Whether apply prepares an install or starts a supervised attempt.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ApplyMode {
    /// Change the active release without recording a start attempt.
    Manual,
    /// Prepare to launch the active release and handle any failed trial.
    Startup,
}

/// The result of an install-owner activation command.
#[derive(Debug, Eq, PartialEq)]
pub enum ApplyStatus {
    /// Keep the active release.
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
        self.with_candidate(&current, |version| self.candidate(build, version))
            .map(|candidate| candidate.is_some())
    }

    pub(super) fn apply(&self, build: &Build, mode: ApplyMode) -> Result<ApplyStatus, Error> {
        let _locked = self.lock()?;
        let current = self.current()?.ok_or(Error::Store)?;
        if let Some(mut trial) = self.trial(&current)?
            && (self.failed(&current)? || !self.confirmed(&trial).unwrap_or(false))
        {
            if mode == ApplyMode::Manual {
                return Ok(ApplyStatus::Unchanged);
            }
            if trial.attempted {
                self.record_failure(&current)?;
                self.activate(&trial.previous)?;
                return Ok(ApplyStatus::RolledBack);
            }
            trial.attempted = true;
            self.save_trial(&trial)?;
            return Ok(ApplyStatus::Unchanged);
        }
        if current != build.version {
            if self.staged_versions(&current)?.is_empty() {
                return Ok(ApplyStatus::Unchanged);
            }
            return Ok(ApplyStatus::UseCurrent(self.runner(&current)));
        }
        let installed = self.with_candidate(&current, |version| {
            self.install_candidate(build, &current, version, mode)
        })?;
        Ok(if installed.is_some() {
            ApplyStatus::Activated
        } else {
            ApplyStatus::Unchanged
        })
    }

    fn with_candidate<T>(
        &self,
        current: &Version,
        use_candidate: impl Fn(&Version) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let mut refusal = None;
        for version in self.staged_versions(current)? {
            match use_candidate(&version) {
                Ok(result) => return Ok(Some(result)),
                Err(error) if error.refused() => {
                    refusal.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        refusal.map_or(Ok(None), Err)
    }

    fn install_candidate(
        &self,
        build: &Build,
        current: &Version,
        version: &Version,
        mode: ApplyMode,
    ) -> Result<(), Error> {
        let (staged, bytes, manifest) = self.candidate(build, version)?;
        let assembly = Assembly::new(&self.releases())?;
        for part in &manifest.parts {
            copy_verified(&staged, &assembly.directory, part)?;
        }
        let welcome = self.last_welcome()?.ok_or(Error::Protocol)?;
        manifest.accepts_protocol(&welcome.accepted)?;
        assembly.finish(version, &bytes)?;
        self.start_trial(version.clone(), current.clone(), mode == ApplyMode::Startup)
    }

    fn candidate(
        &self,
        build: &Build,
        version: &Version,
    ) -> Result<(Directory, Vec<u8>, Manifest), Error> {
        let staged = self
            .staging()?
            .child(&version.to_string())
            .or(Err(Error::Manifest))?
            .ok_or(Error::Manifest)?;
        let bytes = staged
            .read(MANIFEST_FILE, MAX_MANIFEST)
            .or(Err(Error::Manifest))?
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
