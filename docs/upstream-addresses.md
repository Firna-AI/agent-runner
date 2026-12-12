# Upstream addresses

This doc holds the requirements and the decisions in force for the
addresses that the gateway may connect to. It covers the address check,
the refused addresses, the answers, the development switch, and the
sidecar binary. [Credential sidecar](credential-sidecar.md) gives the
gateway, its routes, and the upstream of a login.
[Sidecar stores](sidecar-stores.md) gives the logins and their refresh.
The terms are those of the [architecture doc](architecture.md#terms).

A backend can let its users name the upstream of a login. A public host
name can resolve to a loopback or private address, such as a metadata
server or a database in the network of the backend. Only a check of the
resolved address stops such a name.

## The check

- A gateway that a backend serves checks the address of each connection
  that it makes. This holds for each connection to a model upstream, and
  for each connection to the token endpoint of a refresh.
- The gateway resolves each host name itself. It connects only to an
  address that passed the check.
- A host that is an IP address gets the same check.
- When a name resolves to refused and permitted addresses, the gateway
  connects only to the permitted addresses.
- Rejected alternative: a check of the upstream when the backend saves
  the login. Reason: a name can resolve to another address before a
  request uses it.
- The check adds to the rule of
  [Gateway routes](credential-sidecar.md#gateway-routes) that upstream
  requests use HTTPS, with HTTP allowed on numeric loopback addresses.

## Refused addresses

The gateway refuses the addresses of these kinds. It refuses each IPv4
address of the table also in its IPv4-mapped IPv6 form, `::ffff:a.b.c.d`.

| Kind | IPv4 | IPv6 |
| --- | --- | --- |
| Loopback | `127.0.0.0/8` | `::1` |
| Private | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16` | None |
| Link-local | `169.254.0.0/16` | `fe80::/10` |
| Shared | `100.64.0.0/10` | None |
| Unique local | None | `fc00::/7` |
| Unspecified | `0.0.0.0` | `::` |
| Multicast | `224.0.0.0/4` | `ff00::/8` |

- Each other address passes the check.

## The answers

- A model request whose upstream has no permitted address gets HTTP 403
  with the type `permission_error` and the code `model_upstream_refused`.
  Its message is `The gateway may not connect to the model upstream.`
- The gateway makes no connection to a refused address.
- Rejected alternative: HTTP 502 with `model_upstream_unavailable`, as
  for an upstream that the gateway cannot reach. Reason: the agent
  program repeats a 502, and this request cannot succeed.
- An upstream that the gateway cannot resolve or reach still gets HTTP
  502 with `model_upstream_unavailable`.
- A refused token endpoint fails the refresh. The request then gets HTTP
  403 with `login_unavailable`, as for each failed refresh that
  [Refresh](sidecar-stores.md#refresh) gives.

## The development switch

- A backend can let its gateway also connect to loopback addresses:
  `127.0.0.0/8`, `::1`, and the IPv4-mapped form of `127.0.0.0/8`.
- The other kinds of the table stay refused with the switch.
- The switch is off by default. A backend keeps it off in production.
- Reason: development and tests run their upstreams on loopback.

## The sidecar binary

- The sidecar binary makes no address check.
- Rejected alternative: the same check in the binary. Reason: its
  operator names each upstream in its private settings, and local
  fixtures use loopback upstreams.
