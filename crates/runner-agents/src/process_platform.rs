//! Unix process-group operations and private process files.

use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::{fs, io, str};

use rustix::io::Errno;
#[cfg(target_os = "linux")]
use rustix::process::test_kill_process;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, WaitOptions, kill_process_group, test_kill_process_group,
    waitid, waitpid,
};
use tempfile::TempDir;

use crate::storage::Storage;

/// What a non-reaping wait knows about the group leader.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaderState {
    /// The wait has no exit report. Stop and continue reports can occur here.
    Running,
    /// The leader has exited and its PID is still reserved.
    Exited,
    /// The leader no longer belongs to the runner as a waitable child.
    Reaped,
}

/// Operations on a single process group and its private files.
#[cfg_attr(
    test,
    unimock::unimock(api = [MockLeader, MockLiveMembers, MockSignal, MockReap, MockRemoveFiles])
)]
pub(crate) trait Platform: Send {
    /// Inspect the leader without reaping it.
    fn leader(&self) -> LeaderState;
    /// Check whether a non-zombie member accepts signal zero.
    fn has_live_members(&self) -> bool;
    /// Deliver a signal to the group.
    fn signal(&self, signal: Signal);
    /// Reap the leader if it has exited, or wait for exit when requested.
    fn reap(&self, options: WaitOptions) -> bool;
    /// Remove the private process folder after the leader has been reaped.
    fn remove_files(&mut self);
}

/// The leader PID and files owned by a Unix agent process.
pub(crate) struct UnixProcess {
    pid: Pid,
    directory: Option<TempDir>,
    _storage: Arc<Storage>,
}

impl UnixProcess {
    /// Retain the storage lock and private folder through the reap.
    pub(crate) fn new(pid: Pid, directory: TempDir, storage: Arc<Storage>) -> Self {
        Self {
            pid,
            directory: Some(directory),
            _storage: storage,
        }
    }
}

impl Platform for UnixProcess {
    fn leader(&self) -> LeaderState {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        loop {
            match waitid(WaitId::Pid(self.pid), options) {
                Ok(Some(status)) if status.exited() || status.killed() || status.dumped() => {
                    return LeaderState::Exited;
                }
                Ok(_) => return LeaderState::Running,
                Err(Errno::CHILD) => return LeaderState::Reaped,
                Err(Errno::INTR) => continue,
                Err(error) => {
                    tracing::warn!(%error, "could not check the agent process exit");
                    return LeaderState::Running;
                }
            }
        }
    }

    fn has_live_members(&self) -> bool {
        match test_kill_process_group(self.pid) {
            Ok(()) => group_signal_reached_live_member(self.pid),
            Err(Errno::PERM | Errno::SRCH) => false,
            Err(_) => true,
        }
    }

    fn signal(&self, signal: Signal) {
        let _ = kill_process_group(self.pid, signal);
    }

    fn reap(&self, options: WaitOptions) -> bool {
        loop {
            match waitpid(Some(self.pid), options) {
                Ok(Some((_, status))) if status.exited() || status.signaled() => return true,
                Ok(None) => return false,
                Err(Errno::CHILD) => return true,
                Ok(Some(_)) | Err(Errno::INTR) => continue,
                Err(error) => {
                    tracing::warn!(%error, "could not reap the agent process");
                    return false;
                }
            }
        }
    }

    fn remove_files(&mut self) {
        if let Some(directory) = self.directory.take()
            && let Err(error) = directory.close()
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(kind = ?error.kind(), "could not remove the private agent process folder");
        }
    }
}

/// macOS returns `EPERM` when no member can take the group signal.
#[cfg(not(target_os = "linux"))]
fn group_signal_reached_live_member(_: Pid) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn group_signal_reached_live_member(group: Pid) -> bool {
    proc_has_live_member(group).unwrap_or(true)
}

#[cfg(target_os = "linux")]
fn proc_has_live_member(group: Pid) -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let pid = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok());
        let Some(pid) = pid.filter(|pid| *pid > 0).and_then(Pid::from_raw) else {
            continue;
        };
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) => continue,
            Err(error) => return Err(error),
        };
        let (state, member_group) = proc_stat(&stat).ok_or(io::ErrorKind::InvalidData)?;
        if member_group == group.as_raw_pid()
            && !matches!(state, "Z" | "X" | "x")
            && test_kill_process(pid).is_ok()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The command name can contain spaces and parentheses, including `)`.
#[cfg(target_os = "linux")]
fn proc_stat(stat: &[u8]) -> Option<(&str, i32)> {
    let command_end = stat.iter().rposition(|byte| *byte == b')')?;
    let mut fields = str::from_utf8(&stat[command_end + 1..])
        .ok()?
        .split_ascii_whitespace();
    let state = fields.next()?;
    let group = fields.nth(1)?.parse().ok()?;
    Some((state, group))
}
