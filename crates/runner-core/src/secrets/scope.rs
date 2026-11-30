//! The process boundary and its runner-independent lifetime signal.

#[cfg(target_os = "linux")]
mod cgroup;
#[cfg(target_os = "macos")]
mod process_group;

use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net;
use std::process::{ExitStatus, Stdio};

use rustix::io::fcntl_dupfd_cloexec;
use tokio::net::UnixStream;
use tokio::process::{Child, Command};

use super::wire::ToolError;

#[cfg(target_os = "linux")]
pub(super) use self::cgroup::Scope;
#[cfg(target_os = "macos")]
pub(super) use self::process_group::Scope;

struct Watchdog {
    lease: Option<UnixStream>,
    child: Child,
}

impl Watchdog {
    fn spawn(command: Command) -> io::Result<Self> {
        let (mut lease, input) = net::UnixStream::pair()?;
        let child = {
            let mut command = command;
            command
                .env_clear()
                .stdin(Stdio::from(OwnedFd::from(input)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()?
        };
        let mut ready = [0];
        lease.read_exact(&mut ready)?;
        if ready != *b"r" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        lease.set_nonblocking(true)?;
        let lease = UnixStream::from_std(lease)?;
        Ok(Self {
            lease: Some(lease),
            child,
        })
    }

    // The pre-exec child holds this descriptor until exec or exit. Even if
    // the runner dies during spawn, the watchdog sees EOF only after scope
    // enrollment finishes or the child aborts.
    fn inherit_until_exec(&self) -> io::Result<OwnedFd> {
        let lease = self.lease.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        Ok(fcntl_dupfd_cloexec(lease, 3)?)
    }

    async fn exited(&self) {
        if let Some(lease) = &self.lease {
            let _ = lease.readable().await;
        }
    }

    fn release(&mut self) {
        self.lease = None;
    }

    async fn wait(&mut self) -> Result<ExitStatus, ToolError> {
        self.child.wait().await.or(Err(ToolError::RunFailed))
    }
}
