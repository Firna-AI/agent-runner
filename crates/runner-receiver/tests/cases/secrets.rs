//! Backends answer committed secret requests and tool calls by their typed IDs.

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_receiver::MemoryStore;
use runner_receiver::protocol::backend_tools::{ToolCall, ToolResult};
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{BackendToolName, CallId, CommandId, RequestId, SecretName};
use runner_receiver::protocol::secrets::{SecretDeny, SecretGrant, SecretRequest};
use runner_receiver::protocol::sensitive::{JsonObject, SensitiveString};
use runner_receiver::protocol::wire::Timestamp;

use crate::support::{bounded, connected, delivery, envelope, hello};

use super::turns::{register, send_start, turn};

#[tokio::test]
async fn the_receiver_replies_to_committed_requests_with_the_correct_ids() {
    let hello = hello();
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    let turn = turn("thread", "turn");
    register(&receiver, &peer, &turn).await;
    send_start(&mut receiver, &mut peer, &hello, 1, &turn).await;
    let request = SecretRequest {
        request_id: RequestId::new("request").unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
        names: vec![SecretName::new("TOKEN").unwrap()],
        command: "preview".to_owned(),
        reason: None,
        expires_at: Timestamp::from_millis(90_123).unwrap(),
    };
    peer.send(&envelope(
        &hello,
        2,
        BuiltinEvent::SecretRequest(request.clone()),
    ))
    .await;
    let stored = delivery(&mut receiver).await;
    assert!(
        matches!(stored.event, runner_receiver::StoredEvent::Builtin(event)
        if event.event == BuiltinEvent::SecretRequest(request.clone()))
    );
    peer.confirm(&hello, 2).await;

    let sender = receiver.commands();
    let values = BTreeMap::from([(
        SecretName::new("TOKEN").unwrap(),
        SensitiveString::new("sample"),
    )]);
    let grant = CommandId::new("grant").unwrap();
    assert_eq!(
        bounded(sender.grant_secrets(grant.clone(), &request, values.clone())).await,
        Ok(())
    );
    assert_eq!(
        peer.read().await,
        Some(Message::Command(Command::Builtin(
            BuiltinCommand::SecretGrant(SecretGrant {
                command_id: grant,
                request_id: RequestId::new("request").unwrap(),
                values,
            })
        )))
    );
    let deny = CommandId::new("deny").unwrap();
    assert_eq!(
        bounded(sender.deny_secrets(deny.clone(), &request, Some("Denied".to_owned()))).await,
        Ok(())
    );
    assert_eq!(
        peer.read().await,
        Some(Message::Command(Command::Builtin(
            BuiltinCommand::SecretDeny(SecretDeny {
                command_id: deny,
                request_id: RequestId::new("request").unwrap(),
                message: Some("Denied".to_owned()),
            })
        )))
    );

    let call = ToolCall {
        call_id: CallId::new("call").unwrap(),
        thread_id: turn.thread_id,
        turn_id: turn.turn_id,
        name: BackendToolName::new("lookup").unwrap(),
        input: JsonObject::default(),
    };
    peer.send(&envelope(&hello, 3, BuiltinEvent::ToolCall(call.clone())))
        .await;
    let stored = delivery(&mut receiver).await;
    assert!(
        matches!(stored.event, runner_receiver::StoredEvent::Builtin(event)
        if event.event == BuiltinEvent::ToolCall(call.clone()))
    );
    peer.confirm(&hello, 3).await;
    let result = CommandId::new("result").unwrap();
    assert_eq!(
        bounded(sender.reply_to_tool(result.clone(), &call, "Missing".to_owned(), true)).await,
        Ok(())
    );
    assert_eq!(
        peer.read().await,
        Some(Message::Command(Command::Builtin(
            BuiltinCommand::ToolResult(ToolResult {
                command_id: result,
                call_id: CallId::new("call").unwrap(),
                text: "Missing".to_owned(),
                is_error: Some(true),
            })
        )))
    );
}
