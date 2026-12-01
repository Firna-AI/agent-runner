//! One delegated cgroup v2 per command, including detached sessions.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::io::{Errno, fcntl_dupfd_cloexec, write};
use tokio::process::{Child, Command};
use uuid::Uuid;

use super::{ToolError, Watchdog};

const WATCH: &str = r#"
trap '' PIPE
printf r >&0 || :
IFS= read -r _ || :
[ -d "$1" ] || exit 0
printf 1 > "$1/cgroup.kill" || exit 1
[ -x /bin/rmdir ] || exit 0
while ! /bin/rmdir -- "$1"; do
    read -r key value < "$1/cgroup.events" || break
    [ "$key:$value" = populated:1 ] && [ -x /bin/sleep ] || break
    /bin/sleep 0.01
done
"#;

pub(in crate::secrets) struct Scope {
    group: Group,
    watchdog: Watchdog,
}

impl Scope {
    pub(in crate::secrets) fn spawn(mut command: Command) -> Result<(Self, Child), ToolError> {
        let group = Group::create().or(Err(ToolError::ScopeUnavailable))?;
        let mut watch = Command::new("/bin/sh");
        watch
            .args(["-c", WATCH, "approved-run-watchdog"])
            .arg(&group.path);
        let watchdog = Watchdog::spawn(watch).or(Err(ToolError::RunFailed))?;
        let scope = Self { group, watchdog };
        let procs = fcntl_dupfd_cloexec(&scope.group.procs, 3).or(Err(ToolError::RunFailed))?;
        let lease = scope
            .watchdog
            .inherit_until_exec()
            .or(Err(ToolError::RunFailed))?;
        command.process_group(0);
        // SAFETY: the post-fork closure uses only a preopened descriptor and
        // the async-signal-safe write syscall. The lease closes at exec.
        unsafe {
            command.pre_exec(move || {
                let _lease = &lease;
                match write(&procs, b"0") {
                    Ok(1) => Ok(()),
                    _ => Err(Errno::NOTSUP.into()),
                }
            });
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) if error.raw_os_error() == Some(Errno::NOTSUP.raw_os_error()) => {
                return Err(ToolError::ScopeUnavailable);
            }
            Err(_) => return Err(ToolError::RunFailed),
        };
        Ok((scope, child))
    }

    pub(in crate::secrets) async fn watchdog_exited(&self) {
        self.watchdog.exited().await;
    }

    pub(in crate::secrets) async fn finish(&mut self) -> Result<(), ToolError> {
        self.signal();
        if self.watchdog.wait().await?.success() {
            Ok(())
        } else {
            Err(ToolError::RunFailed)
        }
    }

    fn signal(&mut self) {
        self.group.kill();
        self.watchdog.release();
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.signal();
    }
}

struct Group {
    path: PathBuf,
    procs: File,
    kill: Option<File>,
}

impl Group {
    fn create() -> io::Result<Self> {
        let path = parent()?.join(format!("approved-run-{}", Uuid::new_v4()));
        fs::create_dir(&path)?;
        match Self::open(path.clone()) {
            Ok(group) => Ok(group),
            Err(error) => {
                let _ = fs::remove_dir(path);
                Err(error)
            }
        }
    }

    fn open(path: PathBuf) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.write(true);
        let procs = options.open(path.join("cgroup.procs"))?;
        let kill_path = path.join("cgroup.kill");
        options.open(&kill_path)?.write_all(b"1")?;
        let kill = options.open(kill_path)?;
        Ok(Self {
            path,
            procs,
            kill: Some(kill),
        })
    }

    fn kill(&mut self) {
        if let Some(mut handle) = self.kill.take() {
            let _ = handle.write_all(b"1");
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
        let _ = fs::remove_dir(&self.path);
    }
}

fn parent() -> io::Result<PathBuf> {
    let groups = fs::read("/proc/self/cgroup")?;
    let relative = groups
        .split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"0::/"))
        .ok_or(io::ErrorKind::Unsupported)?;
    let relative = Path::new(OsStr::from_bytes(relative));
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Path::new("/sys/fs/cgroup").join(relative))
}
