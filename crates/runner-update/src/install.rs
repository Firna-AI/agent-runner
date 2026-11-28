//! The owner-controlled release directory and durable startup state.

use std::cmp::Ordering;
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use runner_core::protocol::handshake::ProtocolVersion;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::process::geteuid;
use semver::Version;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Error;
use crate::files::{Directory, write_json};
use crate::manifest::Name;

pub(super) const MANIFEST_FILE: &str = "manifest.json";
const TRIAL_FILE: &str = "trial.json";
const WELCOME_FILE: &str = "welcome.json";
const CONFIRMATION_FILE: &str = "trial-confirmation.json";
const CONTROL_LIMIT: usize = 256 * 1024;

#[derive(Clone)]
pub(super) struct Install {
    pub(super) root: PathBuf,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Trial {
    pub(super) version: Version,
    pub(super) previous: Version,
    pub(super) id: Uuid,
    #[serde(default)]
    pub(super) attempted: bool,
    #[serde(default)]
    pub(super) confirmed: bool,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Welcome {
    pub(super) accepted: Vec<ProtocolVersion>,
    confirmed: Option<Uuid>,
}

impl Install {
    pub(super) fn new(root: PathBuf) -> Result<Self, Error> {
        if !root.is_absolute() {
            return Err(Error::Configuration);
        }
        Ok(Self { root })
    }

    pub(super) fn owner(&self) -> Result<u32, Error> {
        let meta = fs::symlink_metadata(&self.root).or(Err(Error::Store))?;
        if !meta.is_dir() || meta.mode() & 0o022 != 0 {
            return Err(Error::Owner);
        }
        Ok(meta.uid())
    }

    pub(super) fn lock(&self) -> Result<File, Error> {
        if self.owner()? != geteuid().as_raw() {
            return Err(Error::Owner);
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("apply.lock"))
            .or(Err(Error::Store))?;
        lock.lock().or(Err(Error::Store))?;
        Ok(lock)
    }

    pub(super) fn staged_path(&self) -> PathBuf {
        self.root.join("staged")
    }

    pub(super) fn status_path(&self) -> PathBuf {
        self.root.join("status")
    }

    pub(super) fn staging(&self) -> Result<Directory, Error> {
        Directory::open(&self.staged_path())
    }

    pub(super) fn releases(&self) -> PathBuf {
        self.root.join("releases")
    }

    pub(super) fn release(&self, version: &Version) -> PathBuf {
        self.releases().join(version.to_string())
    }

    pub(super) fn runner(&self, version: &Version) -> PathBuf {
        self.release(version).join(Name::Runner.file())
    }

    pub(super) fn launcher(&self) -> PathBuf {
        self.root.join("control").join(Name::Runner.file())
    }

    pub(super) fn current(&self) -> Result<Option<Version>, Error> {
        let target = match fs::read_link(self.root.join("current")) {
            Ok(target) => target,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Store),
        };
        let name = target.strip_prefix("releases").or(Err(Error::Store))?;
        let version = Version::parse(name.to_str().ok_or(Error::Store)?).or(Err(Error::Store))?;
        Ok(Some(version))
    }

    pub(super) fn activate(&self, version: &Version) -> Result<(), Error> {
        let root = Directory::open(&self.root)?;
        let temp = tempfile::tempdir_in(&self.root).or(Err(Error::Store))?;
        let link = temp.path().join("current");
        symlink(Path::new("releases").join(version.to_string()), &link).or(Err(Error::Store))?;
        let current = self.root.join("current");
        let exchange = || {
            renameat_with(CWD, &link, CWD, &current, RenameFlags::EXCHANGE).or(Err(Error::Store))
        };
        exchange()?;
        if let Err(error) = root.sync() {
            exchange()?;
            root.sync()?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn trial(&self, current: &Version) -> Result<Option<Trial>, Error> {
        let trial: Option<Trial> = Directory::open(&self.root)?.json(TRIAL_FILE, CONTROL_LIMIT)?;
        Ok(trial.filter(|trial| trial.version == *current))
    }

    pub(super) fn start_trial(
        &self,
        version: Version,
        previous: Version,
        attempted: bool,
    ) -> Result<(), Error> {
        let trial = Trial {
            version,
            previous,
            id: Uuid::new_v4(),
            attempted,
            confirmed: false,
        };
        self.save_trial(&trial)?;
        self.activate(&trial.version)
    }

    pub(super) fn save_trial(&self, trial: &Trial) -> Result<(), Error> {
        write_json(&self.root, TRIAL_FILE, trial)
    }

    pub(super) fn last_welcome(&self) -> Result<Option<Welcome>, Error> {
        Directory::open(&self.status_path())?.json(WELCOME_FILE, CONTROL_LIMIT)
    }

    pub(super) fn record_welcome(
        &self,
        running: &Version,
        accepted: Vec<ProtocolVersion>,
    ) -> Result<(), Error> {
        let current = self.current()?;
        if current.as_ref().is_some_and(|current| current != running) {
            return Err(Error::Store);
        }
        let status = self.status_path();
        let trial = self.trial(running)?;
        if let Some(trial) = &trial
            && !trial.confirmed
        {
            write_json(&status, CONFIRMATION_FILE, &trial.id)?;
        }
        write_json(
            &status,
            WELCOME_FILE,
            &Welcome {
                accepted,
                confirmed: trial.map(|trial| trial.id),
            },
        )
    }

    pub(super) fn confirmed(&self, trial: &Trial) -> Result<bool, Error> {
        if trial.confirmed {
            return Ok(true);
        }
        let status = Directory::open(&self.status_path())?;
        Ok(
            status.json::<Uuid>(CONFIRMATION_FILE, CONTROL_LIMIT)? == Some(trial.id)
                || status
                    .json::<Welcome>(WELCOME_FILE, CONTROL_LIMIT)?
                    .is_some_and(|welcome| welcome.confirmed == Some(trial.id)),
        )
    }

    pub(super) fn failed(&self, version: &Version) -> Result<bool, Error> {
        self.root
            .join("failed")
            .join(version.to_string())
            .try_exists()
            .or(Err(Error::Store))
    }

    pub(super) fn record_failure(&self, version: &Version) -> Result<(), Error> {
        let path = self.root.join("failed");
        fs::create_dir_all(&path).or(Err(Error::Store))?;
        write_json(&path, &version.to_string(), &())?;
        Directory::open(&self.root)?.sync()
    }

    pub(super) fn staged_versions(&self, current: &Version) -> Result<Vec<Version>, Error> {
        let mut versions = Vec::new();
        let stage = self.staging()?;
        for entry in fs::read_dir(self.staged_path()).or(Err(Error::Store))? {
            let name = entry.or(Err(Error::Store))?.file_name();
            let Some(version) = name.to_str().and_then(|name| Version::parse(name).ok()) else {
                continue;
            };
            if version.cmp_precedence(current) == Ordering::Greater
                && !self.failed(&version)?
                && stage.child(&version.to_string()).ok().flatten().is_some()
            {
                versions.push(version);
            }
        }
        versions.sort_unstable_by(|a, b| b.cmp(a));
        Ok(versions)
    }
}
