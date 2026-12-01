//! HTTP handshakes that establish a WebSocket before frame parsing begins.

use std::io::ErrorKind;

use base64::{Engine, engine::general_purpose::STANDARD};
use http::Uri;
use http::header::HeaderValue;
use http::uri::PathAndQuery;
use httparse::{Header, Request, Response, Status};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use ring::rand::{SecureRandom, SystemRandom};
use runner_protocol::sensitive::SensitiveString;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::bearer;
use crate::error::{Error, Operation};
use crate::upgrade_io::{UpgradeIo, io_error, read_head, write_head};

const MAX_HEADERS: usize = 64;
const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const INVALID_RESPONSE: Error = Error::WebSocket {
    operation: Operation::Upgrade,
};

/// Send a client upgrade and validate the server's response.
pub(crate) async fn client<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    uri: &Uri,
    authorization: &HeaderValue,
) -> Result<UpgradeIo<S>, Error> {
    let host = uri.authority().ok_or(Error::InvalidWebSocketUrl)?;
    let mut nonce = [0; 16];
    if SystemRandom::new().fill(&mut nonce).is_err() {
        return Err(io_error(ErrorKind::Other));
    }
    let key = STANDARD.encode(nonce);
    let target = uri.path_and_query().map_or("/", PathAndQuery::as_str);
    let slash = if target.starts_with('?') { "/" } else { "" };
    let mut request = format!(
        "GET {slash}{target} HTTP/1.1\r\nHost: {host}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nAuthorization: "
    )
    .into_bytes();
    request.extend_from_slice(authorization.as_bytes());
    request.extend_from_slice(b"\r\n\r\n");
    write_head(&mut stream, &request).await?;

    let (stream, response) = read_head(stream).await?;
    validate_response(&response, &accept_value(key.as_bytes()))?;
    Ok(stream)
}

/// Validate a client upgrade, send the response, and extract its credential.
pub(crate) async fn server<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
) -> Result<(UpgradeIo<S>, SensitiveString), Error> {
    let (mut stream, bytes) = read_head(stream).await?;
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = Request::new(&mut headers);
    let Some(key) = request_key(&mut request, &bytes) else {
        write_head(&mut stream, b"HTTP/1.1 400 Bad Request\r\n\r\n").await?;
        return Err(Error::InvalidUpgradeRequest);
    };
    let accept = accept_value(key);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    write_head(&mut stream, response.as_bytes()).await?;

    let mut values = header_values(request.headers, "Authorization");
    let token = match (values.next(), values.next()) {
        (None, _) => return Err(Error::MissingBearerToken),
        (Some(_), Some(_)) => return Err(Error::InvalidBearerToken),
        (Some(value), None) => bearer::from_header(value)?,
    };
    Ok((stream, token))
}

fn request_key<'a>(request: &mut Request<'_, 'a>, bytes: &'a [u8]) -> Option<&'a [u8]> {
    if !matches!(request.parse(bytes), Ok(Status::Complete(_)))
        || request.method != Some("GET")
        || request.version != Some(1)
        || !request
            .path
            .is_some_and(|path| !path.contains('#') && path.parse::<Uri>().is_ok())
        || !websocket_headers(request.headers)
        || unique_header(request.headers, "Host").is_none_or(|host| host.is_empty())
        || unique_header(request.headers, "Sec-WebSocket-Version") != Some(b"13")
    {
        return None;
    }
    unique_header(request.headers, "Sec-WebSocket-Key").filter(|key| valid_key(key))
}

fn validate_response(bytes: &[u8], expected_accept: &str) -> Result<(), Error> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = Response::new(&mut headers);
    if !matches!(response.parse(bytes), Ok(Status::Complete(_))) {
        return Err(INVALID_RESPONSE);
    }
    let status = response.code.ok_or(INVALID_RESPONSE)?;
    if status != 101 {
        return Err(Error::UpgradeRefused { status });
    }
    if response.version != Some(1)
        || !websocket_headers(response.headers)
        || unique_header(response.headers, "Sec-WebSocket-Accept")
            != Some(expected_accept.as_bytes())
        || header_values(response.headers, "Sec-WebSocket-Extensions")
            .next()
            .is_some()
        || header_values(response.headers, "Sec-WebSocket-Protocol")
            .next()
            .is_some()
    {
        return Err(INVALID_RESPONSE);
    }
    Ok(())
}

fn websocket_headers(headers: &[Header<'_>]) -> bool {
    unique_header(headers, "Upgrade").is_some_and(|value| value.eq_ignore_ascii_case(b"websocket"))
        && header_values(headers, "Connection")
            .flat_map(|value| value.split(|byte| *byte == b','))
            .any(|value| value.trim_ascii().eq_ignore_ascii_case(b"upgrade"))
}

fn unique_header<'a>(headers: &[Header<'a>], name: &str) -> Option<&'a [u8]> {
    let mut values = header_values(headers, name);
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn header_values<'h, 'a>(
    headers: &'h [Header<'a>],
    name: &'h str,
) -> impl Iterator<Item = &'a [u8]> + 'h {
    headers
        .iter()
        .filter(move |header| header.name.eq_ignore_ascii_case(name))
        .map(|header| header.value)
}

/// A 16-byte nonce ends in one Base64 digit with four zero padding bits.
fn valid_key(key: &[u8]) -> bool {
    let [digits @ .., b'A' | b'Q' | b'g' | b'w', b'=', b'='] = key else {
        return false;
    };
    digits.len() == 21
        && digits
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

fn accept_value(key: &[u8]) -> String {
    let mut digest = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    digest.update(key);
    digest.update(WEBSOCKET_GUID);
    STANDARD.encode(digest.finish().as_ref())
}
