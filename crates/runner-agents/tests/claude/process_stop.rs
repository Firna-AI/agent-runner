//! Exercise process shutdown through the driver with a real Claude fixture.

use std::fs;
#[cfg(target_os = "linux")]
use std::future::Future;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::pin::pin;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use runner_agents::{AgentProcesses, Driver};
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentStart, Settings};
use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};
use serde::Deserialize;
use tempfile::TempDir;
#[cfg(target_os = "linux")]
use tokio::io::AsyncWriteExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
#[cfg(target_os = "linux")]
use tokio::task::yield_now;
#[cfg(target_os = "linux")]
use tokio::time::advance;
use tokio::time::timeout;

use super::support::{bounded, request, settings};

struct HoldingAgent {
    root: TempDir,
    settings: Settings,
    listener: UnixListener,
}

#[derive(Deserialize)]
struct RunningAgent {
    pid: i32,
    directory: PathBuf,
}

impl HoldingAgent {
    fn new(exit_on_term: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut settings = settings(&root);
        settings.agents.claude.path =
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_hold.py"));
        let env = root.path().join("agent.env");
        fs::write(
            &env,
            format!("LC_ALL=C\nTZ=UTC\nFIXTURE_EXIT_ON_TERM={exit_on_term}\n"),
        )
        .unwrap();
        settings.agents.env_file = Some(env);
        let listener = UnixListener::bind(root.path().join("fixture.sock")).unwrap();
        Self {
            root,
            settings,
            listener,
        }
    }

    fn request(&self) -> AgentStart {
        request(&self.settings, Agent::Claude, LoginKind::ApiKey)
    }

    fn listen_for_descendants(&self) -> UnixListener {
        UnixListener::bind(self.root.path().join("descendant.sock")).unwrap()
    }

    async fn ready(&self) -> (RunningAgent, BufReader<UnixStream>) {
        let (control, _) = self.listener.accept().await.unwrap();
        let mut control = BufReader::new(control);
        let mut ready = String::new();
        control.read_line(&mut ready).await.unwrap();
        (serde_json::from_str(&ready).unwrap(), control)
    }
}

impl RunningAgent {
    fn pid(&self) -> Pid {
        Pid::from_raw(self.pid).unwrap()
    }
}

#[tokio::test]
async fn an_agent_start_after_force_stop_fails_and_prepares_no_files() {
    let fixture = HoldingAgent::new(false);
    let processes = AgentProcesses::default();
    let driver = bounded(Driver::discover(&fixture.settings))
        .await
        .unwrap()
        .with_processes(processes.clone());
    bounded(processes.force_stop()).await;
    let before = paths_under(fixture.root.path());

    let result = bounded(driver.start(fixture.request())).await;

    assert_eq!(paths_under(fixture.root.path()), before);
    assert_eq!(result.err(), Some(AgentError::Failed));
}

#[tokio::test]
async fn force_stop_reaps_every_agent_and_removes_its_files() {
    let fixture = HoldingAgent::new(false);
    let descendants = fixture.listen_for_descendants();
    let processes = AgentProcesses::default();
    let driver = bounded(Driver::discover(&fixture.settings))
        .await
        .unwrap()
        .with_processes(processes.clone());
    let first = bounded(driver.start(fixture.request())).await.unwrap();
    let second = bounded(driver.start(fixture.request())).await.unwrap();
    let (first_agent, _first_control) = bounded(fixture.ready()).await;
    let (second_agent, _second_control) = bounded(fixture.ready()).await;
    let (first_descendant, _) = bounded(descendants.accept()).await.unwrap();
    let (second_descendant, _) = bounded(descendants.accept()).await.unwrap();
    assert_ne!(first_agent.pid, second_agent.pid);
    for agent in [&first_agent, &second_agent] {
        assert_eq!(test_kill_process(agent.pid()), Ok(()));
        assert!(agent.directory.is_dir());
    }

    bounded(processes.force_stop()).await;

    for agent in [first_agent, second_agent] {
        assert_eq!(test_kill_process(agent.pid()), Err(Errno::SRCH));
        assert!(!agent.directory.try_exists().unwrap());
    }
    for mut descendant in [first_descendant, second_descendant] {
        let eof = timeout(Duration::from_secs(10), descendant.read(&mut [0])).await;
        assert!(
            matches!(eof, Ok(Ok(0))),
            "descendant connection did not reach EOF after force stop: {eof:?}"
        );
    }
    bounded(first.close()).await;
    bounded(second.close()).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn graceful_close_ends_on_the_next_poll_with_only_a_zombie_leader() {
    let fixture = HoldingAgent::new(true);
    let (session, agent, mut control) = drive_paused(async {
        let driver = Driver::discover(&fixture.settings).await.unwrap();
        let session = driver.start(fixture.request()).await.unwrap();
        let (agent, control) = fixture.ready().await;
        (session, agent, control)
    })
    .await
    .expect("fixture did not start");
    let mut close = pin!(session.close());
    drive_paused(async {
        let mut term = [0];
        tokio::select! {
            _ = &mut close => panic!("close finished before the leader could exit"),
            result = control.read_exact(&mut term) => result.unwrap(),
        };
        assert_eq!(&term, b"T");
        control.write_all(b"X").await.unwrap();
        let stat = format!("/proc/{}/stat", agent.pid);
        loop {
            let contents =
                fs::read_to_string(&stat).expect("close reaped the leader before the poll");
            if contents.rsplit_once(')').unwrap().1.starts_with(" Z ") {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("fixture did not reach the zombie state");

    let completed = drive_paused(async {
        advance(Duration::from_millis(25)).await;
        close.await
    })
    .await;
    assert!(
        completed.is_some(),
        "close stayed pending after the zombie poll"
    );
    assert_eq!(test_kill_process(agent.pid()), Err(Errno::SRCH));
}

#[cfg(target_os = "linux")]
async fn drive_paused<T>(work: impl Future<Output = T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(10);
    tokio::select! {
        result = work => Some(result),
        () = async { while Instant::now() < deadline { yield_now().await; } } => None,
    }
}

fn paths_under(root: &Path) -> Vec<PathBuf> {
    fn visit(path: &Path, paths: &mut Vec<PathBuf>) {
        let mut entries = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect::<Vec<_>>();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            paths.push(path.clone());
            if path.is_dir() {
                visit(&path, paths);
            }
        }
    }

    let mut paths = Vec::new();
    visit(root, &mut paths);
    paths
}
