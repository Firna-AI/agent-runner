//! Compose file capture, command operations, and root watches for the runner.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use runner_core::file_service::{
    CapturedDiff, CapturedFile, FileOperations, FileUpdates, FileWarning, ReportKind,
    ResolvedAttachment, TurnSkills,
};
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::files::reads::{FileDiff, FileError, FileRead};
use runner_core::protocol::files::reports::{FilesUnavailable, RefreshReport};
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, RootId, ThreadId};
use runner_core::protocol::optional_reports::{SkillError, SkillRead};
use runner_core::protocol::turns::Agent;
use runner_core::{
    FileCheckpoint, FileReport, FileReporter, ReportRequest, RootSettings, ServiceError, Settings,
    async_trait,
};

use crate::attachments::Attachments;
use crate::context;
use crate::error::{Error, Result};
use crate::git::{Checkpoints, Git};
use crate::paths::RootPath;
#[cfg(target_os = "linux")]
use crate::ports::Ports;
use crate::roots::{capture, matches_root, read};
use crate::skills::Skills;
#[cfg(feature = "org-skills")]
use crate::skills::{AnonymousGit, OrgSkillsFetcher};
use crate::watch::{Pending, WatchFeed};

/// File reports and file commands for the configured roots.
pub struct Files {
    roots: Vec<RootSettings>,
    state_file: PathBuf,
    #[cfg(feature = "boat")]
    restore_marker: PathBuf,
    context: Option<RootId>,
    attachments: Option<Arc<Attachments>>,
    skills: Option<Arc<Skills>>,
    #[cfg(target_os = "linux")]
    ports: Option<Arc<Ports>>,
    notifications: Arc<Pending>,
    watching: Arc<AtomicBool>,
}

impl Files {
    /// Prepare the optional context folder and configure the file service.
    pub fn new(settings: &Settings) -> Self {
        Self::configured(
            settings,
            #[cfg(feature = "org-skills")]
            Arc::new(AnonymousGit),
        )
    }

    /// Prepare the file service with an anonymous checkout implementation.
    #[cfg(feature = "org-skills")]
    pub fn with_org_fetcher(settings: &Settings, fetcher: Arc<dyn OrgSkillsFetcher>) -> Self {
        Self::configured(settings, fetcher)
    }

    fn configured(
        settings: &Settings,
        #[cfg(feature = "org-skills")] fetcher: Arc<dyn OrgSkillsFetcher>,
    ) -> Self {
        let first = settings.roots.first();
        let skill_root = first
            .filter(|_| {
                settings.skills.enabled
                    || (cfg!(feature = "org-skills") && settings.org_skills.repository.is_some())
            })
            .map(|root| root.id.clone());
        let notifications = Arc::new(Pending::new(skill_root));
        let skills = Skills::new(
            settings,
            notifications.clone(),
            #[cfg(feature = "org-skills")]
            fetcher,
        )
        .map(Arc::new);
        let context = first.filter(|_| settings.files.context_folder).map(|root| {
            if context::prepare(&root.path).is_err() {
                notifications.warning(FileWarning::ContextUnavailable);
            }
            root.id.clone()
        });
        Self {
            roots: settings.roots.clone(),
            state_file: settings.runner.state_file.clone(),
            #[cfg(feature = "boat")]
            restore_marker: settings.boat.restore_marker.clone(),
            context,
            attachments: Attachments::new(&settings.files, first).map(Arc::new),
            skills,
            #[cfg(target_os = "linux")]
            ports: settings
                .ports
                .enabled
                .then(|| Arc::new(Ports::new(settings.roots.clone()))),
            notifications,
            watching: Arc::default(),
        }
    }
}

#[async_trait]
impl FileReporter for Files {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    fn capabilities(&self) -> Vec<KnownCapability> {
        let mut capabilities = Vec::new();
        if self.context.is_some() {
            capabilities.push(KnownCapability::ContextFolder);
        }
        if self.attachments.is_some() {
            capabilities.push(KnownCapability::Attachments);
        }
        if self.skills.as_ref().is_some_and(|skills| skills.enabled) {
            capabilities.push(KnownCapability::Skills);
        }
        #[cfg(target_os = "linux")]
        if self.ports.is_some() {
            capabilities.push(KnownCapability::Ports);
        }
        capabilities
    }

    async fn report(
        &self,
        request: ReportRequest<'_>,
    ) -> std::result::Result<Vec<FileReport>, ServiceError> {
        let roots = request.roots.to_vec();
        let context = self.context.clone().filter(|_| {
            request
                .capabilities
                .contains(&KnownCapability::ContextFolder)
        });
        let refresh = request.kind.target().cloned();
        let mut reports = tokio::task::spawn_blocking(move || {
            let mut reports = Vec::new();
            for root in roots {
                if !matches_root(&root.id, refresh.as_ref()) {
                    continue;
                }
                match capture(&root, context.as_ref() == Some(&root.id), refresh.as_ref()) {
                    Ok(capture) => reports.extend(capture),
                    Err(_) => reports.push(FileReport::Unavailable(FilesUnavailable {
                        root_id: root.id,
                    })),
                }
            }
            reports
        })
        .await
        .or(Err(ServiceError))?;
        #[cfg(target_os = "linux")]
        if request.capabilities.contains(&KnownCapability::Ports)
            && matches!(
                request.kind,
                ReportKind::Full
                    | ReportKind::Refresh(RefreshReport::Ports)
                    | ReportKind::Optional(RefreshReport::Ports)
            )
            && let Some(ports) = &self.ports
        {
            reports.push(FileReport::Ports(ports.current()));
        }
        if request.capabilities.contains(&KnownCapability::Skills)
            && matches!(
                request.kind,
                ReportKind::Full
                    | ReportKind::Refresh(RefreshReport::Skills)
                    | ReportKind::Optional(RefreshReport::Skills)
            )
            && let Some(skills) = &self.skills
            && skills.enabled
        {
            reports.push(
                skills
                    .report(matches!(request.kind, ReportKind::Refresh(_)))
                    .await,
            );
        }
        Ok(reports)
    }

    async fn checkpoint(
        &self,
        roots: &[RootSettings],
        _: &runner_core::protocol::turn_events::TurnContext,
    ) -> std::result::Result<Option<Box<dyn FileCheckpoint>>, ServiceError> {
        let roots = roots.to_vec();
        let context = self.context.clone();
        let result =
            tokio::task::spawn_blocking(move || Checkpoints::new(&roots, context.as_ref()))
                .await
                .or(Err(ServiceError))?
                .or(Err(ServiceError))?;
        Ok(result.map(|baselines| Box::new(baselines) as Box<dyn FileCheckpoint>))
    }
}

#[async_trait]
impl FileOperations for Files {
    async fn read(
        &self,
        root: &RootSettings,
        request: &FileRead,
    ) -> std::result::Result<CapturedFile, FileError> {
        let setting = root.clone();
        let request = request.clone();
        Ok(blocking(move || read(&setting, request)).await?)
    }

    async fn diff(
        &self,
        root: &RootSettings,
        request: &FileDiff,
    ) -> std::result::Result<CapturedDiff, FileError> {
        let setting = root.clone();
        let request = request.clone();
        Ok(blocking(move || {
            let root = RootPath::open(&setting.path).or(Err(Error::Unavailable))?;
            let git = Git::open(&root)?.ok_or(Error::Unavailable)?;
            git.diff(&root, &request, setting.base_branch.as_deref())
        })
        .await?)
    }

    async fn attachment_put(&self, part: AttachmentPut) -> std::result::Result<(), ServiceError> {
        let store = self.attachments.clone().ok_or(ServiceError)?;
        blocking(move || store.put(part))
            .await
            .or(Err(ServiceError))
    }

    async fn attachments(
        &self,
        thread: &ThreadId,
        ids: &[AttachmentId],
    ) -> std::result::Result<Vec<ResolvedAttachment>, ServiceError> {
        let store = self.attachments.clone().ok_or(ServiceError)?;
        let thread = thread.clone();
        let ids = ids.to_vec();
        blocking(move || store.resolve(&thread, &ids))
            .await
            .or(Err(ServiceError))
    }

    async fn skill_read(&self, request: &SkillRead) -> std::result::Result<String, SkillError> {
        let skills = self
            .skills
            .as_ref()
            .filter(|skills| skills.enabled)
            .ok_or(Error::Unavailable)?;
        skills.read(request).await
    }

    async fn turn_skills(&self, agent: Agent) -> Option<Box<dyn TurnSkills>> {
        self.skills.as_ref()?.for_turn(agent).await
    }

    fn updates(&self) -> Option<Box<dyn FileUpdates>> {
        let mut feed = WatchFeed::new(
            &self.roots,
            &self.state_file,
            self.notifications.clone(),
            self.watching.clone(),
            #[cfg(feature = "boat")]
            &self.restore_marker,
        )?;
        #[cfg(target_os = "linux")]
        if let Some(ports) = &self.ports {
            feed.task(tokio::spawn(ports.clone().run(self.notifications.clone())));
        }
        if let Some(skills) = &self.skills {
            feed.task(tokio::spawn(skills.clone().run()));
            #[cfg(feature = "org-skills")]
            feed.task(tokio::spawn(skills.clone().copy_org()));
        }
        Some(Box::new(feed))
    }
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(run)
        .await
        .or(Err(Error::Unavailable))?
}
