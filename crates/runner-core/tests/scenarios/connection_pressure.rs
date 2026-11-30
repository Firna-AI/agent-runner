//! Confirmation validation and Stop while durable writes are stalled.

mod budget;
mod confirmations;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::ids::{CommandId, NoticeId, ThreadId};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::{Notice, SettingsCommand};
use runner_core::protocol::wire::Count;
use runner_core::{AgentEvent, Disk, DiskError, MemoryDisk, Services, async_trait};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::support::{
    Call, Host, ScriptedDriver, bounded, choice, control, read, send_raw, send_wire, turn, welcome,
};

struct DelayedReceipt {
    disk: MemoryDisk,
    entered: Semaphore,
    release: Semaphore,
    delayed: AtomicBool,
}

impl Default for DelayedReceipt {
    fn default() -> Self {
        Self {
            disk: MemoryDisk::default(),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
            delayed: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl Disk for DelayedReceipt {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        let receipt = br#""type":"notice.read""#;
        if bytes.windows(receipt.len()).any(|bytes| bytes == receipt)
            && !self.delayed.swap(true, Ordering::AcqRel)
        {
            self.entered.add_permits(1);
            self.release
                .acquire()
                .await
                .or(Err(DiskError::Write))?
                .forget();
        }
        self.disk.save(bytes).await
    }
}

#[tokio::test]
async fn stop_closes_the_agent_through_a_blocked_confirm_and_full_inbox_without_a_second_receipt() {
    let disk = Arc::new(DelayedReceipt::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        disk.clone(),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = host.stdio_pipe();
    let Some(Message::Hello(hello)) = read(&*reader).await else {
        panic!("expected hello")
    };
    let budget = hello.command_budget.unwrap().get();
    send_wire(&mut writer, welcome(&hello, 0)).await;
    for _ in 0..3 {
        assert!(matches!(read(&*reader).await, Some(Message::Event(_))));
    }
    let mut turn = turn("thread", "receipt-save");
    let notice_id = NoticeId::new("note-test").unwrap();
    turn.notices = Some(vec![Notice {
        id: notice_id.clone(),
        text: "note".into(),
    }]);
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    let Some(Message::Event(started)) = read(&*reader).await else {
        panic!("expected start")
    };
    assert!(matches!(
        started.event,
        Event::Builtin(BuiltinEvent::TurnStarted(_))
    ));
    agent.note_on_close(notice_id.clone()).await;
    agent.event(AgentEvent::InputConsumed {
        command_id: None,
        notices: vec![notice_id.clone()],
    });
    bounded(disk.entered.acquire()).await.unwrap().forget();
    send_wire(
        &mut writer,
        Message::Confirm(Confirm {
            stream_id: hello.stream_id,
            through_event_number: Count::new(started.header.event_number.get()).unwrap(),
        }),
    )
    .await;
    for index in 0..budget {
        send_raw(
            &mut writer,
            BuiltinCommand::Settings(SettingsCommand {
                command_id: CommandId::new(format!("waiting-{index}")).unwrap(),
                thread_id: ThreadId::new("other-thread").unwrap(),
                choice: choice(),
            }),
        )
        .await;
    }
    send_raw(
        &mut writer,
        BuiltinCommand::Stop(control("stop-during-receipt-save", &turn)),
    )
    .await;
    let closed = timeout(Duration::from_secs(2), agent.next_call()).await;
    assert!(
        matches!(closed, Ok(Some(Call::Close))),
        "Stop did not close the agent while its save was blocked"
    );
    disk.release.add_permits(1);
    writer.shutdown().await.unwrap();
    let mut receipts = Vec::new();
    let mut ends = Vec::new();
    while let Some(Message::Event(event)) = read(&*reader).await {
        match event.event {
            Event::Builtin(BuiltinEvent::NoticeRead(read)) => receipts.extend(read.notice_ids),
            Event::Builtin(BuiltinEvent::TurnCompleted(end)) => ends.push(end.state),
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(receipts, [notice_id]);
    assert_eq!(ends, [TurnEndState::Stopped]);
    host.wait().await;
}
