//! The MCP JSON-RPC server on standard input and output.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use runner_protocol::sensitive::SensitiveString;
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};
use tokio::net::UnixStream;
use tokio::task::{AbortHandle, JoinSet};

use super::config::{KEY_ENV, SOCKET_ENV};
use super::framing::{read_frame, write_frame};
use super::rpc::{self, Action, Id, Phase};
use super::wire::{Operation, SocketReply, SocketRequest, ToolError};

/// A local MCP configuration, listener, or stream error.
#[derive(Debug, Error)]
pub enum McpError {
    /// The private socket location or key is absent.
    #[error("[runner-core/mcp] runner server environment is missing")]
    Environment,
    /// The runner could not create or accept on the socket.
    #[error("[runner-core/mcp] private socket is unavailable")]
    Listen,
    /// A local stream failed to read or write a frame.
    #[error("[runner-core/mcp] could not exchange a local message")]
    Io,
    /// A local frame was oversized or incomplete.
    #[error("[runner-core/mcp] invalid local message frame")]
    Frame,
}

/// The runner server's MCP entry point for a pair of stdio streams.
#[async_trait]
pub trait McpServer: Send + Sync {
    /// Read newline-delimited requests and send replies until input closes.
    async fn serve(
        &self,
        input: &mut (dyn AsyncBufRead + Send + Unpin),
        output: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), McpError>;
}

/// A stdio MCP server that relays calls to the runner's private socket.
pub struct StdioMcp {
    proxy: Arc<Proxy>,
}

struct Proxy {
    socket: PathBuf,
    key: SensitiveString,
}

impl StdioMcp {
    /// Ask the private runner server for the current process's GitHub token.
    pub async fn git_credential(&self) -> Option<SensitiveString> {
        let reply = tokio::time::timeout(
            Duration::from_secs(35),
            self.proxy.exchange(Operation::GitCredential),
        )
        .await
        .ok()?
        .ok()?;
        match reply {
            SocketReply::GitCredential(token) => token,
            _ => None,
        }
    }

    /// Configure the proxy with the runner socket and process key.
    pub fn new(socket: PathBuf, key: SensitiveString) -> Self {
        Self {
            proxy: Arc::new(Proxy { socket, key }),
        }
    }

    /// Read the private socket and key from the MCP process environment.
    pub fn from_env() -> Result<Self, McpError> {
        let socket = env::var_os(SOCKET_ENV)
            .filter(|path| !path.is_empty())
            .ok_or(McpError::Environment)?;
        let key = env::var(KEY_ENV).or(Err(McpError::Environment))?;
        if key.is_empty() {
            return Err(McpError::Environment);
        }
        Ok(Self::new(socket.into(), SensitiveString::new(key)))
    }
}

#[async_trait]
impl McpServer for StdioMcp {
    async fn serve(
        &self,
        input: &mut (dyn AsyncBufRead + Send + Unpin),
        output: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), McpError> {
        let mut phase = Phase::default();
        let mut calls = JoinSet::new();
        let mut active: HashMap<Id, AbortHandle> = HashMap::new();
        let mut frame = Vec::new();
        loop {
            let response = tokio::select! {
                received = read_frame(input, &mut frame) => {
                    if !received? {
                        calls.shutdown().await;
                        return Ok(());
                    }
                    let action = phase.request(&frame);
                    frame.clear();
                    match action {
                        Action::Ignore => None,
                        Action::Reply(reply) => Some(reply),
                        Action::Cancel(id) => {
                            if let Some(call) = active.remove(&id) {
                                call.abort();
                            }
                            None
                        }
                        Action::Invoke(id, _) if active.contains_key(&id) => {
                            Some(rpc::error_reply(Some(id), -32600, "Request ID is already in use."))
                        }
                        Action::Invoke(id, operation) => {
                            let proxy = self.proxy.clone();
                            let call_id = id.clone();
                            let handle = calls.spawn(async move { proxy.invoke(call_id, operation).await });
                            active.insert(id, handle);
                            None
                        }
                    }
                }
                completed = calls.join_next_with_id(), if !calls.is_empty() => {
                    match completed {
                        Some(Ok((task, (id, reply)))) if active.get(&id).is_some_and(|handle| handle.id() == task) => {
                            active.remove(&id);
                            Some(reply)
                        }
                        Some(Err(error)) if !error.is_cancelled() => return Err(McpError::Io),
                        _ => None,
                    }
                }
            };
            if let Some(response) = response {
                write_frame(output, &response).await?;
            }
        }
    }
}

impl Proxy {
    async fn invoke(&self, id: Id, operation: Operation) -> (Id, Value) {
        let list = matches!(operation, Operation::List);
        let reply = self
            .exchange(operation)
            .await
            .unwrap_or(SocketReply::Error(ToolError::Unavailable));
        (id.clone(), rpc::reply(id, list, reply))
    }

    async fn exchange(&self, operation: Operation) -> Result<SocketReply, McpError> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .or(Err(McpError::Io))?;
        let (input, mut output) = stream.into_split();
        let request = SocketRequest {
            key: self.key.clone(),
            operation,
        };
        write_frame(&mut output, &request).await?;
        let mut frame = Vec::new();
        if !read_frame(&mut BufReader::new(input), &mut frame).await? {
            return Err(McpError::Frame);
        }
        serde_json::from_slice(&frame).or(Err(McpError::Frame))
    }
}
