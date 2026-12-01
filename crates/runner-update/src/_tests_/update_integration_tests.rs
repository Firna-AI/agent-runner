//! Integration scenarios using scratch installations and a signed loopback feed.

#[path = "retention_tests.rs"]
mod retention_tests;
#[path = "update_fixture.rs"]
mod update_fixture;

use std::fs;
use std::os::unix::fs::symlink;

use runner_core::Updater;
use runner_core::protocol::handshake::PROTOCOL_VERSION;
use semver::Version;
use serde_json::json;

use crate::{ApplyMode, ApplyStatus, CheckStatus, Error};

use self::update_fixture::{Fixture, NEW, NEW_VERSION, ORIGINAL, release};

#[tokio::test]
async fn stages_only_changed_downloads_and_rolls_back_an_unconfirmed_release() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    assert_eq!(updater.check_now().await, Ok(CheckStatus::AwaitingWelcome));
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(
        fixture.requests.lock().await.as_slice(),
        [
            "/feed/test-target/boat+org-skills/manifest.json",
            "/feed/test-target/boat+org-skills/manifest.json",
            "/feed/test-target/boat+org-skills/agent-runner"
        ],
    );
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Activated)
    );
    assert_eq!(fixture.active_binary(), NEW);
    assert_eq!(fixture.restarted().pending_confirmation().await, Ok(true));
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Unchanged)
    );
    assert_eq!(fixture.active_binary(), NEW);
    assert_eq!(
        updater.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Unchanged)
    );
    assert_eq!(fixture.active_binary(), NEW);
    let status = updater.install.status_path();
    fs::write(status.join("welcome.json"), b"{").unwrap();
    fs::write(status.join("trial-confirmation.json"), b"{").unwrap();
    let restarted = fixture.restarted();
    let pending = restarted.pending_confirmation().await;
    let staged = restarted.staged().await;
    assert_eq!(
        updater.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::RolledBack)
    );
    assert_eq!(pending, Ok(true));
    assert_eq!(staged, Ok(false));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(updater.check_now().await, Err(Error::FailedRelease));
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Unchanged)
    );
}

#[tokio::test]
async fn revalidates_staging_and_keeps_the_release_that_receives_welcome() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    let staged = fixture.staged_binary();
    let replacement = fixture.updater.install.staged_path().join("elsewhere");
    fs::write(&replacement, NEW).unwrap();
    fs::remove_file(&staged).unwrap();
    symlink(&replacement, &staged).unwrap();
    assert_eq!(updater.apply(ApplyMode::Manual).await, Err(Error::Part));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    fs::remove_file(&staged).unwrap();
    fs::write(staged, vec![0; NEW.len()]).unwrap();
    assert_eq!(updater.apply(ApplyMode::Manual).await, Err(Error::Part));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Activated)
    );
    let restarted = fixture.restarted();
    assert_eq!(restarted.pending_confirmation().await, Ok(true));
    restarted.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    let status = updater.install.status_path();
    let welcome: serde_json::Value =
        serde_json::from_slice(&fs::read(status.join("welcome.json")).unwrap()).unwrap();
    assert_eq!(welcome, json!({"accepted": [1]}));
    fs::remove_file(status.join("welcome.json")).unwrap();
    assert_eq!(restarted.pending_confirmation().await, Ok(false));
    assert_eq!(
        restarted.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Unchanged)
    );
    assert_eq!(fixture.active_binary(), NEW);
    fs::remove_dir_all(status).unwrap();
    assert_eq!(
        restarted.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::Unchanged)
    );
    assert_eq!(restarted.pending_confirmation().await, Ok(false));
    assert_eq!(fixture.active_binary(), NEW);
}

#[tokio::test]
async fn startup_keeps_current_when_the_replacement_store_cannot_be_opened() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));

    let releases = updater.install.releases();
    let existing = updater.install.root.join("existing-releases");
    fs::rename(&releases, &existing).unwrap();
    symlink(&existing, &releases).unwrap();

    assert_eq!(updater.apply(ApplyMode::Manual).await, Err(Error::Store));
    assert_eq!(
        updater.apply(ApplyMode::Startup).await,
        Ok(ApplyStatus::KeptCurrent(Error::Store))
    );
    assert_eq!(fixture.active_binary(), ORIGINAL);
}

#[tokio::test]
async fn startup_refuses_a_corrupt_trial_record() {
    let fixture = Fixture::new().await;
    let updater = &fixture.updater;
    fs::write(updater.install.root.join("trial.json"), b"{").unwrap();

    assert_eq!(updater.apply(ApplyMode::Startup).await, Err(Error::Store));
    assert_eq!(fixture.active_binary(), ORIGINAL);
}

#[tokio::test]
async fn refuses_incompatible_manifests_and_damaged_downloads_without_publishing() {
    let fixture = Fixture::new().await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    for (field, value, error) in [
        ("target", json!("other-target"), Error::BuildMismatch),
        ("features", json!(["boat"]), Error::BuildMismatch),
        ("protocolVersion", json!(2), Error::Protocol),
        ("version", json!("0.9.0"), Error::Downgrade),
    ] {
        let mut payload = release();
        payload[field] = value;
        fixture.serve_release(payload, NEW).await;
        assert_eq!(updater.check_now().await, Err(error), "{field}");
    }
    assert_eq!(fixture.requests.lock().await.len(), 4);
    fixture.serve_release(release(), b"short").await;
    assert_eq!(updater.check_now().await, Err(Error::Part));
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Unchanged)
    );
    assert_eq!(fixture.active_binary(), ORIGINAL);
}

#[tokio::test]
async fn a_forged_stage_receipt_does_not_confirm_the_active_trial() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Activated)
    );
    let trial = updater
        .install
        .trial(&Version::parse(NEW_VERSION).unwrap())
        .unwrap()
        .unwrap();
    let forged = serde_json::to_vec(&json!({"accepted": [1], "confirmed": trial.id})).unwrap();
    fs::write(updater.install.staged_path().join("welcome.json"), &forged).unwrap();
    let restarted = fixture.restarted();
    assert_eq!(restarted.pending_confirmation().await, Ok(true));
    fs::write(updater.install.status_path().join("welcome.json"), forged).unwrap();
    assert_eq!(restarted.pending_confirmation().await, Ok(true));
}

#[tokio::test]
async fn an_untrusted_higher_directory_cannot_mask_a_verified_stage() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    let untrusted = updater.install.staged_path().join("99.0.0");
    fs::create_dir(&untrusted).unwrap();
    fs::write(untrusted.join("manifest.json"), b"{}\n").unwrap();
    assert_eq!(
        updater.apply(ApplyMode::Manual).await,
        Ok(ApplyStatus::Activated)
    );
    assert_eq!(fixture.active_binary(), NEW);
}
