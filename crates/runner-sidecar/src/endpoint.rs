//! Validation and composition of trusted provider endpoints.

use url::{Host, Url};

use crate::error::Error;

pub(crate) fn resolve_endpoint(url: Option<&Url>, default: &str) -> Result<Url, Error> {
    match url {
        Some(url) => Ok(url.clone()),
        None => parse_endpoint(default),
    }
}

pub(crate) fn parse_endpoint(input: &str) -> Result<Url, Error> {
    let url = Url::parse(input).or(Err(Error::Settings))?;
    check_endpoint(&url)?;
    Ok(url)
}

pub(crate) fn check_endpoint(url: &Url) -> Result<(), Error> {
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || !(url.scheme() == "https" || (url.scheme() == "http" && is_loopback(url)))
    {
        return Err(Error::Settings);
    }
    Ok(())
}

pub(crate) fn append(base: &Url, path: &str, query: Option<&str>) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}{}", base.path().trim_end_matches('/'), path));
    url.set_query(query);
    url
}

pub(crate) fn routed_endpoint(base: &Url, origin: &str, custom: bool) -> Result<Url, Error> {
    if origin == "NO_CONSTRAINT" {
        return Ok(base.clone());
    }
    let candidate = parse_endpoint(origin)?;
    if candidate.path() != "/" {
        return Err(Error::Settings);
    }
    if custom {
        return (candidate.origin() == base.origin())
            .then(|| base.clone())
            .ok_or(Error::Settings);
    }
    if candidate.scheme() != "https"
        || candidate.port().is_some()
        || !candidate
            .domain()
            .is_some_and(|host| host == "chatgpt.com" || host.ends_with(".chatgpt.com"))
    {
        return Err(Error::Settings);
    }
    Ok(candidate)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}
