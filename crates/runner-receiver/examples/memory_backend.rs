//! Accept a runner over an in-process pipe and repair a refused tree delta.

use std::error::Error;
use std::io;
use std::sync::Arc;

use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::envelope::{EventEnvelope, EventHeader};
use runner_receiver::protocol::events::{BuiltinEvent, Event};
use runner_receiver::protocol::files::reports::{
    FileSnapshot, FilesChanged, RefreshReport, ReportPart, SnapshotReport, TreeReport,
};
use runner_receiver::protocol::handshake::{Hello, PROTOCOL_VERSION, Release};
use runner_receiver::protocol::ids::{
    CommandId, ProcessStartId, RootId, RunnerId, StreamId, ThreadId, TurnId,
};
use runner_receiver::protocol::sensitive::SensitiveString;
use runner_receiver::protocol::turn_events::{TurnCompleted, TurnContext, TurnEndState};
use runner_receiver::protocol::turns::TurnControl;
use runner_receiver::protocol::wire::{Count, PositiveCount, Timestamp};
use runner_receiver::transport::{Transport, stdio};
use runner_receiver::{
    Acceptance, MemoryStore, Received, Receiver, StoredEvent, WelcomeOptions, async_trait,
};
use tokio::io::{duplex, split};

struct LocalRunner {
    id: RunnerId,
}

#[async_trait]
impl Acceptance for LocalRunner {
    async fn accept(
        &self,
        hello: &Hello,
        bearer: Option<&SensitiveString>,
    ) -> Option<WelcomeOptions> {
        (hello.runner_id == self.id && bearer.is_none()).then(WelcomeOptions::default)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        runner_id: RunnerId::new("local-runner")?,
        stream_id: StreamId::new("example-stream")?,
        process_start_id: ProcessStartId::new("example-process")?,
        release: Release {
            version: "0.1.0".to_owned(),
            target: "x86_64-unknown-linux-gnu".to_owned(),
            features: Vec::new(),
        },
        agents: Vec::new(),
        roots: vec![RootId::new("repo")?],
        command_budget: None,
        notice_budget: None,
        stop_cancel: None,
        capabilities: Vec::new(),
        extensions: Vec::new(),
    };
    let (backend_pipe, runner_pipe) = duplex(4096);
    let (backend_input, backend_output) = split(backend_pipe);
    let (runner_input, runner_output) = split(runner_pipe);
    let store = Arc::new(MemoryStore::default());
    let runner_id = hello.runner_id.clone();
    let stream_id = hello.stream_id.clone();

    tokio::try_join!(
        backend(
            stdio::attach(backend_input, backend_output),
            store.clone(),
            LocalRunner {
                id: runner_id.clone()
            }
        ),
        runner(stdio::attach(runner_input, runner_output), hello),
    )?;

    let receipts = store.receipts(&runner_id, &stream_id)?;
    if receipts.len() != 3 {
        return Err(io::Error::other("expected three stored receipts").into());
    }
    println!(
        "Stored {} numbered receipts after replay and repair",
        receipts.len()
    );
    Ok(())
}

async fn backend(
    transport: Box<dyn Transport>,
    store: Arc<MemoryStore>,
    policy: LocalRunner,
) -> Result<(), Box<dyn Error>> {
    let mut receiver = Receiver::accept(transport, None, store, &policy).await?;
    println!(
        "Accepted runner at cursor {}",
        receiver.welcome().confirmed_through.get()
    );
    receiver
        .commands()
        .send(Command::Builtin(BuiltinCommand::Stop(TurnControl {
            command_id: CommandId::new("stop-example")?,
            thread_id: ThreadId::new("example-thread")?,
            turn_id: TurnId::new("example-turn")?,
        })))
        .await?;

    while let Some(notification) = receiver.next().await {
        if let Received::Event(delivery) = notification? {
            if delivery.ended_turn.is_some() {
                println!("Recorded the stopped turn");
            }
            match delivery.event {
                StoredEvent::Builtin(event)
                    if matches!(event.event, BuiltinEvent::FileSnapshot(_)) =>
                {
                    println!("Stored the replacement tree");
                }
                StoredEvent::Refused(marker) => {
                    println!("Stored a refusal for {}", marker.event_type)
                }
                _ => {}
            }
        }
    }
    Ok(())
}

async fn runner(transport: Box<dyn Transport>, hello: Hello) -> Result<(), Box<dyn Error>> {
    let root_id = RootId::new("repo")?;
    let stream_id = hello.stream_id.clone();
    transport.send(&Message::Hello(hello)).await?;
    if !matches!(receive(&*transport).await?, Message::Welcome(_)) {
        return Err(io::Error::other("expected welcome").into());
    }
    let Message::Command(Command::Builtin(BuiltinCommand::Stop(stop))) =
        receive(&*transport).await?
    else {
        return Err(io::Error::other("expected a typed stop command").into());
    };

    let ended = BuiltinEvent::TurnCompleted(TurnCompleted {
        turn: TurnContext {
            thread_id: stop.thread_id,
            turn_id: stop.turn_id,
        },
        state: TurnEndState::Stopped,
        duration_ms: Count::ZERO,
        files: Vec::new(),
        omitted_file_count: Count::ZERO,
        user_message_ids: Vec::new(),
        files_unavailable: None,
        end_reason: None,
    });
    let first = event(&stream_id, PositiveCount::ONE, ended)?;
    transport.send(&first).await?;
    confirm(&*transport, 1).await?;
    transport.send(&first).await?;
    confirm(&*transport, 1).await?;

    let delta = BuiltinEvent::FilesChanged(FilesChanged {
        root_id: root_id.clone(),
        revision: PositiveCount::new(2)?,
        changes: Vec::new(),
        omitted_entry_count: None,
    });
    transport
        .send(&event(&stream_id, PositiveCount::new(2)?, delta)?)
        .await?;
    confirm(&*transport, 2).await?;
    let Message::Command(Command::Builtin(BuiltinCommand::ReportRefresh(repair))) =
        receive(&*transport).await?
    else {
        return Err(io::Error::other("expected a full tree repair request").into());
    };
    if repair.report
        != (RefreshReport::Tree {
            root_id: root_id.clone(),
        })
    {
        return Err(io::Error::other("expected a full tree repair request").into());
    }

    let tree = BuiltinEvent::FileSnapshot(FileSnapshot {
        refresh_command_id: Some(repair.command_id),
        part: ReportPart {
            root_id,
            revision: PositiveCount::new(3)?,
            part_number: PositiveCount::ONE,
            part_count: PositiveCount::ONE,
        },
        report: SnapshotReport::Tree(TreeReport {
            entries: Vec::new(),
            omitted_entry_count: Count::ZERO,
        }),
    });
    transport
        .send(&event(&stream_id, PositiveCount::new(3)?, tree)?)
        .await?;
    confirm(&*transport, 3).await?;
    Ok(())
}

fn event(
    stream: &StreamId,
    number: PositiveCount,
    event: BuiltinEvent,
) -> Result<Message, Box<dyn Error>> {
    Ok(Message::Event(EventEnvelope {
        header: EventHeader {
            stream_id: stream.clone(),
            event_number: number,
            occurred_at: Timestamp::from_millis(0)?,
        },
        event: Event::Builtin(event),
    }))
}

async fn confirm(transport: &dyn Transport, expected: u64) -> Result<(), Box<dyn Error>> {
    if matches!(receive(transport).await?, Message::Confirm(confirm) if confirm.through_event_number.get() == expected)
    {
        Ok(())
    } else {
        Err(io::Error::other("expected a confirm at the stored cursor").into())
    }
}

async fn receive(transport: &dyn Transport) -> Result<Message, Box<dyn Error>> {
    let frame = transport
        .receive()
        .await?
        .ok_or_else(|| io::Error::other("runner connection closed"))?;
    Ok(frame.decode()?)
}
