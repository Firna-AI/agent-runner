//! Store multipart attachments atomically through the file service.

mod support;

use std::fs;

use runner_core::file_service::AttachmentKind;
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, CommandId, ThreadId};
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::{FileReporter, ServiceError};
use runner_files::Files;
use tempfile::tempdir;

use support::config;

#[tokio::test]
async fn attachment_parts_publish_once_and_can_resolve_after_restart() {
    let temp = tempdir().unwrap();
    let mut settings = config(temp.path());
    settings.files.context_folder = true;
    let files = Files::new(&settings);
    let id = AttachmentId::new("image_1").unwrap();
    let thread = ThreadId::new("thread").unwrap();
    let part = |number, data: &str| AttachmentPut {
        command_id: CommandId::new(format!("part-{number}")).unwrap(),
        thread_id: thread.clone(),
        attachment_id: id.clone(),
        name: "../../diagram.png".into(),
        media_type: "image/png".into(),
        size_bytes: Count::new(4).unwrap(),
        part_number: PositiveCount::new(number).unwrap(),
        part_count: PositiveCount::new(2).unwrap(),
        data: data.into(),
    };
    assert!(files.capabilities().contains(&KnownCapability::Attachments));
    let store = files.operations();
    let result = store.attachment_put(part(2, "Y2Q=")).await;
    assert_eq!(result, Err(ServiceError));
    let final_path = temp
        .path()
        .canonicalize()
        .unwrap()
        .join(".context/attachments/image_1/diagram.png");
    assert_eq!(store.attachment_put(part(1, "YWI=")).await, Ok(()));
    assert!(!final_path.exists());
    assert_eq!(
        store.attachment_put(part(2, "Yw==")).await,
        Err(ServiceError)
    );
    assert!(!final_path.exists());
    assert_eq!(store.attachment_put(part(1, "YWI=")).await, Ok(()));
    assert_eq!(store.attachment_put(part(2, "Y2Q=")).await, Ok(()));
    assert_eq!(store.attachment_put(part(1, "eno=")).await, Ok(()));
    assert_eq!(fs::read(&final_path).unwrap(), b"abcd");
    let restarted = Files::new(&settings);
    let found = restarted
        .operations()
        .attachments(&thread, std::slice::from_ref(&id))
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, final_path);
    assert_eq!(found[0].kind, AttachmentKind::CodexImage);
    fs::write(&final_path, b"truncated").unwrap();
    let store = restarted.operations();
    assert_eq!(store.attachment_put(part(1, "YWI=")).await, Ok(()));
    assert!(!final_path.exists());
    assert_eq!(store.attachment_put(part(2, "Y2Q=")).await, Ok(()));
    assert_eq!(fs::read(&final_path).unwrap(), b"abcd");
    let wrong_thread = ThreadId::new("other").unwrap();
    assert!(matches!(
        restarted
            .operations()
            .attachments(&wrong_thread, &[id])
            .await,
        Err(ServiceError)
    ));
}
