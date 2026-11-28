//! Select the configured transport and register its bearer with the output filter.

use std::path::PathBuf;
use std::sync::Arc;

use runner_core::{
    Connected, ConnectionSettings, Connector, Error, OutputFilter, TransportKind, async_trait,
};
use runner_transport::{stdio, unix, websocket};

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
                let bearer = websocket::read_token(token_file).await?;
                self.filter.register_token(&bearer)?;
                let transport = websocket::connect(url, &bearer).await?;
                Ok(Connected {
                    transport,
                    bearer: Some(bearer),
                    shutdown_on_eof: false,
                })
            }
            Endpoint::Stdio => Ok(Connected {
                transport: stdio::process(),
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

fn usable_path(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| !path.as_os_str().is_empty())
}
