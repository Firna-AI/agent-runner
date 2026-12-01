//! Input returned by the driver after interrupt or Stop.

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::{Notice, NoticeCommand};
use runner_core::{AgentEvent, InputDisposition, ReplyOutput};

use crate::support::{Call, control, event, send, stats};

use super::{completed, message, start};

#[tokio::test]
async fn idle_finishes_when_only_a_deferred_note_is_waiting() {
    let (host, mut backend, mut agent, command, mut starts) = start().await;
    let note = Notice {
        id: NoticeId::new("still-unread").unwrap(),
        text: "Use this with the next message".into(),
    };
    agent.defer(true);
    send(
        &backend,
        BuiltinCommand::Notice(NoticeCommand {
            command_id: CommandId::new("deferred-note").unwrap(),
            thread_id: command.thread_id.clone(),
            turn_id: command.turn_id.clone(),
            notices: vec![note.clone()],
        }),
    )
    .await;
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Deferred)
        if input.message.is_none() && input.notices == [note.clone()])
    );
    agent.event(AgentEvent::Output(completed(
        "reply",
        "Done",
        vec![command.message.id.clone()],
    )));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply)
        if reply.text == "Done")
    );

    agent.defer(false);
    agent.event(AgentEvent::Idle);
    assert!(
        matches!(agent.call().await, Call::Close),
        "Idle offered the note as another input"
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Finished && end.user_message_ids == [command.message.id])
    );
    let mut next = crate::support::turn(command.thread_id.as_str(), "next");
    next.notices = Some(vec![note.clone()]);
    send(&backend, BuiltinCommand::Turn(Box::new(next))).await;
    let start = crate::support::bounded(starts.recv()).await.unwrap();
    assert_eq!(start.request.initial.notices, [note]);
    let _agent = start.connect();
    host.shutdown().await;
}

#[tokio::test]
async fn interrupt_stops_when_only_an_unconsumed_note_is_returned() {
    let (host, mut backend, mut agent, command, _) = start().await;
    let note_command = CommandId::new("note").unwrap();
    let note = Notice {
        id: NoticeId::new("unread").unwrap(),
        text: "A waiting note".into(),
    };
    send(
        &backend,
        BuiltinCommand::Notice(NoticeCommand {
            command_id: note_command.clone(),
            thread_id: command.thread_id.clone(),
            turn_id: command.turn_id.clone(),
            notices: vec![note.clone()],
        }),
    )
    .await;
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted)
        if input.message.is_none() && input.notices == [note])
    );
    agent.restore_on_interrupt(vec![note_command]).await;

    send(
        &backend,
        BuiltinCommand::Interrupt(control("interrupt", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Interrupt));
    assert!(
        matches!(agent.call().await, Call::Close),
        "the returned note was offered again"
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Stopped && end.user_message_ids == [command.message.id])
    );
    send(&backend, stats("after-interrupt")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    host.shutdown().await;
}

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
