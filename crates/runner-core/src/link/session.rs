//! Reconnect, process confirmations, and send only committed envelopes.

use std::future::pending;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::handshake::Hello;
use runner_protocol::wire::Count;
use runner_transport::Transport;
use runner_transport::backoff::ReconnectBackoff;
use tokio::sync::{mpsc, watch};

use crate::error::Error;
use crate::runtime::Shared;
use crate::services::{Connected, Connector};

use super::command::IncomingCommand;
use super::negotiation::{Negotiated, Scope};

pub(crate) enum Inbound {
    Welcome(Arc<Negotiated>),
    Command(IncomingCommand, Arc<Negotiated>),
}

pub(crate) struct Link {
    pub(crate) shared: Arc<Shared>,
    pub(crate) connector: Arc<dyn Connector>,
    pub(crate) hello: Hello,
    pub(crate) engine: mpsc::Sender<Inbound>,
    pub(crate) stop_engine: watch::Sender<bool>,
}

enum Exit {
    Rotate,
    Eof,
    Drained,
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
                    let local = connection.shutdown_on_eof;
                    match self
                        .session(connection, drain.clone(), &mut backoff, &mut recovered)
                        .await
                    {
                        Ok(Exit::Drained) => return Ok(()),
                        Ok(Exit::Rotate) => continue,
                        Ok(Exit::Eof) => {}
                        Err(Error::Disconnected) if local => return Ok(()),
                        Err(error) if local || !recoverable(&error) => return Err(error),
                        Err(_) => {
                            tracing::warn!("Runner connection ended before the next reconnect")
                        }
                    }
                }
                Err(error) if !recoverable(&error) => return Err(error),
                Err(_) => tracing::warn!("Runner could not open its connection"),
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
        let welcome = tokio::select! {
            biased;
            _ = drained(&mut drain) => return Ok(Exit::Drained),
            result = self.handshake(&*transport) => result?,
        };
        let through = welcome.confirmed_through;
        let negotiated = Arc::new(Negotiated::new(&self.hello, welcome)?);
        backoff.reset();
        if self
            .shared
            .journal
            .welcome(
                negotiated.stream.clone(),
                through,
                self.shared.services.clock.now()?,
            )
            .await?
        {
            return Ok(Exit::Rotate);
        }
        if !*recovered {
            self.shared.recover().await?;
            *recovered = true;
        }

        let scope = Scope(negotiated.clone());
        tokio::select! {
            result = self.read(&*transport, &scope.0, shutdown_on_eof) => result,
            result = self.write(&*transport, &scope.0, through, &mut drain) => result,
        }
    }

    async fn handshake(
        &self,
        transport: &dyn Transport,
    ) -> Result<runner_protocol::handshake::Welcome, Error> {
        transport.send(&Message::Hello(self.hello.clone())).await?;
        let frame = transport.receive().await?.ok_or(Error::Disconnected)?;
        let Message::Welcome(welcome) = frame.decode()? else {
            return Err(Error::Welcome);
        };
        Ok(welcome)
    }

    async fn read(
        &self,
        transport: &dyn Transport,
        negotiated: &Arc<Negotiated>,
        shutdown_on_eof: bool,
    ) -> Result<Exit, Error> {
        if self
            .engine
            .send(Inbound::Welcome(negotiated.clone()))
            .await
            .is_err()
        {
            return pending().await;
        }
        while let Some(frame) = transport.receive().await? {
            match frame.decode() {
                Ok(Message::Confirm(confirm)) => {
                    self.shared
                        .journal
                        .confirm(confirm.stream_id, confirm.through_event_number)
                        .await?
                }
                message => {
                    let command = IncomingCommand::from_frame(&frame, message);
                    let Ok(slot) = self.engine.reserve().await else {
                        return pending().await;
                    };
                    if self.shared.receive_command(&command)? {
                        slot.send(Inbound::Command(command, negotiated.clone()));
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

    async fn write(
        &self,
        transport: &dyn Transport,
        negotiated: &Negotiated,
        mut sent: Count,
        drain: &mut watch::Receiver<bool>,
    ) -> Result<Exit, Error> {
        let mut changed = self.shared.journal.watch();
        loop {
            changed.borrow_and_update();
            while let Some(event) = self.shared.journal.next(&negotiated.stream, sent).await? {
                if !negotiated.allows(&event.event) {
                    return Err(Error::Replay);
                }
                let number = event.header.event_number.get();
                transport.send(&Message::Event(event)).await?;
                sent = Count::new(number)?;
            }
            if *drain.borrow() {
                return Ok(Exit::Drained);
            }
            tokio::select! {
                result = changed.changed() => result.or(Err(Error::Task))?,
                _ = drained(drain) => {},
            }
        }
    }
}

async fn drained(signal: &mut watch::Receiver<bool>) {
    let _ = signal.wait_for(|value| *value).await;
}

fn recoverable(error: &Error) -> bool {
    matches!(
        error,
        Error::Transport(_) | Error::Welcome | Error::Confirm | Error::Replay | Error::Disconnected
    )
}
