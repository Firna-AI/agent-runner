//! Idle update readiness while a reconnect commits a newer welcome.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::codec::Message;
use runner_core::protocol::handshake::ProtocolVersion;
use runner_core::protocol::wire::PositiveCount;
use runner_core::{
    Disk, DiskError, MemoryDisk, ServiceError, Services, UpdateError, Updater, async_trait,
};
use tokio::sync::{Semaphore, mpsc};

use crate::support::{Host, bounded, builtin, read, welcome};

use super::{ManualClock, take_timer, timer};

struct HeldSave {
    disk: MemoryDisk,
    hold: AtomicBool,
    entered: Semaphore,
    release: Semaphore,
}

#[async_trait]
impl Disk for HeldSave {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if self.hold.swap(false, Ordering::Relaxed) {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        }
        self.disk.save(bytes).await
    }
}

struct UpdateReadiness {
    staged: mpsc::UnboundedSender<()>,
    accepted: mpsc::UnboundedSender<Vec<ProtocolVersion>>,
}

#[async_trait]
impl Updater for UpdateReadiness {
    fn available(&self) -> bool {
        true
    }

    async fn check(&self) -> Result<(), ServiceError> {
        Ok(())
    }

    async fn welcome(&self, accepted: &[ProtocolVersion]) -> Result<(), UpdateError> {
        self.accepted.send(accepted.to_vec()).unwrap();
        Ok(())
    }

    async fn staged(&self) -> Result<bool, UpdateError> {
        self.staged.send(()).unwrap();
        Ok(false)
    }
}

#[tokio::test]
async fn a_new_welcome_blocks_idle_readiness_until_its_protocols_are_recorded() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (staged, mut readiness) = mpsc::unbounded_channel();
    let (accepted, mut protocols) = mpsc::unbounded_channel();
    let disk = Arc::new(HeldSave {
        disk: MemoryDisk::default(),
        hold: AtomicBool::new(false),
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
    });
    let host = Host::with_clock(
        disk.clone(),
        Services {
            updater: Arc::new(UpdateReadiness { staged, accepted }),
            ..Services::default()
        },
        Some(Arc::new(ManualClock(clock))),
        |_| {},
    );
    let first = host.pipe();
    let Some(Message::Hello(hello)) = read(&*first).await else {
        panic!("expected hello")
    };
    let Message::Welcome(mut initial) = welcome(&hello, 0) else {
        panic!("expected welcome")
    };
    let other = ProtocolVersion::new(PositiveCount::new(2).unwrap());
    initial.accepted_protocol_versions.push(other);
    bounded(first.send(&Message::Welcome(initial)))
        .await
        .unwrap();
    assert_eq!(
        bounded(protocols.recv()).await,
        Some(vec![hello.protocol_version, other])
    );
    for _ in 0..3 {
        builtin(&*first).await;
    }
    let idle = take_timer(&mut timers, 120).await;
    drop(first);
    timer(&mut timers, 1).await.send(()).unwrap();

    let second = host.pipe();
    let Some(Message::Hello(hello)) = read(&*second).await else {
        panic!("expected hello")
    };
    disk.hold.store(true, Ordering::Relaxed);
    bounded(second.send(&welcome(&hello, 3))).await.unwrap();
    bounded(disk.entered.acquire()).await.unwrap().forget();
    idle.fire.send(()).unwrap();
    bounded(idle.observed).await.unwrap();
    assert_eq!(readiness.try_recv(), Err(mpsc::error::TryRecvError::Empty));

    disk.release.add_permits(1);
    assert_eq!(
        bounded(protocols.recv()).await,
        Some(vec![hello.protocol_version])
    );
    host.shutdown().await;
}
