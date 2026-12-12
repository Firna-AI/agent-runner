//! The addresses that the gateway may connect to, and the name lookup that
//! keeps only those addresses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::net::lookup_host;
use url::{Host, Url};

/// The addresses that a gateway client may connect to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum AddressRule {
    /// Each address. The operator of the TOML settings names each upstream.
    Any,
    /// Each address that is not loopback, private, link-local, shared,
    /// unique-local, unspecified, or multicast. `loopback` also permits the
    /// loopback addresses.
    Public { loopback: bool },
}

impl AddressRule {
    /// Whether the rule permits a connection to `address`. An IPv4-mapped
    /// IPv6 address counts as its IPv4 address.
    pub(crate) fn permits(self, address: IpAddr) -> bool {
        match self {
            Self::Any => true,
            Self::Public { loopback } => match address.to_canonical() {
                IpAddr::V4(address) => permits_v4(address, loopback),
                IpAddr::V6(address) => permits_v6(address, loopback),
            },
        }
    }

    /// Refuse a URL whose host is an address literal that the rule does not
    /// permit. A host name passes, because the resolver checks its addresses.
    pub(crate) fn check_literal(self, url: &Url) -> Result<(), AddressRefused> {
        let address = match url.host() {
            Some(Host::Ipv4(address)) => IpAddr::V4(address),
            Some(Host::Ipv6(address)) => IpAddr::V6(address),
            Some(Host::Domain(_)) | None => return Ok(()),
        };
        self.permits(address).then_some(()).ok_or(AddressRefused)
    }
}

fn permits_v4(address: Ipv4Addr, loopback: bool) -> bool {
    !((address.is_loopback() && !loopback)
        || address.is_private()
        || address.is_link_local()
        || is_shared(address)
        || address.is_unspecified()
        || address.is_multicast())
}

fn permits_v6(address: Ipv6Addr, loopback: bool) -> bool {
    !((address.is_loopback() && !loopback)
        || address.is_unicast_link_local()
        || address.is_unique_local()
        || address.is_unspecified()
        || address.is_multicast())
}

/// The shared address space 100.64.0.0/10. The std predicate for it is not
/// stable.
fn is_shared(address: Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    first == 100 && (second & 0b1100_0000) == 0b0100_0000
}

/// The rule refused each address of the upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("[runner-sidecar/destination] upstream address refused")]
pub(crate) struct AddressRefused;

/// The lookup of an upstream host name failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("[runner-sidecar/destination] upstream lookup failed")]
pub struct LookupFailed;

/// Looks up the addresses of an upstream host name.
#[cfg_attr(test, unimock::unimock(api = LookupMock))]
#[async_trait::async_trait]
pub(crate) trait Lookup: Send + Sync {
    async fn lookup(&self, host: &str) -> Result<Vec<SocketAddr>, LookupFailed>;
}

/// The lookup of the operating system, through `getaddrinfo` on the
/// blocking pool, as the default resolver of reqwest does.
pub(crate) struct SystemLookup;

#[async_trait::async_trait]
impl Lookup for SystemLookup {
    async fn lookup(&self, host: &str) -> Result<Vec<SocketAddr>, LookupFailed> {
        let addresses = lookup_host((host, 0)).await.or(Err(LookupFailed))?;
        Ok(addresses.collect())
    }
}

/// The resolver of the gateway client. It passes on only the addresses that
/// its rule permits, so that the client connects only to them.
pub(crate) struct CheckedResolver {
    rule: AddressRule,
    lookup: Arc<dyn Lookup>,
}

impl CheckedResolver {
    pub(crate) fn new(rule: AddressRule, lookup: Arc<dyn Lookup>) -> Self {
        Self { rule, lookup }
    }
}

impl Resolve for CheckedResolver {
    /// Look up `name` and keep the permitted addresses in their order. Fail
    /// with `AddressRefused` when the lookup finds addresses and the rule
    /// permits none of them. A lookup failure stays a lookup failure.
    fn resolve(&self, name: Name) -> Resolving {
        let rule = self.rule;
        let lookup = self.lookup.clone();
        Box::pin(async move {
            let found = lookup.lookup(name.as_str()).await?;
            let permitted: Vec<SocketAddr> = found
                .iter()
                .copied()
                .filter(|address| rule.permits(address.ip()))
                .collect();
            if permitted.is_empty() && !found.is_empty() {
                return Err(AddressRefused.into());
            }
            let addresses: Addrs = Box::new(permitted.into_iter());
            Ok(addresses)
        })
    }
}

#[cfg(test)]
#[path = "_tests_/destination_tests.rs"]
mod destination_tests;
