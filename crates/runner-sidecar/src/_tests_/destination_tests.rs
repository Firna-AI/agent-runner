//! The address rule through the checked resolver with a mocked lookup, and
//! the check of address literals.

use std::net::SocketAddr;
use std::sync::Arc;

use reqwest::dns::{Name, Resolve as _};
use unimock::{MockFn as _, Unimock, matching};
use url::Url;

use super::{AddressRefused, AddressRule, CheckedResolver, LookupFailed, LookupMock};

const PUBLIC: AddressRule = AddressRule::Public { loopback: false };
const DEVELOPMENT: AddressRule = AddressRule::Public { loopback: true };

/// The first and the last loopback address of each family, and the
/// IPv4-mapped form.
const LOOPBACK: &[&str] = &["127.0.0.0", "127.255.255.255", "::1", "::ffff:127.0.0.1"];

/// The first and the last address of each other refused range, and the
/// IPv4-mapped form of each IPv4 kind.
const OTHER_REFUSED: &[&str] = &[
    "10.0.0.0",
    "10.255.255.255",
    "::ffff:10.0.0.1",
    "172.16.0.0",
    "172.31.255.255",
    "::ffff:172.16.0.1",
    "192.168.0.0",
    "192.168.255.255",
    "::ffff:192.168.0.1",
    "169.254.0.0",
    "169.254.255.255",
    "::ffff:169.254.169.254",
    "100.64.0.0",
    "100.127.255.255",
    "::ffff:100.64.0.1",
    "0.0.0.0",
    "::ffff:0.0.0.0",
    "224.0.0.0",
    "239.255.255.255",
    "::ffff:224.0.0.1",
    "fe80::",
    "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    "fc00::",
    "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    "::",
    "ff00::",
    "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
];

/// The neighbours just outside each refused range, and public addresses.
const PERMITTED: &[&str] = &[
    "126.255.255.255",
    "128.0.0.0",
    "::2",
    "9.255.255.255",
    "11.0.0.0",
    "172.15.255.255",
    "172.32.0.0",
    "192.167.255.255",
    "192.169.0.0",
    "169.253.255.255",
    "169.255.0.0",
    "100.63.255.255",
    "100.128.0.0",
    "0.0.0.1",
    "223.255.255.255",
    "240.0.0.0",
    "fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    "fec0::",
    "fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    "fe00::",
    "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    "8.8.8.8",
    "2606:4700:4700::1111",
    "::ffff:8.8.8.8",
];

/// What the resolver gives for the name `upstream.test`.
#[derive(Debug, PartialEq)]
enum Resolved {
    Addresses(Vec<SocketAddr>),
    Refused,
    LookupFailure,
    OtherError,
}

#[tokio::test]
async fn public_rule_refuses_each_kind_and_permits_the_addresses_around_it() {
    for address in LOOPBACK.iter().chain(OTHER_REFUSED).copied() {
        let resolved = resolve(PUBLIC, Ok(sockets(&[address]))).await;
        assert_eq!(resolved, Resolved::Refused, "{address}");
    }
    for address in PERMITTED.iter().copied() {
        let resolved = resolve(PUBLIC, Ok(sockets(&[address]))).await;
        assert_eq!(
            resolved,
            Resolved::Addresses(sockets(&[address])),
            "{address}"
        );
    }
}

#[tokio::test]
async fn loopback_switch_permits_loopback_and_still_refuses_the_other_kinds() {
    for address in LOOPBACK.iter().chain(PERMITTED).copied() {
        let resolved = resolve(DEVELOPMENT, Ok(sockets(&[address]))).await;
        assert_eq!(
            resolved,
            Resolved::Addresses(sockets(&[address])),
            "{address}"
        );
    }
    for address in OTHER_REFUSED.iter().copied() {
        let resolved = resolve(DEVELOPMENT, Ok(sockets(&[address]))).await;
        assert_eq!(resolved, Resolved::Refused, "{address}");
    }
}

#[tokio::test]
async fn any_rule_permits_each_address() {
    let all: Vec<&str> = LOOPBACK
        .iter()
        .chain(OTHER_REFUSED)
        .chain(PERMITTED)
        .copied()
        .collect();
    let resolved = resolve(AddressRule::Any, Ok(sockets(&all))).await;
    assert_eq!(resolved, Resolved::Addresses(sockets(&all)));
}

#[tokio::test]
async fn resolver_refuses_a_name_only_when_it_refuses_each_found_address() {
    let mixed = [
        "127.0.0.1",
        "8.8.8.8",
        "::1",
        "2606:4700:4700::1111",
        "10.0.0.1",
        "1.1.1.1",
    ];
    let cases = [
        (
            "refused and permitted addresses",
            Ok(sockets(&mixed)),
            Resolved::Addresses(sockets(&["8.8.8.8", "2606:4700:4700::1111", "1.1.1.1"])),
        ),
        (
            "only refused addresses",
            Ok(sockets(&["127.0.0.1", "::1", "169.254.169.254"])),
            Resolved::Refused,
        ),
        (
            "no address",
            Ok(Vec::new()),
            Resolved::Addresses(Vec::new()),
        ),
        ("lookup failure", Err(LookupFailed), Resolved::LookupFailure),
    ];
    for (case, found, expected) in cases {
        assert_eq!(resolve(PUBLIC, found).await, expected, "{case}");
    }
}

#[test]
fn literal_check_refuses_refused_address_literals_and_passes_host_names() {
    let refused = Err(AddressRefused);
    let cases = [
        (PUBLIC, "http://127.0.0.1:8080/v1", refused),
        (PUBLIC, "http://[::1]:8080/", refused),
        (PUBLIC, "http://[::ffff:127.0.0.1]/", refused),
        (PUBLIC, "http://169.254.169.254/latest", refused),
        (PUBLIC, "http://[::ffff:169.254.169.254]/", refused),
        (PUBLIC, "https://[fd00::1]/", refused),
        (PUBLIC, "https://8.8.8.8/", Ok(())),
        (PUBLIC, "https://[2606:4700:4700::1111]/", Ok(())),
        (PUBLIC, "https://localhost/", Ok(())),
        (DEVELOPMENT, "http://127.0.0.1:8080/", Ok(())),
        (DEVELOPMENT, "http://[::1]:8080/", Ok(())),
        (DEVELOPMENT, "http://[::ffff:127.0.0.1]/", Ok(())),
        (DEVELOPMENT, "http://10.0.0.1/", refused),
        (AddressRule::Any, "http://127.0.0.1/", Ok(())),
        (AddressRule::Any, "http://10.0.0.1/", Ok(())),
    ];
    for (rule, url, expected) in cases {
        let checked = rule.check_literal(&Url::parse(url).unwrap());
        assert_eq!(checked, expected, "{rule:?} {url}");
    }
}

async fn resolve(rule: AddressRule, found: Result<Vec<SocketAddr>, LookupFailed>) -> Resolved {
    let lookup = Unimock::new(
        LookupMock::lookup
            .some_call(matching!("upstream.test"))
            .returns(found),
    );
    let resolver = CheckedResolver::new(rule, Arc::new(lookup));
    match resolver
        .resolve("upstream.test".parse::<Name>().unwrap())
        .await
    {
        Ok(addresses) => Resolved::Addresses(addresses.collect()),
        Err(error) if error.is::<AddressRefused>() => Resolved::Refused,
        Err(error) if error.is::<LookupFailed>() => Resolved::LookupFailure,
        Err(_) => Resolved::OtherError,
    }
}

fn sockets(addresses: &[&str]) -> Vec<SocketAddr> {
    addresses
        .iter()
        .map(|address| SocketAddr::new(address.parse().unwrap(), 0))
        .collect()
}
