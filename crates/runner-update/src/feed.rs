//! HTTPS release requests with bounded manifests and streaming part verification.

use std::sync::Arc;
use std::time::Duration;

use reqwest::{Client, Response, redirect};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::ring};
use url::{ParseError, Url};

use crate::Error;
use crate::files::PartDigest;
use crate::manifest::{MAX_MANIFEST, Part};

pub(super) struct Feed {
    pub(super) manifest: Url,
    client: Client,
    loopback: bool,
}

impl Feed {
    pub(super) fn new(manifest: Url, loopback: bool) -> Result<Self, Error> {
        if !allowed(&manifest, loopback) {
            return Err(Error::Configuration);
        }
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .or(Err(Error::Configuration))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .redirect(redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() < 5 && allowed(attempt.url(), loopback) {
                    attempt.follow()
                } else {
                    attempt.error("invalid release redirect")
                }
            }))
            .build()
            .or(Err(Error::Configuration))?;
        Ok(Self {
            manifest,
            client,
            loopback,
        })
    }

    async fn get(&self, url: Url) -> Result<Response, Error> {
        let response = self.client.get(url).send().await.or(Err(Error::Download))?;
        if !response.status().is_success() {
            return Err(Error::Download);
        }
        Ok(response)
    }

    pub(super) async fn manifest(&self) -> Result<(Vec<u8>, Url), Error> {
        let mut response = self.get(self.manifest.clone()).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.or(Err(Error::Download))? {
            if chunk.len() > MAX_MANIFEST - bytes.len() {
                return Err(Error::Manifest);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, response.url().clone()))
    }

    pub(super) fn part_url(&self, manifest: &Url, part: &Part) -> Result<Url, Error> {
        let url = match Url::parse(&part.url) {
            Ok(url) if url.scheme() == "https" => url,
            Err(ParseError::RelativeUrlWithoutBase) => {
                manifest.join(&part.url).or(Err(Error::Manifest))?
            }
            _ => return Err(Error::Manifest),
        };
        if !allowed(&url, self.loopback) {
            return Err(Error::Manifest);
        }
        Ok(url)
    }

    pub(super) async fn download(
        &self,
        url: Url,
        part: &Part,
        file: &mut File,
    ) -> Result<(), Error> {
        let mut response = self.get(url).await?;
        if response
            .content_length()
            .is_some_and(|size| size != part.size_bytes)
        {
            return Err(Error::Part);
        }
        let mut digest = PartDigest::new(part);
        while let Some(chunk) = response.chunk().await.or(Err(Error::Download))? {
            digest.add(&chunk)?;
            file.write_all(&chunk).await.or(Err(Error::Store))?;
        }
        digest.finish()?;
        file.flush().await.or(Err(Error::Store))
    }
}

fn allowed(url: &Url, loopback: bool) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.host().is_some()
        && (url.scheme() == "https"
            || (loopback
                && url.scheme() == "http"
                && matches!(
                    url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback()
                )))
}
