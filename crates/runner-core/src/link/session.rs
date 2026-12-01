//! Reconnect, process confirmations, and send only committed envelopes.

use std::future::pending;
use std::sync::Arc;

use runner_protocol::codec::{self, Message};
use runner_protocol::handshake::{Hello, Welcome};
use runner_protocol::wire::Count;
use runner_transport::Transport;
use runner_transport::backoff::ReconnectBackoff;
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::Error;
use crate::runtime::Shared;
use crate::services::{Connected, Connector};

use super::command::{IncomingCommand, QueuedCommand, repair_frame};
use super::command_budget::CommandBudget;
use super::negotiation::{Negotiated, PendingReply, Scope};
use super::recoverable;

pub(crate) enum Inbound {
    Welcome(Arc<Negotiated>),
    Command(QueuedCommand, Arc<Negotiated>),
    TimedStats(Arc<Negotiated>, oneshot::Sender<()>),
}

pub(crate) struct Link {
    pub(crate) shared: Arc<Shared>,
    pub(crate) connector: Arc<dyn Connector>,
    pub(crate) hello: Hello,
    pub(crate) command_budget: CommandBudget,
    pub(crate) engine: mpsc::UnboundedSender<Inbound>,
    pub(crate) stop_engine: watch::Sender<bool>,
}

enum Exit {
    Rotate,
    Eof,
    Drained,
}

#[derive(Clone, Copy)]
struct ConfirmProgress {
    requested: Count,
    sent: Count,
}

impl Link {
    pub(crate) async fn run(mut self, mut drain: watch::Receiver<bool>) -> Result<(), Error> {
        let mut backoff = ReconnectBackoff::new();
        let mut recovered = false;
        loop {
            let connected = tokio::select! {
                biased;
                _ = drained(&mut drain) => return Ok(()),
                result = self.connector.connect() => result,
            };
            match connected {
                Ok(connection) => {
                    self.hello.stream_id = self.shared.journal.stream_id().await;
                    let (commands, notices) = self.command_budget.offer()?;
                    self.hello.command_budget = Some(commands);
                    self.hello.notice_budget = Some(notices);
                    let local = connection.shutdown_on_eof;
                    match self
                        .session(connection, drain.clone(), &mut backoff, &mut recovered)
                        .await
                    {
                        Ok(Exit::Drained) => return Ok(()),
                        Ok(Exit::Rotate) if local => return Err(Error::RestartRequired),
                        Ok(Exit::Rotate) => continue,
                        Ok(Exit::Eof) => {}
                        Err(Error::Disconnected) if local => return Ok(()),
                        Err(error) if local || !recoverable(&error) => return Err(error),
                        Err(error) => {
                            tracing::warn!(cause = ?error, "Runner connection ended before the next reconnect")
                        }
                    }
                }
                Err(error) if !recoverable(&error) => return Err(error),
                Err(error) => {
                    tracing::warn!(cause = ?error, "Runner could not open its connection")
                }
            }
            let delay = backoff.next_delay();
            tokio::select! {
                biased;
                _ = drained(&mut drain) => return Ok(()),
                _ = self.shared.services.clock.sleep(delay) => {},
            }
        }
    }

    async fn session(
        &self,
        connection: Connected,
        mut drain: watch::Receiver<bool>,
        backoff: &mut ReconnectBackoff,
        recovered: &mut bool,
    ) -> Result<Exit, Error> {
        let Connected {
            transport,
            bearer,
            shutdown_on_eof,
        } = connection;
        if let Some(bearer) = bearer {
            self.shared.services.filter.register_token(&bearer)?;
        }
        let (welcome, dropped_tools) = tokio::select! {
            biased;
            _ = drained(&mut drain) => return Ok(Exit::Drained),
            result = self.handshake(&*transport) => result?,
        };
        let through = welcome.confirmed_through;
        let accepted = welcome.accepted_protocol_versions.clone();
        let (replies, reply_rx) = mpsc::channel(4);
        let negotiated = Arc::new(Negotiated::new(
            &self.hello,
            welcome,
            dropped_tools,
            replies,
        )?);
        self.shared.update_received_welcome(!shutdown_on_eof);
        backoff.reset();
        let rotated = self
            .shared
            .journal
            .welcome(
                negotiated.stream.clone(),
                through,
                self.shared.services.clock.now()?,
            )
            .await?;
        self.shared.update_welcome(&accepted).await?;
        if rotated {
            return Ok(Exit::Rotate);
        }
        if !*recovered {
            self.shared.recover().await?;
            *recovered = true;
        }

        let (progress, pending) = watch::channel(ConfirmProgress {
            requested: through,
            sent: through,
        });
        let sent = progress.clone();
        let applied = self.apply_confirms(&negotiated, through, pending);
        tokio::pin!(applied);
        let result = {
            let transport = transport;
            let scope = Scope(negotiated.clone());
            let _ = self.engine.send(Inbound::Welcome(negotiated.clone()));
            tokio::select! {
                biased;
                result = self.write(&*transport, &scope.0, through, sent, &mut drain, reply_rx) => result,
                result = &mut applied => return result.and(Err(Error::Task)),
                result = self.read(&*transport, &scope.0, progress, shutdown_on_eof) => result,
                never = self.shared.schedule_stats(&self.engine, &scope.0) => match never {},
            }
        };
        applied.await?;
        result
    }

    async fn handshake(&self, transport: &dyn Transport) -> Result<(Welcome, bool), Error> {
        transport.send(&Message::Hello(self.hello.clone())).await?;
        let frame = repair_frame(transport.receive().await?.ok_or(Error::Disconnected)?)?;
        match codec::decode_welcome(frame.as_bytes()) {
            Ok(Some(welcome)) => Ok(welcome.into_accepted()),
            Ok(None) => Err(Error::Welcome),
            Err(source) => Err(runner_transport::error::Error::Protocol { source }.into()),
        }
    }

    async fn read(
        &self,
        transport: &dyn Transport,
        negotiated: &Arc<Negotiated>,
        progress: watch::Sender<ConfirmProgress>,
        shutdown_on_eof: bool,
    ) -> Result<Exit, Error> {
        while let Some(frame) = transport.receive().await? {
            let frame = repair_frame(frame)?;
            match frame.decode() {
                Ok(Message::Confirm(confirm)) => {
                    let through = confirm.through_event_number;
                    if confirm.stream_id != negotiated.stream {
                        return Err(Error::Confirm);
                    }
                    progress.send_if_modified(|current| {
                        if through > current.requested {
                            current.requested = through;
                            true
                        } else {
                            false
                        }
                    });
                }
                message => {
                    if self.engine.is_closed() {
                        return pending().await;
                    }
                    let command = IncomingCommand::from_frame(&frame, message);
                    let class = command
                        .budget_class()
                        .map(|class| negotiated.command_class(class));
                    let permit = self
                        .command_budget
                        .admit(class, class.is_some_and(|class| negotiated.renews(class)))?;
                    if self.shared.receive_command(&command)? {
                        let inbound = command.enqueue(&self.shared.journal, negotiated, permit)?;
                        let _ = self.engine.send(inbound);
                    }
                }
            }
        }
        if shutdown_on_eof {
            self.stop_engine.send_replace(true);
            return pending().await;
        }
        Ok(Exit::Eof)
    }

    async fn apply_confirms(
        &self,
        negotiated: &Negotiated,
        welcome_through: Count,
        mut progress: watch::Receiver<ConfirmProgress>,
    ) -> Result<(), Error> {
        let mut validated = welcome_through;
        let mut applied = welcome_through;
        while progress.changed().await.is_ok() {
            let ConfirmProgress { requested, sent } = *progress.borrow_and_update();
            let through = requested.min(sent);
            if requested > validated || through > applied {
                self.shared
                    .journal
                    .confirm(negotiated.stream.clone(), requested, sent)
                    .await?;
                validated = requested;
                applied = through;
            }
        }
        Ok(())
    }

    async fn write(
        &self,
        transport: &dyn Transport,
        negotiated: &Negotiated,
        mut sent: Count,
        progress: watch::Sender<ConfirmProgress>,
        drain: &mut watch::Receiver<bool>,
        mut replies: mpsc::Receiver<PendingReply>,
    ) -> Result<Exit, Error> {
        let mut changed = self.shared.journal.watch();
        loop {
            changed.borrow_and_update();
            let event = tokio::select! {
                event = self.shared.journal.next(&negotiated.stream, sent) => event?,
                output = self.command_budget.outbound(negotiated, &mut replies) => {
                    output?.send(transport).await?;
                    continue;
                }
            };
            if let Some(mut event) = event {
                if !negotiated.allows(&event.event) {
                    event = self.shared.journal.withhold(event.header).await?;
                }
                let number = event.header.event_number.get();
                transport.send(&Message::Event(event)).await?;
                sent = Count::new(number)?;
                progress.send_modify(|current| current.sent = sent);
                continue;
            }
            if *drain.borrow() {
                while let Ok(reply) = replies.try_recv() {
                    reply.send(transport).await?;
                }
                return Ok(Exit::Drained);
            }
            tokio::select! {
                result = changed.changed() => result.or(Err(Error::Task))?,
                output = self.command_budget.outbound(negotiated, &mut replies) => output?.send(transport).await?,
                _ = drained(drain) => {},
            }
        }
    }
}

async fn drained(signal: &mut watch::Receiver<bool>) {
    let _ = signal.wait_for(|value| *value).await;
}
