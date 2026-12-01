//! Cancellation progress while unrelated thread lookups wait.

use std::future::{Future, pending};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use runner_protocol::codec::Message;
use runner_protocol::handshake::PROTOCOL_VERSION;
use runner_protocol::ids::{RunnerId, StreamId};
use runner_protocol::stop::{MAX_STOP_REQUESTS, StopCancelResult};
use runner_protocol::wire::{Count, True};
use tokio::sync::mpsc::{self, error::TryRecvError};
use unimock::{MockFn, Unimock, matching};

use crate::connection::Connection;
use crate::store::StoreMock;
use crate::{
    CommandPreparation, CommandSender, IncomingEvent, RunnerStore, StoreError, StoreOutcome,
    StreamPosition, ThreadCommand, WelcomeOptions,
};

use super::{MockTransport, WireMock, hello, stop};

pub(super) fn pending_lookups_leave_space_for_a_registered_stop() {
    let (sent, mut wire) = mpsc::unbounded_channel();
    let (entered, mut lookups) = mpsc::unbounded_channel();
    let mock = Arc::new(Unimock::new((
        StoreMock::prepare_command
            .some_call(matching!((_, _, target)
                if target.check_turn_only && target.thread_id.as_str() == "first"))
            .returns(Ok(CommandPreparation::Ready {
                read_notice_ids: Default::default(),
            }))
            .n_times(MAX_STOP_REQUESTS + 1),
        WireMock::send
            .some_call(matching!(Message::StopCancel(_)))
            .answers_arc(Arc::new(move |_, message| {
                sent.send(message).unwrap();
                Ok(())
            }))
            .n_times(MAX_STOP_REQUESTS + 1),
    )));
    let Message::Hello(mut hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    hello.stop_cancel = Some(True::default());
    let welcome = WelcomeOptions::default().welcome(&hello, Count::ZERO);
    let connection = Arc::new(Connection::new(
        Box::new(MockTransport::new(mock.clone())),
        Arc::new(PausedLookups { mock, entered }),
        Arc::new(hello),
        Arc::new(welcome),
    ));
    let sender = CommandSender(Arc::downgrade(&connection));
    let mut waiting: Vec<_> = (0..MAX_STOP_REQUESTS)
        .map(|number| Box::pin(sender.send(stop("missing", &format!("lookup-{number}")))))
        .collect();
    let mut context = Context::from_waker(Waker::noop());
    for send in &mut waiting {
        assert_eq!(send.as_mut().poll(&mut context), Poll::Pending);
        assert_eq!(lookups.try_recv(), Ok(()));
    }

    let mut priority = pin!(sender.send(stop("first", "priority")));
    assert_eq!(priority.as_mut().poll(&mut context), Poll::Pending);
    let Ok(Message::StopCancel(request)) = wire.try_recv() else {
        panic!("the registered Stop must reach the wire while missing-turn lookups wait");
    };
    assert_eq!(request.stop.command_id.as_str(), "priority");
    connection
        .stop_requests
        .resolve(StopCancelResult {
            request: request.request,
            known: true,
        })
        .unwrap();
    assert_eq!(priority.as_mut().poll(&mut context), Poll::Ready(Ok(())));

    let mut on_wire: Vec<_> = (0..MAX_STOP_REQUESTS)
        .map(|number| Box::pin(sender.send(stop("first", &format!("in-flight-{number}")))))
        .collect();
    let mut request_numbers = Vec::new();
    for send in &mut on_wire {
        assert_eq!(send.as_mut().poll(&mut context), Poll::Pending);
        let Message::StopCancel(request) = wire.try_recv().unwrap() else {
            panic!("expected a cancellation request");
        };
        request_numbers.push(request.request);
    }

    let mut late = pin!(sender.send(stop("other-missing", "while-full")));
    assert_eq!(late.as_mut().poll(&mut context), Poll::Pending);
    assert_eq!(
        lookups.try_recv(),
        Err(TryRecvError::Empty),
        "a saturated cancellation window must not start another lookup under the end lock"
    );
    connection
        .stop_requests
        .resolve(StopCancelResult {
            request: request_numbers[0],
            known: true,
        })
        .unwrap();
    assert_eq!(late.as_mut().poll(&mut context), Poll::Pending);
    assert_eq!(lookups.try_recv(), Ok(()));
}

struct PausedLookups {
    mock: Arc<Unimock>,
    entered: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl RunnerStore for PausedLookups {
    async fn load_stream(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<StreamPosition, StoreError> {
        self.mock.load_stream(runner, stream).await
    }

    async fn prepare_command(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> Result<CommandPreparation, StoreError> {
        if command.check_turn_only && command.thread_id.as_str() != "first" {
            self.entered.send(()).unwrap();
            pending().await
        } else {
            self.mock.prepare_command(runner, stream, command).await
        }
    }

    async fn store_event(
        &self,
        runner: &RunnerId,
        event: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError> {
        self.mock.store_event(runner, event).await
    }
}
