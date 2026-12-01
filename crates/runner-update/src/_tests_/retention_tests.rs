//! Release retention across upgrades and rollback.

use std::fs;

use runner_core::Updater;
use runner_core::protocol::handshake::PROTOCOL_VERSION;
use semver::Version;
use serde_json::json;

use crate::updater::ReleaseUpdater;
use crate::{ApplyMode, ApplyStatus, CheckStatus, Error};

use super::update_fixture::{Fixture, NEW, NEW_VERSION, release};

#[tokio::test]
async fn collects_obsolete_installs_before_copy_and_retains_the_rollback_release() {
    let fixture = Fixture::new().await;
    let updater = &fixture.updater;
    let install = &updater.install;
    let original = install.current().unwrap().unwrap();
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    stage(&fixture, updater, NEW_VERSION).await;
    assert_eq!(
        updater.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Activated)
    );

    let first = fixture.restarted();
    first.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    stage(&fixture, &first, "1.2.0").await;
    assert_eq!(
        first.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Activated)
    );

    let second = fixture.running("1.2.0");
    second.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    stage(&fixture, &second, "1.3.0").await;
    fs::write(install.staged_path().join("1.3.0/agent-runner"), b"corrupt").unwrap();
    let assembly = tempfile::tempdir_in(install.releases()).unwrap();
    assert_eq!(second.apply(ApplyMode::Manual).await, Err(Error::Part));
    assert!(!install.release(&original).exists());
    assert!(
        install
            .release(&Version::parse(NEW_VERSION).unwrap())
            .is_dir()
    );
    assert!(assembly.path().is_dir());

    assert_eq!(second.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(
        second.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Activated)
    );
    assert_eq!(
        second.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::RolledBack)
    );
    assert_eq!(install.current().unwrap(), Some(Version::new(1, 2, 0)));
    assert_eq!(fixture.active_binary(), NEW);
}

#[tokio::test]
async fn runner_collects_consumed_and_failed_staging_and_keeps_newer_versions_and_assemblies() {
    let fixture = Fixture::new().await;
    let updater = &fixture.updater;
    let install = &updater.install;
    let stage_path = install.staged_path();
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    stage(&fixture, updater, NEW_VERSION).await;
    assert_eq!(
        updater.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Activated)
    );

    let older = stage_path.join("1.0.0");
    let failed = stage_path.join("1.2.0");
    let newer = stage_path.join("1.3.0");
    for path in [&older, &failed, &newer] {
        fs::create_dir(path).unwrap();
    }
    install.record_failure(&Version::new(1, 2, 0)).unwrap();
    let assembly = tempfile::tempdir_in(&stage_path).unwrap();
    let partial = assembly.path().join("agent-runner");
    fs::write(&partial, b"in progress").unwrap();

    assert_eq!(
        fixture.restarted().check_now().await,
        Ok(CheckStatus::Current)
    );
    assert_eq!(
        (
            older.exists(),
            stage_path.join(NEW_VERSION).exists(),
            failed.exists(),
            newer.is_dir()
        ),
        (false, false, false, true)
    );
    assert_eq!(fs::read(partial).unwrap(), b"in progress");
}

async fn stage(fixture: &Fixture, updater: &ReleaseUpdater, version: &str) {
    let mut payload = release();
    payload["version"] = json!(version);
    fixture.serve_release(payload, NEW).await;
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
}
