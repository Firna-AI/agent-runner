//! Machine turn admission, termination, and freedom from gateway credentials.

mod checks;

use std::slice::from_ref;
use std::sync::{Arc, Mutex};

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::credentials::TurnCredential;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::machine_login::MachineLogin;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::{Agent, TurnCommand};
use runner_core::revocation::{Revoker, Unavailable};
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentSession, AgentStart, FakeDriver, MemoryDisk,
    Services, async_trait,
};
use runner_receiver::MemoryStore;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::support::{
    Host, ScriptedDriver, TOKEN, begin_stdio, bounded, builtin, event, ready, send, send_line, turn,
};

#[tokio::test]
async fn machine_turn_requires_claude_and_a_machine_offer() {
    let without_status = FakeDriver.offers();
    let mut claude_only = vec![without_status[0].clone()];
    claude_only[0].machine_login = Some(login(true));
    let mut codex_only = vec![without_status[1].clone()];
    codex_only[0].machine_login = Some(login(true));
    for (enabled, agent, offers) in [
        (false, Agent::Claude, claude_only),
        (true, Agent::Claude, without_status),
        (true, Agent::Claude, codex_only.clone()),
        (true, Agent::Codex, codex_only),
    ] {
        let driver = Arc::new(LoginDriver {
            offers: Mutex::new(offers),
            start: Arc::new(FakeDriver),
            checks: None,
        });
        let host = Host::configured(
            Arc::new(MemoryDisk::default()),
            Services {
                driver,
                ..Services::default()
            },
            |settings| settings.agents.machine_login = enabled,
        );
        let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
        assert_eq!(backend.hello().agents[0].machine_login, None);
        ready(&mut backend).await;
        let mut request = machine_turn("unavailable");
        request.choice.agent = agent;
        send(&backend, BuiltinCommand::Turn(Box::new(request.clone()))).await;
        assert_failed(event(&mut backend).await, &request, "agent_unavailable");
        host.shutdown().await;
    }
}

#[tokio::test]
async fn machine_turn_when_logged_out_ends_no_login() {
    let host = machine_host(login_driver(false, Arc::new(FakeDriver), None));
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let request = machine_turn("logged-out");
    send(&backend, BuiltinCommand::Turn(Box::new(request.clone()))).await;
    assert_failed(event(&mut backend).await, &request, "no_login");
    host.shutdown().await;
}

#[tokio::test]
async fn machine_turn_runs_without_gateway_credentials() {
    let (scripted, mut starts) = ScriptedDriver::new();
    let driver = login_driver(true, scripted, None);
    driver.offers.lock().unwrap()[0].login_kinds.clear();
    let (services, mut revocations) = with_revoker(driver);
    let filter = services.filter.clone();
    let host = Host::configured(Arc::new(MemoryDisk::default()), services, |settings| {
        settings.agents.machine_login = true;
    });
    let (reader, mut writer) = begin_stdio(&host).await;
    let request = machine_turn("logged-in");
    let wire = with_gateway_fields(&request);
    send_line(&mut writer, &serde_json::to_vec(&wire).unwrap()).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(start.request.credential, TurnCredential::Machine);
    assert!(start.request.git_credential_config().is_none());
    let agent = start.connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == request.turn_id
            && end.state == TurnEndState::Finished
    ));
    assert_eq!(filter.text(TOKEN).unwrap(), TOKEN);
    assert_eq!(
        revocations.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    );
    host.shutdown().await;
}

#[tokio::test]
async fn malformed_machine_turn_ignores_gateway_hints() {
    let (services, mut revocations) = with_revoker(Arc::new(FakeDriver));
    let filter = services.filter.clone();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let (reader, mut writer) = begin_stdio(&host).await;
    let request = machine_turn("malformed");
    let mut wire = with_gateway_fields(&request);
    wire["choice"] = Value::Null;
    send_line(&mut writer, &serde_json::to_vec(&wire).unwrap()).await;
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnFailed(end) if end.turn.turn_id == request.turn_id
            && end.error.code.as_str() == "invalid_command" && end.user_message_ids.is_empty()
    ));
    assert_eq!(filter.text(TOKEN).unwrap(), TOKEN);
    assert_eq!(
        revocations.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    );
    host.shutdown().await;
}

#[tokio::test]
async fn machine_turn_driver_no_login_ends_no_login() {
    let (scripted, mut starts) = ScriptedDriver::new();
    let host = machine_host(login_driver(true, scripted, None));
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let request = machine_turn("driver-no-login");
    send(&backend, BuiltinCommand::Turn(Box::new(request.clone()))).await;
    bounded(starts.recv())
        .await
        .unwrap()
        .fail(AgentError::NoLogin);
    assert_failed(event(&mut backend).await, &request, "no_login");
    host.shutdown().await;
}

fn login(logged_in: bool) -> MachineLogin {
    MachineLogin {
        logged_in,
        ..MachineLogin::default()
    }
}

fn machine_turn(id: &str) -> TurnCommand {
    let mut request = turn("machine-thread", id);
    request.choice.agent = Agent::Claude;
    request.credential = TurnCredential::Machine;
    request
}

fn with_gateway_fields(request: &TurnCommand) -> Value {
    let mut wire = serde_json::to_value(BuiltinCommand::Turn(Box::new(request.clone()))).unwrap();
    wire["credential"] = json!({
        "loginKind": "machine",
        "token": TOKEN,
        "gatewayUrl": "https://gateway.example/v1/model/claude",
        "gitCredentialUrl": "https://gateway.example/v1/git/credential"
    });
    wire
}

fn assert_failed(event: BuiltinEvent, request: &TurnCommand, code: &str) {
    let BuiltinEvent::TurnFailed(end) = event else {
        panic!("expected a failed turn, got {event:?}");
    };
    assert_eq!(end.turn.turn_id, request.turn_id);
    assert_eq!(end.user_message_ids, from_ref(&request.message.id));
    assert_eq!(end.error.code.as_str(), code);
    let message = match code {
        "no_login" => "The agent program has no working login.",
        "agent_unavailable" => "The runner did not offer this agent and login kind.",
        _ => panic!("unexpected failure code"),
    };
    assert_eq!(end.error.message, message);
}

type Checks = mpsc::UnboundedSender<oneshot::Sender<MachineLogin>>;

struct LoginDriver {
    offers: Mutex<Vec<AgentOffer>>,
    start: Arc<dyn AgentDriver>,
    checks: Option<Checks>,
}

#[async_trait]
impl AgentDriver for LoginDriver {
    fn offers(&self) -> Vec<AgentOffer> {
        self.offers.lock().unwrap().clone()
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        self.start.start(request).await
    }

    async fn check_machine_login(&self, agent: Agent) -> Option<MachineLogin> {
        let (send, receive) = oneshot::channel();
        self.checks.as_ref()?.send(send).ok()?;
        let status = receive.await.ok()?;
        let mut offers = self.offers.lock().unwrap();
        offers
            .iter_mut()
            .find(|offer| offer.agent == agent)?
            .machine_login = Some(status.clone());
        Some(status)
    }
}

fn login_driver(
    logged_in: bool,
    start: Arc<dyn AgentDriver>,
    checks: Option<Checks>,
) -> Arc<LoginDriver> {
    let mut offers = FakeDriver.offers();
    offers[0].machine_login = Some(login(logged_in));
    Arc::new(LoginDriver {
        offers: Mutex::new(offers),
        start,
        checks,
    })
}

fn machine_host(driver: Arc<dyn AgentDriver>) -> Host {
    Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
        |settings| settings.agents.machine_login = true,
    )
}

struct Revocations(mpsc::UnboundedSender<()>);

#[async_trait]
impl Revoker for Revocations {
    fn revocation_url(&self, gateway: &str) -> Result<String, Unavailable> {
        Ok(gateway.to_owned())
    }

    async fn revoke(&self, _: &str, _: &SensitiveString) -> Result<(), Unavailable> {
        self.0.send(()).unwrap();
        Ok(())
    }
}

fn with_revoker(driver: Arc<dyn AgentDriver>) -> (Services, mpsc::UnboundedReceiver<()>) {
    let (send, receive) = mpsc::unbounded_channel();
    (
        Services {
            driver,
            turn_revoker: Some(Arc::new(Revocations(send))),
            ..Services::default()
        },
        receive,
    )
}
