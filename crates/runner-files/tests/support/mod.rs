//! Temporary roots and local Git history for file service tests.

use std::path::{Path, PathBuf};

use runner_core::protocol::ids::{RootId, RunnerId};
use runner_core::{RootSettings, RunnerSettings, Settings};

pub fn config(path: &Path) -> Settings {
    Settings {
        runner: RunnerSettings {
            id: RunnerId::new("runner").unwrap(),
            state_file: PathBuf::from("unused"),
        },
        roots: vec![RootSettings {
            id: RootId::new("repo").unwrap(),
            path: path.to_owned(),
            base_branch: None,
        }],
        connection: Default::default(),
        agents: Default::default(),
        files: Default::default(),
        boat: Default::default(),
        stats: Default::default(),
        ports: Default::default(),
        skills: Default::default(),
        org_skills: Default::default(),
        update: Default::default(),
    }
}
