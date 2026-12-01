//! Gateway route validation through the shipped runner's command intake.

use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::handshake::Welcome;
use runner_core::protocol::wire::Count;
use runner_core::transport::{Transport, stdio};
use tempfile::TempDir;
use tokio::process::Command;
use tokio::time::timeout;

#[tokio::test]
async fn a_turn_with_an_unsupported_gateway_path_fails_as_invalid_command() {
    let directory = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let config = directory.path().join("runner.toml");
    let root = toml::Value::String(directory.path().display().to_string());
    std::fs::write(
        &config,
        format!(
            "[runner]\nid = 'revocation-test'\nstate_file = 'state.json'\n\
             [connection]\ntransport = 'stdio'\n\
             [[roots]]\nid = 'repo'\npath = {root}\n",
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-runner"))
        .args(["run", "--config"])
        .arg(config)
        .current_dir(directory.path())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let transport = stdio::attach(child.stdout.take().unwrap(), child.stdin.take().unwrap());

    let output = timeout(Duration::from_secs(10), async move {
        let Message::Hello(hello) = read(&*transport).await else {
            panic!("expected hello");
        };
        assert!(hello.agents.is_empty());
        transport
            .send(&Message::Welcome(Welcome {
                protocol_version: hello.protocol_version,
                accepted_protocol_versions: vec![hello.protocol_version],
                stream_id: hello.stream_id,
                confirmed_through: Count::ZERO,
                capabilities: Vec::new(),
                extensions: Vec::new(),
                tools: Vec::new(),
                command_budget: None,
                notice_budget: None,
                stop_cancel: None,
            }))
            .await
            .unwrap();
        loop {
            let Message::Event(event) = read(&*transport).await else {
                panic!("expected a startup event");
            };
            if event.event == Event::Builtin(BuiltinEvent::RunnerReady) {
                break;
            }
        }

        let turn = codec::decode(br#"{
            "type":"turn","commandId":"start","threadId":"thread","turnId":"unsupported-gateway",
            "choice":{"agent":"codex","model":"test-model","effort":"low","fast":false},
            "message":{"id":"message","text":"Test input"},
            "credential":{"gatewayUrl":"https://gateway.invalid/unsupported","token":"test-turn-token","loginKind":"api-key"}
        }"#)
        .unwrap();
        transport.send(&turn).await.unwrap();
        let Message::Event(event) = read(&*transport).await else {
            panic!("expected a numbered turn failure");
        };
        let Event::Builtin(BuiltinEvent::TurnFailed(end)) = event.event else {
            panic!("expected turn.failed for the unsupported gateway path");
        };
        assert_eq!(end.turn.thread_id.as_str(), "thread");
        assert_eq!(end.turn.turn_id.as_str(), "unsupported-gateway");
        assert_eq!(end.error.code.as_str(), "invalid_command");
        drop(transport);
        child.wait_with_output().await.unwrap()
    })
    .await
    .expect("runner stdio exchange stalled");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn read(transport: &dyn Transport) -> Message {
    transport
        .receive()
        .await
        .unwrap()
        .expect("runner closed stdout")
        .decode()
        .unwrap()
}
