//! Command grants cover the report backlog across connections.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::handshake::Hello;
use runner_core::protocol::ids::StreamId;
use runner_core::protocol::stats::StatsUpdated;
use runner_core::protocol::wire::{Count, Timestamp};
use runner_core::transport::Transport;
use runner_core::{
    Error, MemoryDisk, RootSettings, ServiceError, Services, StatsReader, async_trait,
};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::support::{
    Host, begin_stdio_with, bounded, builtin, control, read, send_raw, send_wire, stats, turn,
    welcome,
};

use super::super::file_pressure::{HeldFiles, upload};

struct PausedReport {
    samples: AtomicUsize,
    entered: Semaphore,
    release: Semaphore,
}

#[async_trait]
impl StatsReader for PausedReport {
    async fn read(
        &self,
        roots: &[RootSettings],
        at: Timestamp,
    ) -> Result<StatsUpdated, ServiceError> {
        if self.samples.fetch_add(1, Ordering::Relaxed) == 1 {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        }
        Services::default().stats.read(roots, at).await
    }
}

#[tokio::test]
async fn report_jobs_use_the_budget_until_dequeued_even_across_reconnect() {
    let (host, paused) = paused_report_host();
    let old = host.pipe();
    let hello = offer(&*old, 32).await;
    old.send(&accept(&hello)).await.unwrap();
    for _ in 0..3 {
        builtin(&*old).await;
    }
    old.send(&Message::Command(Command::Builtin(stats("held"))))
        .await
        .unwrap();
    bounded(paused.entered.acquire()).await.unwrap().forget();
    assert_eq!(grant(&*old).await, 1);
    for index in 0..32 {
        old.send(&Message::Command(Command::Builtin(stats(&format!(
            "queued-{index}"
        )))))
        .await
        .unwrap();
    }
    // This frame follows every queued command and makes the link reconnect.
    old.send(&Message::Confirm(Confirm {
        stream_id: StreamId::new("other-stream").unwrap(),
        through_event_number: Count::ZERO,
    }))
    .await
    .unwrap();
    while read(&*old).await.is_some() {}
    host.allow_reconnect();
    let next = host.pipe();
    let hello = offer(&*next, 0).await;
    next.send(&accept(&hello)).await.unwrap();
    paused.release.add_permits(1);
    let mut renewed = 0;
    while renewed < 32 {
        renewed += grant(&*next).await;
    }
    assert_eq!(renewed, 32);
    host.shutdown().await;
}

#[tokio::test]
async fn an_ordinary_command_over_the_budget_closes_the_connection() {
    for negotiates in [true, false] {
        let (host, paused) = paused_report_host();
        let (reader, mut writer) = host.stdio_pipe();
        let hello = offer(&*reader, 32).await;
        let welcome = if negotiates {
            accept(&hello)
        } else {
            welcome(&hello, 0)
        };
        send_wire(&mut writer, welcome).await;
        for _ in 0..3 {
            builtin(&*reader).await;
        }
        send_raw(&mut writer, stats("held")).await;
        bounded(paused.entered.acquire()).await.unwrap().forget();
        if negotiates {
            assert_eq!(grant(&*reader).await, 1);
        }
        for index in 0..=32 {
            send_raw(&mut writer, stats(&format!("queued-{index}"))).await;
        }
        writer.shutdown().await.unwrap();
        let result = host.result().await;
        assert!(
            matches!(result, Err(Error::CommandBudget)),
            "negotiates={negotiates}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_stop_for_an_unknown_turn_cannot_add_work_to_a_full_queue() {
    let (host, paused) = paused_report_host();
    let (reader, mut writer) = host.stdio_pipe();
    let hello = offer(&*reader, 32).await;
    send_wire(&mut writer, accept(&hello)).await;
    for _ in 0..3 {
        builtin(&*reader).await;
    }
    send_raw(&mut writer, stats("held")).await;
    bounded(paused.entered.acquire()).await.unwrap().forget();
    assert_eq!(grant(&*reader).await, 1);
    for index in 0..32 {
        send_raw(&mut writer, stats(&format!("queued-{index}"))).await;
    }
    send_raw(
        &mut writer,
        BuiltinCommand::Stop(control("unknown-stop", &turn("unknown", "turn"))),
    )
    .await;
    writer.shutdown().await.unwrap();
    assert!(matches!(host.result().await, Err(Error::CommandBudget)));
}

#[tokio::test]
async fn a_legacy_stop_retry_does_not_take_a_slot_in_a_full_queue() {
    let target = turn("thread", "unknown");
    assert_repeat_on_full_queue(BuiltinCommand::Stop(control("stop-0", &target))).await;
}

#[tokio::test]
async fn a_repeated_upload_does_not_take_a_slot_in_a_full_queue() {
    assert_repeat_on_full_queue(upload("thread")).await;
}

async fn assert_repeat_on_full_queue(repeated: BuiltinCommand) {
    let files = Arc::new(HeldFiles::default());
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            files: files.clone(),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let (_reader, mut writer) = begin_stdio_with(&host, |hello| {
        let Message::Welcome(mut accepted) = welcome(hello, 0) else {
            unreachable!();
        };
        accepted.stop_cancel = None;
        Message::Welcome(accepted)
    })
    .await;
    send_raw(&mut writer, upload("thread")).await;
    bounded(files.entered.notified()).await;
    let target = turn("thread", "unknown");
    for index in 0..31 {
        let stop = control(&format!("stop-{index}"), &target);
        send_raw(&mut writer, BuiltinCommand::Stop(stop)).await;
    }
    send_raw(&mut writer, repeated).await;
    writer.shutdown().await.unwrap();
    let result = host.result().await;
    assert!(matches!(result, Ok(())), "{result:?}");
}

fn paused_report_host() -> (Host, Arc<PausedReport>) {
    let paused = Arc::new(PausedReport {
        samples: AtomicUsize::new(0),
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
    });
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            stats: paused.clone(),
            ..Services::default()
        },
    );
    (host, paused)
}

fn accept(hello: &Hello) -> Message {
    let Message::Welcome(mut welcome) = welcome(hello, 0) else {
        unreachable!();
    };
    welcome.command_budget = hello.command_budget;
    Message::Welcome(welcome)
}

async fn offer(transport: &dyn Transport, expected: u64) -> Hello {
    let frame = bounded(transport.receive()).await.unwrap().unwrap();
    let value: Value = serde_json::from_slice(frame.as_bytes()).unwrap();
    assert_eq!(value["commandBudget"].as_u64(), Some(expected));
    let Message::Hello(hello) = frame.decode().unwrap() else {
        panic!("expected hello");
    };
    hello
}

async fn grant(transport: &dyn Transport) -> u64 {
    loop {
        let frame = bounded(transport.receive()).await.unwrap().unwrap();
        let value: Value = serde_json::from_slice(frame.as_bytes()).unwrap();
        if value["type"] == "command.budget" {
            return value["commands"].as_u64().unwrap();
        }
        assert_eq!(value["type"], "event");
    }
}
