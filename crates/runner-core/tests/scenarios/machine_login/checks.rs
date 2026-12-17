//! Offer negotiation and connection-local login checks.

use std::sync::{Arc, Mutex};

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::handshake::{Capability, KnownCapability};
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::machine_login::{LoginCheck, LoginCheckReply};
use runner_core::protocol::replies::Reply;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentEvent, FakeDriver, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Received};
use tokio::sync::mpsc;

use crate::support::{
    Host, ScriptedDriver, begin_stdio_with, bounded, event, gateway_mut, read, ready, send,
    send_raw, turn, welcome,
};

use super::{LoginDriver, assert_failed, login, login_driver, machine_host, machine_turn};

#[tokio::test]
async fn turn_admission_uses_the_connection_hello_offers() {
    let mut offers = FakeDriver.offers();
    offers[0].login_kinds = vec![LoginKind::Token];
    let driver = Arc::new(LoginDriver {
        offers: Mutex::new(offers),
        start: Arc::new(FakeDriver),
        checks: None,
    });
    let host = machine_host(driver.clone());
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    assert_eq!(backend.hello().agents[0].login_kinds, [LoginKind::Token]);
    assert_eq!(backend.hello().agents[0].machine_login, None);
    ready(&mut backend).await;

    {
        let mut live = driver.offers.lock().unwrap();
        live[0].login_kinds = vec![LoginKind::ApiKey];
        live[0].machine_login = Some(login(true));
    }

    let mut offered = turn("gateway", "offered");
    offered.choice.agent = Agent::Claude;
    gateway_mut(&mut offered).login_kind = LoginKind::Token;
    send(&backend, BuiltinCommand::Turn(Box::new(offered.clone()))).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(start) if start.turn.turn_id == offered.turn_id
    ));
    loop {
        if matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
            if end.turn.turn_id == offered.turn_id)
        {
            break;
        }
    }

    let mut omitted = turn("gateway", "omitted");
    omitted.choice.agent = Agent::Claude;
    send(&backend, BuiltinCommand::Turn(Box::new(omitted.clone()))).await;
    assert_failed(event(&mut backend).await, &omitted, "agent_unavailable");

    let machine = machine_turn("offered-after-hello");
    send(&backend, BuiltinCommand::Turn(Box::new(machine.clone()))).await;
    assert_failed(event(&mut backend).await, &machine, "agent_unavailable");

    drop(backend);
    host.allow_reconnect();
    let reconnected = host.backend(store).await;
    assert_eq!(
        reconnected.hello().agents[0].login_kinds,
        [LoginKind::ApiKey]
    );
    assert_eq!(
        reconnected.hello().agents[0].machine_login,
        Some(login(true))
    );
    host.shutdown().await;
}

#[tokio::test]
async fn hello_offers_machine_login_capability_only_when_enabled() {
    for enabled in [false, true] {
        let host = Host::configured(
            Arc::new(MemoryDisk::default()),
            Services::default(),
            |settings| {
                if enabled {
                    settings.agents.machine_login = true;
                }
            },
        );
        let backend = host.backend(Arc::new(MemoryStore::default())).await;
        assert_eq!(
            backend
                .hello()
                .capabilities
                .contains(&Capability::Known(KnownCapability::MachineLogin)),
            enabled
        );
        host.shutdown().await;
    }
}

#[tokio::test]
async fn login_check_replies_and_refreshes_admission_and_reconnect_hello() {
    let (scripted, mut starts) = ScriptedDriver::new();
    let (checks, mut checking) = mpsc::unbounded_channel();
    let host = machine_host(login_driver(false, scripted, Some(checks)));
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    assert_eq!(backend.hello().agents[0].machine_login, Some(login(false)));
    ready(&mut backend).await;
    send(&backend, login_check()).await;
    let check = bounded(checking.recv()).await.unwrap();

    let before = machine_turn("before-check");
    send(&backend, BuiltinCommand::Turn(Box::new(before.clone()))).await;
    assert_failed(event(&mut backend).await, &before, "no_login");

    check.send(login(true)).unwrap();
    let reply = bounded(backend.next()).await;
    assert!(matches!(
        reply,
        Some(Ok(Received::Reply(Reply::LoginCheck(LoginCheckReply { command_id, machine_login }))))
            if command_id.as_str() == "refresh-login" && machine_login == Some(login(true))
    ));
    let after = machine_turn("after-check");
    send(&backend, BuiltinCommand::Turn(Box::new(after.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == after.turn_id
    ));

    drop(backend);
    host.allow_reconnect();
    let reconnected = host.backend(store).await;
    assert_eq!(
        reconnected.hello().agents[0].machine_login,
        Some(login(true))
    );
    host.shutdown().await;
}

#[tokio::test]
async fn codex_login_check_replies_without_calling_the_driver() {
    let (checks, mut checking) = mpsc::unbounded_channel();
    let host = machine_host(login_driver(false, Arc::new(FakeDriver), Some(checks)));
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let id = CommandId::new("codex-login").unwrap();
    let request = LoginCheck {
        command_id: id.clone(),
        agent: Agent::Codex,
    };
    send(&backend, BuiltinCommand::LoginCheck(request)).await;
    let reply = bounded(async {
        tokio::select! {
            biased;
            _ = checking.recv() => None,
            reply = backend.next() => reply,
        }
    })
    .await;
    assert!(
        matches!(
            reply,
            Some(Ok(Received::Reply(Reply::LoginCheck(LoginCheckReply {
                command_id,
                machine_login: None,
        })))) if command_id == id
        ),
        "expected an empty Codex status reply without a driver call"
    );
    assert!(matches!(
        checking.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn login_check_without_negotiated_capability_warns() {
    let host = machine_host(Arc::new(FakeDriver));
    let (reader, mut writer) = begin_stdio_with(&host, |hello| {
        let Message::Welcome(mut welcome) = welcome(hello, 0) else {
            panic!("expected welcome");
        };
        welcome.capabilities.clear();
        Message::Welcome(welcome)
    })
    .await;
    send_raw(&mut writer, login_check()).await;
    let message = read(&*reader).await;
    assert!(matches!(
        message,
        Some(Message::Event(envelope))
            if matches!(envelope.event, Event::Builtin(BuiltinEvent::RunnerWarning(ref warning))
                if warning.diagnostic.code.as_str() == "command_unavailable"
                    && warning.command_id.as_ref().is_some_and(|id| id.as_str() == "refresh-login"))
    ));
    host.shutdown().await;
}

fn login_check() -> BuiltinCommand {
    BuiltinCommand::LoginCheck(LoginCheck {
        command_id: CommandId::new("refresh-login").unwrap(),
        agent: Agent::Claude,
    })
}
