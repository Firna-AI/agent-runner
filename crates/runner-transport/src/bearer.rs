//! Authorization header handling for the WebSocket upgrade.

use std::path::Path;

use http::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use runner_protocol::sensitive::SensitiveString;
use tokio::fs;
use tokio::io::AsyncReadExt;

use crate::error::{Error, Operation};
use crate::upgrade_io::MAX_UPGRADE_BYTES;

pub(crate) async fn read_token(path: &Path) -> Result<SensitiveString, Error> {
    let file = match fs::File::open(path).await {
        Ok(file) => file,
        Err(error) => return Err(token_file_error(error.kind())),
    };
    let mut contents = String::new();
    let mut reader = file.take(MAX_UPGRADE_BYTES + 1);
    let size = match reader.read_to_string(&mut contents).await {
        Ok(size) => size,
        Err(error) => return Err(token_file_error(error.kind())),
    };
    let token = contents.trim_ascii();
    if size as u64 > MAX_UPGRADE_BYTES || !valid_token(token) {
        return Err(Error::InvalidBearerToken);
    }
    Ok(SensitiveString::new(token))
}

fn token_file_error(kind: std::io::ErrorKind) -> Error {
    Error::Io {
        operation: Operation::TokenFile,
        kind,
    }
}

pub(crate) fn authorization(token: &SensitiveString) -> Result<HeaderValue, Error> {
    let mut header = match HeaderValue::from_str(&format!("Bearer {}", token.expose())) {
        Ok(header) => header,
        Err(_) => return Err(Error::InvalidBearerToken),
    };
    header.set_sensitive(true);
    Ok(header)
}

pub(crate) fn from_headers(headers: &HeaderMap) -> Result<SensitiveString, Error> {
    let header = headers
        .get(AUTHORIZATION)
        .ok_or(Error::MissingBearerToken)?;
    let Ok(value) = header.to_str() else {
        return Err(Error::InvalidBearerToken);
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return Err(Error::InvalidBearerToken);
    };
    let token = token.trim_start_matches(' ');
    if !scheme.eq_ignore_ascii_case("Bearer") || !valid_token(token) {
        return Err(Error::InvalidBearerToken);
    }
    Ok(SensitiveString::new(token))
}

fn valid_token(token: &str) -> bool {
    let value = token.trim_end_matches('=');
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
        })
}
