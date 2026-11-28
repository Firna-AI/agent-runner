//! Own the private Unix listener and cancel work when its local peer leaves.

use std::fs::{self, Permissions};
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::{Builder, TempDir};
use tokio::io::{AsyncBufReadExt, AsyncWrite, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::error::Error;
use crate::runtime::Shared;

use super::framing::{read_frame, write_frame};
use super::mcp::McpError;
use super::wire::{Operation, SocketReply, SocketRequest, ToolError};

pub(crate) struct ToolSocket {
    listener: UnixListener,
    path: PathBuf,
    _directory: TempDir,
}

impl ToolSocket {
    pub(crate) fn bind() -> Result<Self, Error> {
        let directory = Builder::new()
            .prefix("agent-runner-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .or(Err(Error::Mcp(McpError::Listen)))?;
        let path = directory.path().join("tools.sock");
        let listener = UnixListener::bind(&path).or(Err(Error::Mcp(McpError::Listen)))?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))
            .or(Err(Error::Mcp(McpError::Listen)))?;
        Ok(Self {
            listener,
            path,
            _directory: directory,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn while_running(
        &self,
        shared: Arc<Shared>,
        stop: watch::Sender<bool>,
        runner: impl Future<Output = Result<(), Error>>,
    ) -> Result<(), Error> {
        let mut peers = JoinSet::new();
        tokio::pin!(runner);
        tokio::select! {
            result = &mut runner => result,
            result = self.listen(&shared, &mut peers) => {
                stop.send_replace(true);
                result.and(runner.await)
            }
        }
    }

    async fn listen(&self, shared: &Arc<Shared>, peers: &mut JoinSet<()>) -> Result<(), Error> {
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (connection, _) = accepted.or(Err(Error::Mcp(McpError::Listen)))?;
                    let shared = shared.clone();
                    peers.spawn(async move {
                        let _ = serve_peer(&shared, connection).await;
                    });
                }
                _ = peers.join_next(), if !peers.is_empty() => {}
            }
        }
    }
}

async fn serve_peer(shared: &Shared, stream: UnixStream) -> Result<(), McpError> {
    let (input, mut output) = stream.into_split();
    let mut input = BufReader::new(input);
    let mut frame = Vec::new();
    if !read_frame(&mut input, &mut frame).await? {
        return Ok(());
    }
    let request: SocketRequest = serde_json::from_slice(&frame).or(Err(McpError::Frame))?;
    frame.fill(0);
    tokio::select! {
        biased;
        _ = input.fill_buf() => Ok(()),
        result = serve_request(shared, request, &mut output) => result,
    }
}

async fn serve_request(
    shared: &Shared,
    request: SocketRequest,
    output: &mut (dyn AsyncWrite + Unpin + Send),
) -> Result<(), McpError> {
    let session = match shared.tools.authenticate(&request.key) {
        Ok(session) => session,
        Err(error) => return write_frame(output, &SocketReply::Error(error)).await,
    };
    let reply = {
        let _work = session.work.read().await;
        match request.operation {
            _ if session.is_ended() => Err(ToolError::Unauthorized),
            Operation::GitCredential => {
                return session.write_git_credential(&shared.services, output).await;
            }
            Operation::List => shared.tool_list(&session).map(SocketReply::Tools),
            Operation::Secret { input } => shared
                .secret(&session, input)
                .await
                .map(SocketReply::Secret),
            Operation::Backend { name, input } => shared
                .backend_tool(&session, name, input)
                .await
                .map(SocketReply::Backend),
        }
    };
    write_frame(output, &reply.unwrap_or_else(SocketReply::Error)).await
}
