//! WebSocket dialing and server upgrade for the runner protocol.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

use http::Uri;
use http::header::HeaderValue;
use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use runner_protocol::sensitive::SensitiveString;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio_websockets::{ClientBuilder, Config, Limits, ServerBuilder};

use crate::bearer;
use crate::error::{Error, Operation};
use crate::frame::Transport;
use crate::tls;
use crate::upgrade;
use crate::websocket_io::WebSocketTransport;

#[cfg(test)]
#[path = "_tests_/websocket_upgrade_tests.rs"]
mod websocket_upgrade_tests;

/// Dial a WebSocket endpoint with the runner token from a file.
///
/// The token file holds a single bearer credential, with optional surrounding
/// ASCII whitespace. The `wss` scheme uses Rustls with system trust roots.
/// The `ws` scheme can only dial an IP loopback address or `localhost`.
pub async fn connect(url: &str, token_file: &Path) -> Result<Box<dyn Transport>, Error> {
    let Endpoint { uri, address } = Endpoint::parse(url)?;
    let token = bearer::read_token(token_file).await?;
    let header = bearer::authorization(&token)?;
    match address {
        Address::Loopback(addresses) => {
            connect_stream(dial(addresses.as_slice()).await?, &uri, &header).await
        }
        Address::Secure { host, port } => {
            let connector = tls::connector()?;
            let stream = dial((host.as_str(), port)).await?;
            let stream = tls::wrap(connector, host, stream).await?;
            connect_stream(stream, &uri, &header).await
        }
    }
}

async fn connect_stream(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    uri: &Uri,
    authorization: &HeaderValue,
) -> Result<Box<dyn Transport>, Error> {
    let stream = upgrade::client(stream, uri, authorization).await?;
    let stream = ClientBuilder::new()
        .config(config())
        .limits(limits())
        .take_over(stream);
    Ok(Box::new(WebSocketTransport::new(stream)))
}

/// An upgraded connection and the bearer credential presented by its peer.
pub struct AcceptedWebSocket {
    /// The credential to verify before accepting the runner.
    pub token: SensitiveString,
    /// The upgraded transport.
    pub transport: Box<dyn Transport>,
}

impl fmt::Debug for AcceptedWebSocket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AcceptedWebSocket")
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

/// Upgrade an accepted byte stream and read its bearer credential.
///
/// The caller supplies a stream with any required server-side TLS already
/// established. The caller decides whether the presented credential is valid
/// for its runner before sending a protocol `welcome`.
pub async fn accept(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
) -> Result<AcceptedWebSocket, Error> {
    let (stream, token) = upgrade::server(stream).await?;
    let stream = ServerBuilder::new()
        .config(config())
        .limits(limits())
        .serve(stream);
    Ok(AcceptedWebSocket {
        token,
        transport: Box::new(WebSocketTransport::new(stream)),
    })
}

fn config() -> Config {
    Config::default().frame_size(MAX_TRANSPORT_BYTES)
}

fn limits() -> Limits {
    Limits::default().max_payload_len(Some(MAX_TRANSPORT_BYTES))
}

struct Endpoint {
    uri: Uri,
    address: Address,
}

impl Endpoint {
    fn parse(url: &str) -> Result<Self, Error> {
        let Ok(uri) = url.parse::<Uri>() else {
            return Err(Error::InvalidWebSocketUrl);
        };
        let authority = uri.authority().ok_or(Error::InvalidWebSocketUrl)?;
        let host = authority.host();
        if host.is_empty() || authority.as_str().contains('@') || url.contains('#') {
            return Err(Error::InvalidWebSocketUrl);
        }
        let port = if authority.as_str() == host {
            None
        } else {
            let port = authority.port_u16().filter(|port| *port != 0);
            Some(port.ok_or(Error::InvalidWebSocketUrl)?)
        };

        let address = match uri.scheme_str() {
            Some("wss") => Address::Secure {
                host: unbracket(host).to_owned(),
                port: port.unwrap_or(443),
            },
            Some("ws") => Address::Loopback(loopback_addresses(host, port.unwrap_or(80))?),
            _ => return Err(Error::InvalidWebSocketUrl),
        };
        Ok(Self { uri, address })
    }
}

enum Address {
    Secure { host: String, port: u16 },
    Loopback(Vec<SocketAddr>),
}

async fn dial(address: impl ToSocketAddrs) -> Result<TcpStream, Error> {
    match TcpStream::connect(address).await {
        Ok(stream) => Ok(stream),
        Err(error) => Err(Error::Io {
            operation: Operation::Connect,
            kind: error.kind(),
        }),
    }
}

fn loopback_addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, Error> {
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.") {
        return Ok(vec![
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        ]);
    }
    match unbracket(host).parse::<IpAddr>() {
        Ok(ip) if ip.to_canonical().is_loopback() => Ok(vec![SocketAddr::new(ip, port)]),
        _ => Err(Error::NonLoopbackWebSocket),
    }
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}
