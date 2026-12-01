# Deployment

These example systemd units run the runner and the credential sidecar on
one Linux host. Install the binaries at the paths in the units. Set the
paths to the pinned agent programs in `runner.toml`. The runner connects
out to its backend. The sidecar can listen on loopback when the agents
reach it on the same host.

## Service accounts and files

- Create separate `agent-runner` and `agent-runner-sidecar` system users and
  groups. The runner and its agents use `agent-runner`. The sidecar uses
  `agent-runner-sidecar`.
- Give the runner access to the configured roots, its settings file, and
  any backend connection token file. The example makes
  `/var/lib/agent-runner` available for `runner.state_file`. Set the first
  root to the working directory of the agents.
- Keep the sidecar settings and credential files under the sidecar
  account. Use mode `0600` for those files and `0700` for their private
  directories. Put the rotating credential files in
  `/var/lib/agent-runner-sidecar` and give the sidecar write access to
  that directory so it can replace them. Set `revocations_file` in
  `sidecar.toml` to a path in the same state directory. Keep both the
  settings and the state directory inaccessible to the runner and its agents.
- Keep all logins out of the runner's environment and `agents.env_file`.
  Provision GitHub and provider logins in the credential sidecar. The
  runner warns once at startup if either environment source defines a
  GitHub or provider login variable.

See the [runner settings example](../crates/runner-cli/README.md#quick-start)
and [sidecar provisioning](credential-sidecar.md#first-sign-in).

## `agent-runner-sidecar.service`

```ini
[Unit]
Description=Agent runner credential sidecar
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=agent-runner-sidecar
Group=agent-runner-sidecar
UMask=0077
StateDirectory=agent-runner-sidecar
StateDirectoryMode=0700
ExecStart=/usr/local/bin/agent-runner-sidecar --config /etc/agent-runner-sidecar/sidecar.toml
Restart=on-failure
OOMPolicy=continue
KillMode=control-group

[Install]
WantedBy=multi-user.target
```

## `agent-runner.service`

```ini
[Unit]
Description=Agent runner
Wants=network-online.target agent-runner-sidecar.service
After=network-online.target agent-runner-sidecar.service

[Service]
Type=simple
User=agent-runner
Group=agent-runner
UMask=0077
StateDirectory=agent-runner
StateDirectoryMode=0700
ExecStart=/usr/local/bin/agent-runner run --config /etc/agent-runner/runner.toml
Restart=on-failure
OOMPolicy=continue
KillMode=control-group
Delegate=yes

[Install]
WantedBy=multi-user.target
```

`OOMPolicy=continue` lets the unit continue if the kernel kills one of its
processes for lack of memory. `KillMode=control-group` includes remaining
child processes when systemd stops the service.
Approved secret commands require a Linux host with cgroup v2 and
`cgroup.kill`. `Delegate=yes` lets the runner create a cgroup for each
command. [Approved secret commands](secrets.md#the-run)

## Self-update

The example units use host-installed binaries. Set this in `runner.toml`.

```toml
[update]
enabled = false
```

For a signed self-updating install, give the install owner control of the
execution paths and keep the entire `update.root/status` directory private
to the runner and install owner. The install owner trusts the runner's
handshake records in that directory. Use host isolation, such as a mount
namespace for agents that omits the directory. File mode alone provides
no isolation when agents share the runner's UID and filesystem view. Keep
self-update off on such a host. The host installs and updates the sidecar.

See the [install and supervisor example](../crates/runner-update/README.md#quick-start)
and the [update off switch](updates.md#the-off-switch).
