//! The backend handshake and ordered receipt loop for one connection.

use std::collections::VecDeque;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::envelope::Confirm;
use runner_protocol::files::reports::ReportRefresh;
use runner_protocol::handshake::{Hello, PROTOCOL_VERSION, Welcome};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Count;
use runner_transport::Transport;
use tokio::sync::mpsc;

use crate::acceptance::Acceptance;
use crate::command::CommandSender;
use crate::connection::Connection;
use crate::delivery::Received;
use crate::error::Error;
use crate::incoming::{Answer, Incoming, report_enabled};
use crate::store::{RunnerStore, StoreOutcome, as_cursor};

/// An accepted runner connection and its stream of typed notifications.
pub struct Receiver {
    hello: Arc<Hello>,
    welcome: Arc<Welcome>,
    commands: CommandSender,
    notifications: mpsc::Receiver<Result<Received, Error>>,
}

impl Receiver {
    /// Read and authorize hello, then send welcome with the durable cursor.
    /// Call on a Tokio runtime. Pass the upgrade bearer for WebSocket or
    /// `None` for a local transport. Rejection drops the transport.
    pub async fn accept(
        transport: Box<dyn Transport>,
        bearer: Option<SensitiveString>,
        store: Arc<dyn RunnerStore>,
        acceptance: &dyn Acceptance,
    ) -> Result<Self, Error> {
        let frame = transport.receive().await?.ok_or(Error::ExpectedHello)?;
        let Ok(Message::Hello(hello)) = frame.decode() else {
            return Err(Error::ExpectedHello);
        };
        if hello.protocol_version != PROTOCOL_VERSION {
            return Err(Error::UnsupportedVersion {
                offered: hello.protocol_version.get(),
            });
        }
        let options = acceptance
            .accept(&hello, bearer.as_ref())
            .await
            .ok_or(Error::Rejected)?;
        let position = store
            .load_stream(&hello.runner_id, &hello.stream_id)
            .await?;
        let welcome = options.welcome(&hello, position.cursor()?);
        transport.send(&Message::Welcome(welcome.clone())).await?;

        let hello = Arc::new(hello);
        let welcome = Arc::new(welcome);
        let connection = Arc::new(Connection::new(
            transport,
            store,
            hello.clone(),
            welcome.clone(),
        ));
        let commands = CommandSender(Arc::downgrade(&connection));
        let (output, notifications) = mpsc::channel(1);
        tokio::spawn(read(connection, output, position.pending_repairs));
        Ok(Self {
            hello,
            welcome,
            commands,
            notifications,
        })
    }

    /// Borrow the runner's accepted handshake offer.
    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// Borrow the negotiated welcome and its initial cursor.
    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// Get a handle that can send commands concurrently with notification reads.
    pub fn commands(&self) -> CommandSender {
        self.commands.clone()
    }

    /// Read the next committed event, refusal, or connection-local reply.
    /// A terminal error is returned once, followed by `None`.
    pub async fn next(&mut self) -> Option<Result<Received, Error>> {
        self.notifications.recv().await
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if let Some(connection) = self.commands.0.upgrade() {
            connection.close();
        }
    }
}

async fn read(
    connection: Arc<Connection>,
    output: mpsc::Sender<Result<Received, Error>>,
    pending_repairs: Vec<ReportRefresh>,
) {
    let result = {
        let connection = connection;
        let result = run(&connection, &output, pending_repairs).await;
        connection.close();
        result
    };
    if let Err(error) = result {
        let _ = output.send(Err(error)).await;
    }
}

async fn run(
    connection: &Connection,
    output: &mpsc::Sender<Result<Received, Error>>,
    pending_repairs: Vec<ReportRefresh>,
) -> Result<(), Error> {
    let mut repairs: VecDeque<_> = pending_repairs
        .into_iter()
        .filter(|repair| report_enabled(&repair.report, &connection.welcome))
        .collect();
    let mut recheck_repairs = false;
    loop {
        let frame = tokio::select! {
            biased;
            permit = connection.reserve_command(), if !repairs.is_empty() => {
                let permit = permit?;
                if recheck_repairs {
                    let current = connection.while_open(connection.store.load_stream(
                        &connection.hello.runner_id,
                        &connection.hello.stream_id,
                    )).await??;
                    repairs.retain(|repair| current.pending_repairs.contains(repair));
                    recheck_repairs = false;
                }
                let Some(repair) = repairs.pop_front() else { continue };
                let command = Message::Command(Command::Builtin(BuiltinCommand::ReportRefresh(repair)));
                connection.send_reserved(&command, permit).await?;
                continue;
            }
            frame = connection.receive() => {
                recheck_repairs |= !repairs.is_empty();
                frame?
            }
        };
        let Some(frame) = frame else {
            return Ok(());
        };
        let event = match Incoming::decode(&frame, &connection.welcome)? {
            Incoming::Reply(reply) => {
                if connection
                    .while_open(output.send(Ok(Received::Reply(reply))))
                    .await?
                    .is_err()
                {
                    return Ok(());
                }
                continue;
            }
            Incoming::Event(event) => event,
            Incoming::CommandBudget(commands) => {
                connection.renew_commands(commands)?;
                continue;
            }
            Incoming::StopCancelResult(result) => {
                if !connection.stop_cancel() {
                    return Err(Error::UnexpectedMessage);
                }
                connection.stop_requests.resolve(result)?;
                continue;
            }
        };
        let Ok(slot) = connection.while_open(output.reserve()).await? else {
            return Ok(());
        };
        let locks = match event.answer() {
            Some((thread, answer)) => Some((connection.thread_commands(thread).await, answer)),
            None => None,
        };
        let _answers = match &locks {
            Some((locks, Answer::End)) => Some(connection.while_open(locks.ends.write()).await?),
            Some((locks, Answer::Notice)) => {
                Some(connection.while_open(locks.notes.write()).await?)
            }
            None => None,
        };
        let received = event.event_number().get();
        let outcome = connection
            .store
            .store_event(&connection.hello.runner_id, event)
            .await?;
        match outcome {
            StoreOutcome::Duplicate(cursor) => {
                if cursor.get() > received {
                    connection.wait_for_resends().await?;
                }
                confirm(connection, cursor).await?;
            }
            StoreOutcome::Gap(cursor) => {
                return Err(Error::EventGap {
                    received,
                    confirmed_through: cursor.get(),
                });
            }
            StoreOutcome::Stored { receipt, repair } => {
                let cursor = as_cursor(Some(receipt.event_number))?;
                if let Some(delivery) = receipt.delivery {
                    slot.send(Ok(Received::Event(delivery)));
                }
                confirm(connection, cursor).await?;
                if let Some(repair) = repair
                    && report_enabled(&repair.report, &connection.welcome)
                {
                    repairs.retain(|pending| pending.report != repair.report);
                    repairs.push_back(repair);
                }
            }
        }
    }
}

async fn confirm(connection: &Connection, through_event_number: Count) -> Result<(), Error> {
    connection
        .send(&Message::Confirm(Confirm {
            stream_id: connection.hello.stream_id.clone(),
            through_event_number,
        }))
        .await
}
