//! Update checks and the service implementation used by the runner.

use std::cmp::Ordering;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::handshake::{ProtocolVersion, Release};
use runner_core::{
    CheckOutcome, ServiceError, SwapError, UpdateError, UpdateSettings, Updater, async_trait,
};
use tokio::sync::Mutex;
use url::Url;

use crate::Error;
use crate::activation::{ApplyMode, ApplyStatus};
use crate::install::Install;
use crate::manifest::{Build, Name, embedded_keys};
use crate::process::{ReleaseProcess, SystemProcess};

/// The result of checking the feed once.
#[derive(Debug, Eq, PartialEq)]
pub enum CheckStatus {
    /// The feed offers the running version.
    Current,
    /// The newer release is ready for apply.
    Staged,
    /// A welcome must establish the backend's accepted protocol versions.
    AwaitingWelcome,
}

/// The signed release service for one Linux installation.
pub struct ReleaseUpdater {
    pub(super) install: Install,
    pub(super) build: Arc<Build>,
    pub(super) manifest: Option<Url>,
    pub(super) loopback: bool,
    pub(super) checking: Mutex<()>,
    pub(super) process: Arc<dyn ReleaseProcess>,
}

impl ReleaseUpdater {
    /// Compose updates from the running build, install root, and settings file.
    pub fn configured(
        settings: &UpdateSettings,
        release: Release,
        config: PathBuf,
    ) -> Result<Option<Self>, Error> {
        let Some(root) = settings.root.as_ref().filter(|_| settings.enabled) else {
            return Ok(None);
        };
        let keys = embedded_keys()?;
        let feed = settings.feed_url.as_deref().filter(|_| !keys.is_empty());
        let build = Build::new(release, keys)?;
        let manifest = feed.map(|feed| manifest_url(&build, feed)).transpose()?;
        let config = std::path::absolute(config).or(Err(Error::Configuration))?;
        let install = Install::new(root.clone())?;
        Ok(Some(Self {
            install,
            manifest,
            build: Arc::new(build),
            loopback: false,
            checking: Mutex::new(()),
            process: Arc::new(SystemProcess(config)),
        }))
    }

    /// Activate the newest eligible release without contacting the feed.
    pub async fn apply(&self, mode: ApplyMode) -> Result<ApplyStatus, Error> {
        if !self.available() {
            return Err(Error::Disabled);
        }
        let install = self.install.clone();
        let build = self.build.clone();
        blocking(move || install.apply(&build, mode)).await
    }

    /// Return paths to the installed agent parts of this build, when present.
    pub fn bundled_programs(
        settings: &UpdateSettings,
        release: &Release,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>), Error> {
        let Some(root) = settings.root.as_ref() else {
            return Ok((None, None));
        };
        let install = Install::new(root.clone())?;
        let Some(version) = install
            .current()?
            .filter(|version| version.to_string() == release.version)
        else {
            return Ok((None, None));
        };
        let release = install.release(&version);
        let claude = release.join(Name::Claude.file());
        let codex = release.join(Name::Codex.file());
        Ok((
            claude.is_file().then_some(claude),
            codex.is_file().then_some(codex),
        ))
    }
}

#[async_trait]
impl Updater for ReleaseUpdater {
    fn available(&self) -> bool {
        self.manifest.is_some()
    }

    async fn check(&self) -> Result<(), ServiceError> {
        self.check_now().await.or(Err(ServiceError))?;
        Ok(())
    }

    async fn check_release(&self) -> Result<CheckOutcome, UpdateError> {
        match self.check_now().await {
            Ok(CheckStatus::AwaitingWelcome) => Ok(CheckOutcome::AwaitingWelcome),
            Ok(CheckStatus::Current | CheckStatus::Staged) => Ok(CheckOutcome::Complete),
            Err(error) => Err(service_error(error)),
        }
    }

    async fn pending_confirmation(&self) -> Result<bool, UpdateError> {
        let install = self.install.clone();
        let running = self.build.version.clone();
        blocking(move || {
            match install.current()? {
                None => return Ok(false),
                Some(current) if current != running => return Err(Error::Build),
                Some(_) => {}
            }
            match install.trial(&running)? {
                Some(trial) => Ok(!install.confirmed(&trial)?),
                None => Ok(false),
            }
        })
        .await
        .or(Err(UpdateError::Failed))
    }

    async fn welcome(&self, accepted: &[ProtocolVersion]) -> Result<(), UpdateError> {
        let install = self.install.clone();
        let running = self.build.version.clone();
        let accepted = accepted.to_vec();
        blocking(move || install.record_welcome(&running, accepted))
            .await
            .or(Err(UpdateError::Failed))
    }

    async fn staged(&self) -> Result<bool, UpdateError> {
        let install = self.install.clone();
        let build = self.build.clone();
        blocking(move || install.staged(&build))
            .await
            .or(Err(UpdateError::Failed))
    }

    async fn swap(&self) -> Result<Infallible, SwapError> {
        let owner = self.install.owner().or(Err(SwapError::Unchanged))?;
        let _ = self.process.apply(&self.install.launcher(), owner).await;
        let current = self
            .install
            .current()
            .or(Err(SwapError::Changed))?
            .ok_or(SwapError::Changed)?;
        if current == self.build.version {
            return Err(SwapError::Unchanged);
        }
        if current.cmp_precedence(&self.build.version) != Ordering::Greater {
            return Err(SwapError::Changed);
        }
        self.process
            .replace(&self.install.runner(&current))
            .or(Err(SwapError::Changed))
    }
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .or(Err(Error::Store))?
}

fn manifest_url(build: &Build, feed: &str) -> Result<Url, Error> {
    let feed = Url::parse(feed).or(Err(Error::Configuration))?;
    if feed.scheme() != "https"
        || feed.host().is_none()
        || !feed.username().is_empty()
        || feed.password().is_some()
    {
        return Err(Error::Configuration);
    }
    build.manifest_url(feed)
}

fn service_error(error: Error) -> UpdateError {
    if error.refused() {
        UpdateError::Refused
    } else {
        UpdateError::Failed
    }
}

#[cfg(test)]
#[path = "_tests_/update_integration_tests.rs"]
mod update_integration_tests;
