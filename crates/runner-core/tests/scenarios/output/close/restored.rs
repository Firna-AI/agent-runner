//! Input returned by the driver after interrupt or Stop.

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::{AgentEvent, InputDisposition, ReplyOutput};

use crate::support::{Call, control, event, send, stats};

use super::{completed, message, start};

#[tokio::test]
async fn interrupt_reoffers_restored_messages_before_deferred_messages() {
    let (host, mut backend, mut agent, command, _) = start().await;
    let waiting = ["first-waiting", "second-waiting"].map(|id| MessageId::new(id).unwrap());
    for id in &waiting {
        send(&backend, message(&command, id.as_str(), id)).await;
        assert_offered(agent.call().await, id, InputDisposition::Accepted);
    }
    let deferred = MessageId::new("deferred").unwrap();
    agent.defer(true);
    send(&backend, message(&command, deferred.as_str(), &deferred)).await;
    assert_offered(agent.call().await, &deferred, InputDisposition::Deferred);
    agent
        .restore_on_interrupt(
            waiting
                .iter()
                .map(|id| CommandId::new(id.as_str()).unwrap())
                .collect(),
        )
        .await;
    agent.defer(false);

    send(
        &backend,
        BuiltinCommand::Interrupt(control("interrupt", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Interrupt));
    for id in waiting.iter().chain([&deferred]) {
        assert_offered(agent.call().await, id, InputDisposition::Accepted);
    }
    let answers = [waiting.as_slice(), std::slice::from_ref(&deferred)].concat();
    agent.event(AgentEvent::Output(completed(
        "continued",
        "Continued",
        answers.clone(),
    )));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply)
        if reply.user_message_ids == answers)
    );
    agent.event(AgentEvent::Idle);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Finished && end.user_message_ids == [vec![command.message.id], answers].concat())
    );
    host.shutdown().await;
}

#[tokio::test]
async fn stop_warns_once_for_a_message_the_agent_accepted_but_did_not_consume() {
    let (host, mut backend, mut agent, command, _) = start().await;
    let id = MessageId::new("unread").unwrap();
    send(&backend, message(&command, "still-waiting", &id)).await;
    assert_offered(agent.call().await, &id, InputDisposition::Accepted);
    agent.event(AgentEvent::Output(ReplyOutput::Thinking));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnThinking(_)
    ));
    agent
        .restore_on_close(vec![CommandId::new("still-waiting").unwrap()])
        .await;
    send(
        &backend,
        BuiltinCommand::Stop(control("stop-with-waiting", &command)),
    )
    .await;
    let end = event(&mut backend).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Stopped && end.user_message_ids == [command.message.id]),
        "the unread message appeared in the stopped turn: {end:?}"
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "turn_not_running"
            && warning.command_id.as_ref().map(CommandId::as_str) == Some("still-waiting"))
    );
    send(&backend, stats("after-warning")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    host.shutdown().await;
}

fn assert_offered(call: Call, id: &MessageId, disposition: InputDisposition) {
    let Call::Input(input, actual) = call else {
        panic!("expected a driver input")
    };
    assert_eq!(actual, disposition);
    assert_eq!(&input.message.unwrap().id, id);
}
