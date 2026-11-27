//! Rustls client setup using the platform trust store.

use std::sync::Arc;

use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::ring};
use tokio_websockets::Connector;

use crate::error::Error;

pub(crate) fn connector() -> Result<Connector, Error> {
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
    Ok(Connector::Rustls(TlsConnector::from(Arc::new(config))))
}
