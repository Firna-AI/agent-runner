//! Select the configured transport and register its bearer with the output filter.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{
    Connected, ConnectionSettings, Connector, Error, OutputFilter, TransportKind, async_trait,
};
use runner_transport::error::{self, Operation};
use runner_transport::{unix, websocket};
use tokio::fs::File;
use tokio::io::AsyncReadExt;

use crate::process_stdio;

const TOKEN_FILE_LIMIT: u64 = 32 * 1024;

pub(crate) struct ConfiguredConnector {
    endpoint: Endpoint,
    filter: Arc<OutputFilter>,
}

enum Endpoint {
    Websocket { url: String, token_file: PathBuf },
    Stdio,
    Unix(PathBuf),
}

impl ConfiguredConnector {
    pub(crate) fn new(
        settings: ConnectionSettings,
        filter: Arc<OutputFilter>,
    ) -> Result<Self, Error> {
        let endpoint = match settings.transport {
            TransportKind::Websocket => Endpoint::Websocket {
                url: settings
                    .url
                    .filter(|url| !url.is_empty())
                    .ok_or(Error::Settings("connection.url"))?,
                token_file: usable_path(settings.token_file)
                    .ok_or(Error::Settings("connection.token_file"))?,
            },
            TransportKind::Stdio => Endpoint::Stdio,
            TransportKind::Unix => Endpoint::Unix(
                usable_path(settings.socket).ok_or(Error::Settings("connection.socket"))?,
            ),
        };
        Ok(Self { endpoint, filter })
    }
}

#[async_trait]
impl Connector for ConfiguredConnector {
    async fn connect(&self) -> Result<Connected, Error> {
        match &self.endpoint {
            Endpoint::Websocket { url, token_file } => {
                let bearer = read_bearer(token_file).await?;
                self.filter.register_token(&bearer)?;
                let transport = websocket::connect(url, token_file).await?;
                let current = read_bearer(token_file).await?;
                if bearer != current {
                    self.filter.register_token(&current)?;
                    return Err(error::Error::InvalidBearerToken.into());
                }
                Ok(Connected {
                    transport,
                    bearer: Some(bearer),
                    shutdown_on_eof: false,
                })
            }
            Endpoint::Stdio => Ok(Connected {
                transport: process_stdio::attach(),
                bearer: None,
                shutdown_on_eof: true,
            }),
            Endpoint::Unix(path) => Ok(Connected {
                transport: unix::connect(path).await?,
                bearer: None,
                shutdown_on_eof: false,
            }),
        }
    }
}

async fn read_bearer(path: &Path) -> Result<SensitiveString, error::Error> {
    let file = match File::open(path).await {
        Ok(file) => file,
        Err(error) => {
            return Err(error::Error::Io {
                operation: Operation::TokenFile,
                kind: error.kind(),
            });
        }
    };
    let mut contents = String::new();
    let size = match file
        .take(TOKEN_FILE_LIMIT + 1)
        .read_to_string(&mut contents)
        .await
    {
        Ok(size) => size,
        Err(error) => {
            return Err(error::Error::Io {
                operation: Operation::TokenFile,
                kind: error.kind(),
            });
        }
    };
    let trimmed = contents.trim_ascii();
    if size as u64 > TOKEN_FILE_LIMIT || trimmed.is_empty() {
        return Err(error::Error::InvalidBearerToken);
    }
    Ok(SensitiveString::new(trimmed))
}

fn usable_path(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| !path.as_os_str().is_empty())
}
