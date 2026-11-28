//! Discover local skills and retain the list used by each agent turn.

mod codex;
mod local;
mod mentions;
mod metadata;
#[cfg(feature = "org-skills")]
mod org;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use runner_core::file_service::{CodexSkillInput, TurnSkills};
use runner_core::protocol::optional_reports::{Skill, SkillError, SkillErrorCode, SkillRead};
use runner_core::protocol::turns::Agent;
use runner_core::{FileReport, Settings};
use tokio::sync::{Mutex, RwLock};

use crate::error::Error;
use crate::watch::Pending;

use self::codex::{AppServer, CodexDiscovery};
use self::local::{Entry, LocalSkills, local};

#[cfg(feature = "org-skills")]
pub(crate) use self::org::AnonymousGit;
#[cfg(feature = "org-skills")]
pub use self::org::OrgSkillsFetcher;

pub(crate) struct Skills {
    pub(crate) enabled: bool,
    root: PathBuf,
    pending: Arc<Pending>,
    discovery: Arc<dyn CodexDiscovery>,
    current: RwLock<Option<Arc<Inventory>>>,
    scan: Mutex<()>,
    #[cfg(feature = "org-skills")]
    org: Option<org::Source>,
}

#[derive(Default)]
struct Inventory {
    claude: Vec<Entry>,
    codex: Vec<Entry>,
    #[cfg(feature = "org-skills")]
    org: Option<org::InventoryView>,
}

struct TurnInventory {
    inventory: Arc<Inventory>,
    agent: Agent,
}

impl TurnSkills for TurnInventory {
    fn discovery_directory(&self) -> Option<&Path> {
        #[cfg(feature = "org-skills")]
        if self.agent == Agent::Claude {
            return self
                .inventory
                .org
                .as_ref()
                .and_then(org::InventoryView::claude_directory);
        }
        None
    }

    fn codex_inputs(&self, message: &str) -> Vec<CodexSkillInput> {
        if self.agent == Agent::Codex {
            mentions::inputs(message, &self.inventory.codex)
        } else {
            Vec::new()
        }
    }
}

impl Skills {
    pub(crate) fn new(
        settings: &Settings,
        pending: Arc<Pending>,
        #[cfg(feature = "org-skills")] fetcher: Arc<dyn OrgSkillsFetcher>,
    ) -> Option<Self> {
        let enabled = settings.skills.enabled;
        #[cfg(feature = "org-skills")]
        let org = org::Source::new(&settings.org_skills, fetcher);
        #[cfg(feature = "org-skills")]
        let configured = enabled || org.is_some();
        #[cfg(not(feature = "org-skills"))]
        let configured = enabled;
        if !configured {
            return None;
        }
        Some(Self {
            enabled,
            root: settings.roots.first()?.path.clone(),
            pending,
            discovery: Arc::new(AppServer(
                settings
                    .agents
                    .codex
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("codex")),
            )),
            current: RwLock::default(),
            scan: Mutex::default(),
            #[cfg(feature = "org-skills")]
            org,
        })
    }

    pub(crate) async fn report(&self, explicitly_requested: bool) -> FileReport {
        let inventory = if explicitly_requested {
            self.refresh(false).await
        } else {
            self.load().await
        };
        FileReport::Skills {
            claude: wire(&inventory.claude),
            codex: wire(&inventory.codex),
        }
    }

    pub(crate) async fn read(&self, request: &SkillRead) -> Result<String, SkillError> {
        let inventory = self.load().await;
        let entry = inventory
            .entries(request.agent)
            .iter()
            .find(|entry| entry.skill.name == request.name)
            .cloned()
            .ok_or_else(|| skill_error(Error::Missing))?;
        let limit = request.max_bytes.get();
        Ok(tokio::task::spawn_blocking(move || entry.read(limit))
            .await
            .or(Err(Error::Unavailable))??)
    }

    pub(crate) async fn for_turn(&self, agent: Agent) -> Option<Box<dyn TurnSkills>> {
        if agent == Agent::Codex && !self.enabled {
            return None;
        }
        let inventory = self.load().await;
        Some(Box::new(TurnInventory { inventory, agent }))
    }

    pub(crate) async fn run(self: Arc<Self>) {
        self.load().await;
        loop {
            self.pending.skill_changed().await;
            self.refresh(false).await;
            if self.enabled {
                self.pending.skills();
            }
        }
    }

    #[cfg(feature = "org-skills")]
    pub(crate) async fn copy_org(self: Arc<Self>) {
        if let Some(org) = &self.org {
            org.run(self.pending.clone()).await;
        }
    }

    async fn load(&self) -> Arc<Inventory> {
        match self.cached().await {
            Some(inventory) => inventory,
            None => self.refresh(true).await,
        }
    }

    async fn cached(&self) -> Option<Arc<Inventory>> {
        let inventory = self.current.read().await.clone()?;
        #[cfg(feature = "org-skills")]
        if !org::is_current(inventory.org.as_ref(), self.org.as_ref()) {
            return None;
        }
        Some(inventory)
    }

    async fn refresh(&self, reuse: bool) -> Arc<Inventory> {
        let _scan = self.scan.lock().await;
        if reuse && let Some(inventory) = self.cached().await {
            return inventory;
        }
        let root = self.root.clone();
        let claude = tokio::task::spawn_blocking(move || local(&root, Agent::Claude));
        let codex = if self.enabled {
            let root = self.root.clone();
            let fallback = tokio::task::spawn_blocking(move || local(&root, Agent::Codex));
            let discovered = self.discovery.list(&self.root).await;
            let mut local = fallback.await.unwrap_or_default();
            if let Ok(entries) = discovered {
                local.entries = entries;
            }
            local
        } else {
            LocalSkills::default()
        };
        let claude = claude.await.unwrap_or_default();
        let mut paths = claude.paths;
        paths.extend(codex.paths);
        let mut inventory = Inventory {
            claude: claude.entries,
            codex: codex.entries,
            ..Default::default()
        };
        #[cfg(feature = "org-skills")]
        if let Some(snapshot) = self.org.as_ref().and_then(org::Source::snapshot) {
            inventory = tokio::task::spawn_blocking(move || org::include(inventory, snapshot))
                .await
                .unwrap_or_default();
        }
        for entries in [&mut inventory.claude, &mut inventory.codex] {
            entries.sort_by(|left, right| {
                left.skill
                    .name
                    .cmp(&right.skill.name)
                    .then_with(|| left.path.cmp(&right.path))
            });
        }
        self.pending.track_skill_paths(paths);
        let inventory = Arc::new(inventory);
        self.current.write().await.replace(inventory.clone());
        inventory
    }
}

impl Inventory {
    fn entries(&self, agent: Agent) -> &[Entry] {
        match agent {
            Agent::Claude => &self.claude,
            Agent::Codex => &self.codex,
        }
    }
}

fn wire(entries: &[Entry]) -> Vec<Skill> {
    entries.iter().map(|entry| entry.skill.clone()).collect()
}

impl From<Error> for SkillError {
    fn from(error: Error) -> Self {
        skill_error(error)
    }
}

fn skill_error(error: Error) -> SkillError {
    let (code, message) = match error {
        Error::Missing => (SkillErrorCode::NotFound, "The skill does not exist."),
        Error::TooLarge { .. } => (
            SkillErrorCode::TooLarge,
            "The skill exceeds the byte limit.",
        ),
        _ => (SkillErrorCode::Unavailable, "The skill is unavailable."),
    };
    SkillError {
        code,
        message: message.to_owned(),
    }
}
