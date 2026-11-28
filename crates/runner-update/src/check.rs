//! Check the feed and publish a complete, verified staged release.

use std::cmp::Ordering;
use std::fs::File;
use std::io;
use std::sync::Arc;

use semver::Version;
use tokio::fs;

use crate::Error;
use crate::feed::Feed;
use crate::files::{Directory, copy_part};
use crate::install::{Install, MANIFEST_FILE};
use crate::manifest::{MAX_MANIFEST, Manifest, Part};
use crate::staging::{Assembly, readable, reuse};
use crate::updater::{CheckStatus, ReleaseUpdater, blocking};

impl ReleaseUpdater {
    /// Check the feed once and stage a verified newer release.
    pub async fn check_now(&self) -> Result<CheckStatus, Error> {
        let _checking = self.checking.lock().await;
        let url = self.manifest.clone().ok_or(Error::Disabled)?;
        let loopback = self.loopback;
        let install = self.install.clone();
        let running = self.build.version.clone();
        let (feed, install, running) = blocking(move || {
            let current = install.current()?;
            install.collect_staged(current.as_ref().unwrap_or(&running))?;
            Ok((Feed::new(url, loopback)?, install, running))
        })
        .await?;
        let (bytes, url) = feed.manifest().await?;
        let manifest = self.build.verify(&bytes)?;
        let version = manifest.version.clone();
        let protocol = manifest.protocol_version;
        let candidate = blocking(move || {
            let current = install.current()?.unwrap_or_else(|| running.clone());
            let baseline = if current.cmp_precedence(&running) == Ordering::Greater {
                &current
            } else {
                &running
            };
            match version.cmp_precedence(baseline) {
                Ordering::Less => return Err(Error::Downgrade),
                Ordering::Equal => return Ok(Candidate::Current),
                Ordering::Greater => {}
            }
            if install.failed(&version)? {
                return Err(Error::FailedRelease);
            }
            let Some(welcome) = install.last_welcome()? else {
                return Ok(Candidate::AwaitingWelcome);
            };
            if !welcome.accepted.contains(&protocol) {
                return Err(Error::Protocol);
            }
            Ok(Candidate::Eligible(Sources::open(
                &install, &current, &version,
            )?))
        })
        .await?;
        let sources = match candidate {
            Candidate::Current => return Ok(CheckStatus::Current),
            Candidate::AwaitingWelcome => return Ok(CheckStatus::AwaitingWelcome),
            Candidate::Eligible(sources) => sources,
        };
        let urls = manifest
            .parts
            .iter()
            .map(|part| feed.part_url(&url, part))
            .collect::<Result<Vec<_>, _>>()?;
        self.stage(&feed, sources, manifest, bytes, urls).await
    }

    async fn stage(
        &self,
        feed: &Feed,
        sources: Sources,
        manifest: Manifest,
        bytes: Vec<u8>,
        urls: Vec<url::Url>,
    ) -> Result<CheckStatus, Error> {
        let parent = self.install.staged_path();
        let (sources, manifest, bytes, complete) = blocking(move || {
            let complete = sources.already_staged(&manifest, &bytes)?;
            Ok((sources, manifest, bytes, complete))
        })
        .await?;
        if complete {
            return Ok(CheckStatus::Staged);
        }
        let mut assembly = blocking(move || Assembly::new(&parent)).await?;
        let sources = Arc::new(sources);
        for (part, url) in manifest.parts.iter().zip(urls) {
            let sources = sources.clone();
            let local_part = part.clone();
            let (prepared, file, reused) = blocking(move || {
                let mut file = assembly.directory.create(local_part.name.file())?;
                let reused = sources.copy(&local_part, &mut file)?;
                Ok((assembly, file, reused))
            })
            .await?;
            assembly = prepared;
            if !reused {
                let mut file = fs::File::from_std(file);
                feed.download(url, part, &mut file).await?;
                let file = file.into_std().await;
                blocking(move || readable(&file)).await?;
            } else {
                blocking(move || readable(&file)).await?;
            }
        }
        let install = self.install.clone();
        blocking(move || {
            if let Some(current) = install.current()? {
                match manifest.version.cmp_precedence(&current) {
                    Ordering::Less => return Err(Error::Downgrade),
                    Ordering::Equal => return Ok(CheckStatus::Current),
                    Ordering::Greater => {}
                }
            }
            if install.failed(&manifest.version)? {
                return Err(Error::FailedRelease);
            }
            let welcome = install.last_welcome()?.ok_or(Error::Protocol)?;
            manifest.accepts_protocol(&welcome.accepted)?;
            assembly.finish(&manifest.version, &bytes)?;
            Ok(CheckStatus::Staged)
        })
        .await
    }
}

enum Candidate {
    Current,
    AwaitingWelcome,
    Eligible(Sources),
}

struct Sources {
    current: Option<Directory>,
    staged: Option<Directory>,
}

impl Sources {
    fn open(install: &Install, current: &Version, staged: &Version) -> Result<Self, Error> {
        let current = if install.release(current).is_dir() {
            Some(Directory::open(&install.release(current))?)
        } else {
            None
        };
        Ok(Self {
            current,
            staged: install.staging()?.child(&staged.to_string())?,
        })
    }

    fn already_staged(&self, manifest: &Manifest, bytes: &[u8]) -> Result<bool, Error> {
        let Some(stage) = &self.staged else {
            return Ok(false);
        };
        if stage
            .read(MANIFEST_FILE, MAX_MANIFEST)
            .ok()
            .flatten()
            .as_deref()
            != Some(bytes)
        {
            return Ok(false);
        }
        for part in &manifest.parts {
            let Some(file) = stage.file(part.name.file())? else {
                return Ok(false);
            };
            match copy_part(file, &mut io::sink(), part) {
                Ok(()) => {}
                Err(Error::Part) => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    fn copy(&self, part: &Part, destination: &mut File) -> Result<bool, Error> {
        for source in [&self.current, &self.staged].into_iter().flatten() {
            if reuse(source, part, destination)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
