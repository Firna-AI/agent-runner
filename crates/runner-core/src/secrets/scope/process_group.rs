//! A macOS process group led by the crash watchdog.

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::process::{Child, Command};

use super::{ToolError, Watchdog};

// A group with stopped jobs can receive SIGHUP when its parent dies.
const WATCH: &str = r#"
trap '' HUP PIPE
printf r >&0 || :
IFS= read -r _ || :
kill -KILL "-$$"
"#;

pub(in crate::secrets) struct Scope {
    group: Option<Pid>,
    watchdog: Watchdog,
}

impl Scope {
    pub(in crate::secrets) fn spawn(mut command: Command) -> Result<(Self, Child), ToolError> {
        let mut watch = Command::new("/bin/sh");
        watch.args(["-c", WATCH, "approved-run-watchdog"]);
        let watchdog = Watchdog::spawn(watch).or(Err(ToolError::RunFailed))?;
        let group = watchdog
            .child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
            .ok_or(ToolError::RunFailed)?;
        let scope = Self {
            group: Some(group),
            watchdog,
        };
        let lease = scope
            .watchdog
            .inherit_until_exec()
            .or(Err(ToolError::RunFailed))?;
        command.process_group(group.as_raw_nonzero().get());
        // SAFETY: this closure only retains the lifetime descriptor while
        // fork sets up group membership and exec closes the descriptor.
        unsafe {
            command.pre_exec(move || {
                let _lease = &lease;
                Ok(())
            });
        }
        let child = command.spawn().or(Err(ToolError::RunFailed))?;
        Ok((scope, child))
    }

    pub(in crate::secrets) async fn watchdog_exited(&self) {
        self.watchdog.exited().await;
    }

    pub(in crate::secrets) async fn finish(&mut self) -> Result<(), ToolError> {
        self.signal();
        self.watchdog.wait().await?;
        Ok(())
    }

    fn signal(&mut self) {
        if let Some(group) = self.group.take() {
            let _ = kill_process_group(group, Signal::KILL);
        }
        self.watchdog.release();
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.signal();
    }
}
