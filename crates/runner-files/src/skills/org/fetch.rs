//! Clone a public repository with an empty credential and Git configuration.

use std::path::Path;
use std::time::Duration;

use runner_core::{ServiceError, async_trait};
use tempfile::tempdir;

use crate::program::{ProcessGroup, isolated};

/// Obtain an anonymous checkout for sanitization into organization skill views.
#[async_trait]
pub trait OrgSkillsFetcher: Send + Sync {
    /// Copy a public HTTPS repository into `checkout` using no credentials.
    async fn checkout(&self, repository: &str, checkout: &Path) -> Result<(), ServiceError>;
}

pub(crate) struct AnonymousGit;

#[async_trait]
impl OrgSkillsFetcher for AnonymousGit {
    async fn checkout(&self, repository: &str, checkout: &Path) -> Result<(), ServiceError> {
        let home = tempdir().or(Err(ServiceError))?;
        let mut child = isolated(Path::new("git"), home.path())
            .current_dir(home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https")
            .args([
                "-c",
                "credential.helper=",
                "clone",
                "--depth=1",
                "--no-tags",
                "--no-recurse-submodules",
                "--",
                repository,
            ])
            .arg(checkout)
            .spawn()
            .or(Err(ServiceError))?;
        let mut group = ProcessGroup::for_child(&child);
        let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
            .await
            .or(Err(ServiceError))?
            .or(Err(ServiceError))?;
        group.finished();
        if status.success() {
            Ok(())
        } else {
            Err(ServiceError)
        }
    }
}
