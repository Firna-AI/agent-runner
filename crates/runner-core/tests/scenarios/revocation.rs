//! Turn termination revokes the credential even without a successful agent run.

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::MessageId;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::stop::{StopCancel, StopCancelResult};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::wire::PositiveCount;
use runner_core::revocation::{Revoker, Unavailable};
use runner_core::{AgentError, AgentEvent, MemoryDisk, Services, async_trait};
use runner_receiver::MemoryStore;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::support::{
    Host, ScriptedDriver, TOKEN, begin_stdio, bounded, builtin, control, event, gateway_mut, read,
    ready, send, send_line, send_raw, send_wire, turn,
};

use super::file_pressure::{HeldFiles, upload};

const GATEWAY: &str = "https://gateway.example/v1/model/codex";

struct Calls(mpsc::UnboundedSender<(String, SensitiveString)>);

#[async_trait]
impl Revoker for Calls {
    fn revocation_url(&self, gateway: &str) -> Result<String, Unavailable> {
        gateway
            .strip_suffix("/v1/model/codex")
            .map(|origin| format!("{origin}/v1/turn/revoke"))
            .ok_or(Unavailable)
    }

    async fn revoke(&self, gateway: &str, token: &SensitiveString) -> Result<(), Unavailable> {
        self.0.send((gateway.to_owned(), token.clone())).unwrap();
        Err(Unavailable)
    }
}

#[tokio::test]
async fn each_terminal_outcome_attempts_revocation_before_publishing_the_end() {
    let (driver, mut starts) = ScriptedDriver::new();
    let (calls, mut received) = mpsc::unbounded_channel();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            turn_revoker: Some(Arc::new(Calls(calls))),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    for id in ["finished", "stopped", "start-failed", "refused"] {
        let mut request = turn("thread", id);
        gateway_mut(&mut request).gateway_url = GATEWAY.to_owned();
        if id == "refused" {
            request.message.id = MessageId::new(TOKEN).unwrap();
        }
        send(&backend, BuiltinCommand::Turn(Box::new(request.clone()))).await;
        let result = match id {
            "start-failed" => {
                bounded(starts.recv())
                    .await
                    .unwrap()
                    .fail(AgentError::Failed);
                event(&mut backend).await
            }
            "refused" => event(&mut backend).await,
            _ => {
                let agent = bounded(starts.recv()).await.unwrap().connect();
                assert!(matches!(
                    event(&mut backend).await,
                    BuiltinEvent::TurnStarted(_)
                ));
                if id == "stopped" {
                    send(&backend, BuiltinCommand::Stop(control("stop", &request))).await;
                } else {
                    agent.event(AgentEvent::Idle);
                }
                event(&mut backend).await
            }
        };
        let (turn_id, outcome) = match result {
            BuiltinEvent::TurnCompleted(completed) => (
                completed.turn.turn_id,
                match completed.state {
                    TurnEndState::Finished => "finished".to_owned(),
                    TurnEndState::Stopped => "stopped".to_owned(),
                },
            ),
            BuiltinEvent::TurnFailed(failed) => {
                (failed.turn.turn_id, failed.error.code.as_str().to_owned())
            }
            other => panic!("expected a terminal event, got {other:?}"),
        };
        let expected = match id {
            "start-failed" => "agent_failed",
            "refused" => "invalid_command",
            _ => id,
        };
        assert_eq!(turn_id, request.turn_id);
        assert_eq!(outcome, expected);
        assert_eq!(
            received.try_recv(),
            Ok((
                GATEWAY.to_owned(),
                request.credential.gateway().unwrap().token.clone()
            )),
            "{id}"
        );
    }
    assert_eq!(received.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    host.shutdown().await;
}

#[tokio::test]
async fn a_turn_without_a_revoke_path_does_not_start() {
    assert_gateway_refusal("http://gateway.example/model", None, false).await;
}

#[tokio::test]
async fn shutdown_refuses_an_acknowledged_pending_turn_with_an_invalid_gateway() {
    let files = Arc::new(HeldFiles::default());
    let (calls, mut received) = mpsc::unbounded_channel();
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: files.clone(),
            turn_revoker: Some(Arc::new(Calls(calls))),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    send_raw(&mut writer, upload("thread")).await;
    bounded(files.entered.notified()).await;
    let mut target = turn("thread", "invalid-gateway");
    gateway_mut(&mut target).gateway_url = "https://gateway.example/unsupported".into();
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(target.clone()))).await;
    send_wire(
        &mut writer,
        Message::StopCancel(StopCancel {
            request: PositiveCount::ONE,
            stop: control("stop", &target),
        }),
    )
    .await;
    assert_eq!(
        read(&*reader).await,
        Some(Message::StopCancelResult(StopCancelResult {
            request: PositiveCount::ONE,
            known: true,
        }))
    );

    writer.shutdown().await.unwrap();
    let end = builtin(&*reader).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnFailed(end)
            if end.error.code.as_str() == "invalid_command"
                && end.turn.thread_id == target.thread_id && end.turn.turn_id == target.turn_id
                && end.user_message_ids == [target.message.id]),
        "expected invalid_command at shutdown, got {end:?}"
    );
    assert_eq!(read(&*reader).await, None);
    host.wait().await;
    assert_eq!(received.try_recv().ok(), None);
    assert!(starts.try_recv().is_err());
}

#[tokio::test]
async fn a_turn_with_an_invalid_git_credential_url_does_not_start() {
    for endpoint in [
        "http://localhost/v1/git/credential?",
        "http://{gateway}/v1/git/credential",
    ] {
        assert_gateway_refusal(GATEWAY, Some(endpoint), true).await;
    }
}

#[tokio::test]
async fn permissive_revokers_cannot_admit_an_invalid_model_gateway() {
    assert_gateway_refusal("ftp://gateway.example/v1/model/codex", None, false).await;
}

async fn assert_gateway_refusal(gateway: &str, git: Option<&str>, revokes: bool) {
    let (driver, mut starts) = ScriptedDriver::new();
    let (calls, mut received) = mpsc::unbounded_channel();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            turn_revoker: Some(Arc::new(Calls(calls))),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let mut request = turn("thread", "invalid-gateway");
    let credential = gateway_mut(&mut request);
    credential.gateway_url = gateway.to_owned();
    credential.git_credential_url = git.map(str::to_owned);
    send(&backend, BuiltinCommand::Turn(Box::new(request.clone()))).await;

    let result = bounded(async {
        tokio::select! {
            start = starts.recv() => Err(start.unwrap().request.turn.turn_id.clone()),
            end = event(&mut backend) => Ok(end),
        }
    })
    .await;
    assert!(
        matches!(&result, Ok(BuiltinEvent::TurnFailed(end))
        if end.error.code.as_str() == "invalid_command"
            && end.turn.turn_id == request.turn_id
            && end.user_message_ids == [request.message.id]),
        "{result:?}"
    );
    let expected = if revokes {
        Ok((
            GATEWAY.to_owned(),
            request.credential.gateway().unwrap().token.clone(),
        ))
    } else {
        Err(mpsc::error::TryRecvError::Empty)
    };
    assert_eq!(received.try_recv(), expected);
    host.shutdown().await;
}

#[tokio::test]
async fn duplicate_gateway_fields_keep_the_token_out_of_the_terminal_event() {
    let disk = Arc::new(MemoryDisk::default());
    let host = Host::spawn(disk.clone(), Services::default());
    let (reader, mut writer) = begin_stdio(&host).await;
    let bad = format!(
        r#"{{"type":"turn","commandId":"malformed-gateway","threadId":"thread-{TOKEN}","turnId":"turn","credential":{{"token":"{TOKEN}","gatewayUrl":"{GATEWAY}","gatewayUrl":"{GATEWAY}"}}}}"#,
    );
    send_line(&mut writer, bad.as_bytes()).await;
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "invalid_command"
    ));
    let saved = runner_core::Disk::load(&*disk).await.unwrap().unwrap();
    assert!(
        !saved
            .windows(TOKEN.len())
            .any(|bytes| bytes == TOKEN.as_bytes())
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}
