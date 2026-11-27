//! Rustls client setup using the platform trust store.

use std::sync::Arc;

use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::ring};
use tokio_rustls::{TlsConnector, client::TlsStream};

use crate::error::{Error, Operation};
use crate::upgrade_io::io_error;

/// Configure TLS with the platform's root certificates.
pub(crate) fn connector() -> Result<TlsConnector, Error> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        return Err(Error::TlsConfiguration);
    }

    let builder = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()));
    let Ok(builder) = builder.with_safe_default_protocol_versions() else {
        return Err(Error::TlsConfiguration);
    };
    let config = builder.with_root_certificates(roots).with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Establish and verify TLS before writing the WebSocket request.
pub(crate) async fn wrap(
    connector: TlsConnector,
    host: String,
    stream: TcpStream,
) -> Result<TlsStream<TcpStream>, Error> {
    let Ok(name) = ServerName::try_from(host) else {
        return Err(Error::WebSocket {
            operation: Operation::Upgrade,
        });
    };
    match connector.connect(name, stream).await {
        Ok(stream) => Ok(stream),
        Err(error) => Err(io_error(error.kind())),
    }
}
