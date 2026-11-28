//! Correlate JSON-RPC responses without dropping intervening notifications.

use std::time::Duration;

use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::process::Pipe;
use crate::session::Output;

use super::events::Events;
use super::wire::{Frame, Id, Notification, Request};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    Transport,
    Peer,
    ProviderMismatch,
    InactiveTurn,
}

pub(super) struct Rpc<'a> {
    pipe: &'a mut Pipe,
    output: &'a Output,
    next: i64,
}

impl<'a> Rpc<'a> {
    pub(super) fn new(pipe: &'a mut Pipe, output: &'a Output) -> Self {
        Self {
            pipe,
            output,
            next: 0,
        }
    }

    pub(super) async fn call<T: DeserializeOwned, P: Serialize>(
        &mut self,
        events: &mut Events,
        method: &str,
        params: &P,
    ) -> Result<T, Fault> {
        self.next = self.next.checked_add(1).ok_or(Fault::Transport)?;
        let id = Id::Number(self.next);
        let params = Request {
            id: &id,
            method,
            params,
        };
        timeout(Duration::from_secs(30), async {
            self.pipe.send(&params).await.or(Err(Fault::Transport))?;
            loop {
                match self.read().await? {
                    Frame::Response {
                        id: received,
                        result,
                    } if received == id => {
                        return serde_json::from_value(result).or(Err(Fault::Transport));
                    }
                    Frame::Failed {
                        id: received,
                        error,
                    } if received == id => {
                        return Err(if error.inactive_turn() {
                            Fault::InactiveTurn
                        } else if error.provider_mismatch() {
                            Fault::ProviderMismatch
                        } else {
                            Fault::Peer
                        });
                    }
                    frame => self.dispatch(frame, events).await?,
                }
            }
        })
        .await
        .or(Err(Fault::Transport))?
    }

    pub(super) async fn control<P: Serialize>(
        &mut self,
        events: &mut Events,
        method: &str,
        params: &P,
    ) -> Result<(), Fault> {
        let _: IgnoredAny = self.call(events, method, params).await?;
        Ok(())
    }

    pub(super) async fn initialized(&mut self) -> Result<(), Fault> {
        self.pipe
            .send(&json!({"method": "initialized"}))
            .await
            .or(Err(Fault::Transport))
    }

    pub(super) async fn read(&mut self) -> Result<Frame, Fault> {
        self.pipe.read().await.or(Err(Fault::Transport))
    }

    pub(super) async fn dispatch(
        &mut self,
        frame: Frame,
        events: &mut Events,
    ) -> Result<(), Fault> {
        match frame {
            Frame::Notification { method, params } => {
                let notification =
                    Notification::parse(&method, params).or(Err(Fault::Transport))?;
                events
                    .notify(notification, self.output)
                    .or(Err(Fault::Transport))
            }
            Frame::Request { id, method } => {
                let result = match method.as_str() {
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                        json!({"result": {"decision": "decline"}})
                    }
                    "mcpServer/elicitation/request" => json!({"result": {"action": "decline"}}),
                    _ => {
                        json!({"error": {"code": -32601, "message": "Unsupported server request."}})
                    }
                };
                self.reply(id, result).await
            }
            _ => Ok(()),
        }
    }

    async fn reply(&mut self, id: Id, mut value: Value) -> Result<(), Fault> {
        value["id"] = serde_json::to_value(id).or(Err(Fault::Transport))?;
        self.pipe.send(&value).await.or(Err(Fault::Transport))
    }
}
