//! Turn admission checks note receipts confirmed while commands are queued.

use std::sync::Arc;

use runner_protocol::codec::{self, Message};
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::handshake::{Release, Welcome};
use runner_protocol::ids::{NoticeId, StreamId};
use runner_protocol::turns::{Notice, TurnCommand};
use runner_protocol::wire::{Count, Timestamp};
use serde_json::json;
use tokio::sync::mpsc;
use unimock::{MockFn, Unimock, matching};

use crate::disk::MemoryDisk;
use crate::link::Negotiated;
use crate::secrets::{HelperCommands, Tools};
use crate::services::{Clock, ClockMock, Services};
use crate::state::{GuardKey, Journal};

use super::Shared;
use super::end::End;
use super::hello::HelloStartup;
use super::intake::Intake;
use super::steering::Inputs;
use super::update::UpdateRun;

#[tokio::test]
async fn admission_omits_a_note_confirmed_while_the_turn_is_queued() {
    let stream = StreamId::new("stream").unwrap();
    let clock = Arc::new(Unimock::new(
        ClockMock::now
            .each_call(matching!())
            .answers(&|_| Ok(Timestamp::from_millis(12).unwrap())),
    ));
    let at = clock.now().unwrap();
    let journal = Journal::open(Arc::new(MemoryDisk::default()), stream.clone())
        .await
        .unwrap();
    journal
        .welcome(stream.clone(), Count::ZERO, at)
        .await
        .unwrap();
    let settings = serde_json::from_value(json!({
        "runner": {"id": "fixture", "state_file": "unused"},
        "roots": []
    }))
    .unwrap();
    let services = Services {
        clock,
        ..Services::default()
    };
    let shared = Shared {
        journal,
        update: UpdateRun::start(&settings, &*services.updater)
            .await
            .unwrap(),
        settings: Arc::new(settings),
        services,
        tools: Tools::new(HelperCommands::new("unused".into()), "unused".into()),
        turn_credentials: Default::default(),
        commands: Default::default(),
    };
    let hello = HelloStartup::new(
        &shared,
        Release {
            version: "1.0.0".into(),
            target: "test".into(),
            features: Vec::new(),
        },
    )
    .unwrap()
    .connection_hello(
        stream.clone(),
        shared.services.driver.offers(),
        Count::ZERO,
        Count::ZERO,
    );
    let negotiated = Negotiated::new(
        &hello,
        Welcome {
            protocol_version: hello.protocol_version,
            accepted_protocol_versions: vec![hello.protocol_version],
            stream_id: stream.clone(),
            confirmed_through: Count::ZERO,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            tools: Vec::new(),
            command_budget: None,
            notice_budget: None,
            stop_cancel: None,
        },
        false,
        mpsc::channel(1).0,
        mpsc::channel(1).0,
    )
    .unwrap();
    let read = note("read-note");
    let unread = note("unread-note");
    let mut first = shared
        .prepare(turn("first", vec![read.clone()]), &negotiated, None)
        .await
        .unwrap()
        .unwrap();
    let mut inputs = Inputs::new(
        &mut first.initial,
        Arc::new(Intake::new(mpsc::unbounded_channel().0)),
    );
    let queued = turn("next", vec![read.clone(), unread.clone()]);
    let _pin = shared
        .journal
        .pin_guards(vec![GuardKey::Notice(
            queued.thread_id.clone(),
            read.id.clone(),
        )])
        .unwrap();
    inputs
        .consumed(&shared, &first.turn, None, vec![read.id])
        .await
        .unwrap();
    shared
        .finish(first.turn, End::Stopped, None, None)
        .await
        .unwrap();
    let through = Count::new(2).unwrap();
    shared
        .journal
        .confirm(stream, through, through)
        .await
        .unwrap();

    let next = shared
        .prepare(queued, &negotiated, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.initial.notices, vec![unread]);
}

fn turn(id: &str, notices: Vec<Notice>) -> TurnCommand {
    let bytes = serde_json::to_vec(&json!({
        "type": "turn",
        "commandId": id,
        "threadId": "thread",
        "turnId": id,
        "choice": {"agent": "codex", "model": "test", "effort": "low", "fast": false},
        "message": {"id": id, "text": "test"},
        "credential": {"gatewayUrl": "https://example.invalid", "token": "sample", "loginKind": "api-key"},
        "notices": notices
    }))
    .unwrap();
    let Message::Command(Command::Builtin(BuiltinCommand::Turn(command))) =
        codec::decode(&bytes).unwrap()
    else {
        panic!("expected a turn command");
    };
    *command
}

fn note(id: &str) -> Notice {
    Notice {
        id: NoticeId::new(id).unwrap(),
        text: "Fixture note".to_owned(),
    }
}
