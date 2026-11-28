//! Anonymous organization skill copies and per-turn provider views.

mod export;
mod fetch;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use runner_core::file_service::{FileWarning, OrgSkillsSettings};
use tempfile::{TempDir, tempdir};
use url::Url;

use crate::error::{Error, Result};
use crate::watch::Pending;

use super::Inventory;
use super::local::Entry;

pub(crate) use self::fetch::AnonymousGit;
pub use self::fetch::OrgSkillsFetcher;

pub(super) struct Source {
    config: OrgSkillsSettings,
    fetcher: Arc<dyn OrgSkillsFetcher>,
    current: RwLock<Option<Arc<Snapshot>>>,
}

pub(super) struct Snapshot {
    _directory: TempDir,
    claude: Vec<Entry>,
    codex: Vec<Entry>,
}

pub(super) struct InventoryView {
    snapshot: Arc<Snapshot>,
    claude: Option<TempDir>,
}

impl InventoryView {
    pub(super) fn claude_directory(&self) -> Option<&Path> {
        self.claude.as_ref().map(TempDir::path)
    }
}

pub(super) fn is_current(view: Option<&InventoryView>, source: Option<&Source>) -> bool {
    match (view, source.and_then(Source::snapshot)) {
        (Some(view), Some(snapshot)) => Arc::ptr_eq(&view.snapshot, &snapshot),
        (None, None) => true,
        _ => false,
    }
}

impl Source {
    pub(super) fn new(
        config: &OrgSkillsSettings,
        fetcher: Arc<dyn OrgSkillsFetcher>,
    ) -> Option<Self> {
        config.repository.as_ref()?;
        Some(Self {
            config: config.clone(),
            fetcher,
            current: RwLock::default(),
        })
    }

    pub(super) fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.current.read().ok()?.clone()
    }

    pub(super) async fn run(&self, pending: Arc<Pending>) {
        let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            match self.copy().await {
                Ok(copy) => {
                    if let Ok(mut current) = self.current.write() {
                        *current = Some(Arc::new(copy));
                        pending.mark_skills_dirty();
                    }
                }
                Err(_) => pending.warning(FileWarning::OrgSkillsUnavailable),
            }
        }
    }

    async fn copy(&self) -> Result<Snapshot> {
        let url = public_url(
            self.config
                .repository
                .as_deref()
                .ok_or(Error::Unavailable)?,
        )?;
        let raw = tempdir()?;
        let checkout = raw.path().join("repository");
        self.fetcher
            .checkout(url.as_str(), &checkout)
            .await
            .or(Err(Error::Unavailable))?;
        let trusted = self.config.trusted;
        tokio::task::spawn_blocking(move || {
            let _raw = raw;
            export::snapshot(&checkout, trusted)
        })
        .await
        .or(Err(Error::Unavailable))?
    }
}

fn public_url(url: &str) -> Result<Url> {
    let parsed = Url::parse(url).or(Err(Error::Unavailable))?;
    if parsed.scheme() != "https"
        || !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(Error::Unavailable);
    }
    Ok(parsed)
}

pub(super) fn include(mut inventory: Inventory, snapshot: Arc<Snapshot>) -> Inventory {
    let claude = unshadowed(&inventory.claude, &snapshot.claude);
    let codex = unshadowed(&inventory.codex, &snapshot.codex);
    let discovery = if claude.is_empty() {
        None
    } else {
        claude_discovery(&claude).ok()
    };
    if discovery.is_some() {
        inventory.claude.extend(claude.into_iter().cloned());
    }
    inventory.codex.extend(codex.into_iter().cloned());
    inventory.org = Some(InventoryView {
        snapshot,
        claude: discovery,
    });
    inventory
}

fn unshadowed<'a>(local: &[Entry], org: &'a [Entry]) -> Vec<&'a Entry> {
    let mut names = local
        .iter()
        .map(|entry| entry.skill.name.as_str())
        .collect::<BTreeSet<_>>();
    org.iter()
        .filter(|entry| names.insert(entry.skill.name.as_str()))
        .collect()
}

fn claude_discovery(entries: &[&Entry]) -> Result<TempDir> {
    let view = tempdir()?;
    let skills = view.path().join(".claude/skills");
    fs::create_dir_all(&skills)?;
    let mut aliases = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let name = &entry.skill.name;
        let valid = name.len() <= 240
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        let mut alias = if valid {
            name.to_owned()
        } else {
            format!("skill-{index}")
        };
        while !aliases.insert(alias.clone()) {
            alias.push('_');
        }
        symlink(
            entry.path.parent().ok_or(Error::Unavailable)?,
            skills.join(alias),
        )?;
    }
    Ok(view)
}
