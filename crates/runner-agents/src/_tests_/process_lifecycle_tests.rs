//! Verify signal, reap, and file removal order on each process stop path.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::task::{Context, Waker};
use std::time::Duration;

use rustix::process::Signal;
use tokio::sync::oneshot;
use tokio::time::advance;
use tracing::Level;
use unimock::{MockFn, Unimock, matching};

use crate::AgentProcesses;
use crate::process_platform::{
    LeaderState, MockLeader, MockLiveMembers, MockReap, MockRemoveFiles, MockSignal,
};

use super::tracing_capture::{Capture, Fields};
use super::{ProcessGroup, ProcessGuard};

fn register(platform: &Unimock) -> (AgentProcesses, ProcessGuard) {
    let processes = AgentProcesses::default();
    let ((), guard) = processes
        .register(|| Ok(((), Box::new(platform.clone()))))
        .unwrap();
    (processes, guard)
}

#[tokio::test(start_paused = true)]
async fn graceful_close_kills_before_reaping_an_exited_leader() {
    let platform = Unimock::new((
        MockLeader
            .each_call(matching!())
            .returns(LeaderState::Exited),
        MockSignal.next_call(matching!(&Signal::TERM)).returns(()),
        MockLiveMembers.next_call(matching!()).returns(true),
        MockLiveMembers.next_call(matching!()).returns(false),
        MockSignal.next_call(matching!(&Signal::KILL)).returns(()),
        MockReap.next_call(matching!(_)).returns(true),
        MockRemoveFiles.next_call(matching!()).returns(()),
    ));
    let group = Arc::new(ProcessGroup::new(Box::new(platform.clone()), Weak::new()));
    let mut close = pin!(group.close());
    let mut context = Context::from_waker(Waker::noop());
    assert!(close.as_mut().poll(&mut context).is_pending());
    advance(Duration::from_millis(24)).await;
    assert!(close.as_mut().poll(&mut context).is_pending());
    advance(Duration::from_millis(1)).await;
    assert!(close.as_mut().poll(&mut context).is_ready());
}

#[tokio::test(start_paused = true)]
async fn graceful_close_at_deadline_kills_before_reaping() {
    let platform = Unimock::new((
        MockLeader
            .each_call(matching!())
            .returns(LeaderState::Running),
        MockSignal.next_call(matching!(&Signal::TERM)).returns(()),
        MockSignal.next_call(matching!(&Signal::KILL)).returns(()),
        MockReap.next_call(matching!(_)).returns(true),
        MockRemoveFiles.next_call(matching!()).returns(()),
    ));
    let group = Arc::new(ProcessGroup::new(Box::new(platform.clone()), Weak::new()));
    let mut close = pin!(group.close());
    let mut context = Context::from_waker(Waker::noop());
    assert!(close.as_mut().poll(&mut context).is_pending());
    advance(Duration::from_millis(4999)).await;
    assert!(close.as_mut().poll(&mut context).is_pending());
    advance(Duration::from_millis(1)).await;
    assert!(close.as_mut().poll(&mut context).is_ready());
}

#[tokio::test]
async fn graceful_close_never_signals_a_group_with_a_reaped_leader() {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let platform = Unimock::new((
        MockLeader
            .each_call(matching!())
            .returns(LeaderState::Reaped),
        MockReap.next_call(matching!(_)).returns(true),
        MockRemoveFiles.next_call(matching!()).returns(()),
    ));
    let group = Arc::new(ProcessGroup::new(Box::new(platform.clone()), Weak::new()));
    group.close().await;
    assert_eq!(
        capture.events().as_slice(),
        [warning(
            "an agent process was reaped outside the runner, so its process group gets no further signal"
        )]
    );
}

#[tokio::test]
async fn graceful_close_warns_when_the_leader_is_reaped_during_grace() {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let platform = Unimock::new((
        MockLeader
            .each_call(matching!())
            .returns(LeaderState::Running)
            .once()
            .then()
            .returns(LeaderState::Reaped),
        MockSignal.next_call(matching!(&Signal::TERM)).returns(()),
        MockReap.next_call(matching!(_)).returns(true),
        MockRemoveFiles.next_call(matching!()).returns(()),
    ));
    let group = Arc::new(ProcessGroup::new(Box::new(platform.clone()), Weak::new()));
    group.close().await;
    assert_eq!(
        capture.events().as_slice(),
        [warning(
            "an agent process was reaped outside the runner, so its process group gets no further signal"
        )]
    );
}

fn warning(message: &str) -> (Level, Fields) {
    (
        Level::WARN,
        Fields(vec![("message".to_owned(), message.to_owned())]),
    )
}

#[tokio::test]
async fn drop_waits_for_reap_before_removing_private_files() {
    let (platform, mut exit) = blocked_reap();
    let (_processes, guard) = register(&platform);
    let group = guard.group.clone();
    drop(guard);
    exit.wait_for_reap_attempt().await;
    exit.record_pending_and_release();
    group.wait_finished().await;
    exit.assert_finished();
}

#[tokio::test]
async fn force_stop_waits_for_cleanup_across_cancelled_and_concurrent_calls() {
    let (first_platform, mut first_exit) = blocked_reap();
    let (second_platform, mut second_exit) = blocked_reap();
    let (processes, first_guard) = register(&first_platform);
    let ((), second_guard) = processes
        .register(|| Ok(((), Box::new(second_platform.clone()))))
        .unwrap();
    let mut context = Context::from_waker(Waker::noop());
    {
        let mut cancelled = pin!(processes.force_stop());
        assert!(
            cancelled.as_mut().poll(&mut context).is_pending(),
            "force stop returned before the leader exited"
        );
        assert_eq!(
            [first_exit.signal.try_recv(), second_exit.signal.try_recv()],
            [Ok(Signal::KILL), Ok(Signal::KILL)],
            "force stop must signal both groups before waiting for either exit"
        );
    }
    first_exit.wait_for_reap_attempt().await;
    second_exit.wait_for_reap_attempt().await;
    let mut again = pin!(processes.force_stop());
    let another_handle = processes.clone();
    let mut concurrent = pin!(another_handle.force_stop());
    assert!(again.as_mut().poll(&mut context).is_pending());
    assert!(concurrent.as_mut().poll(&mut context).is_pending());
    first_exit.record_pending_and_release();
    second_exit.record_pending_and_release();
    tokio::join!(again, concurrent);
    first_exit.assert_finished();
    second_exit.assert_finished();
    first_guard.close().await;
    second_guard.close().await;
}

#[derive(Debug, PartialEq, Eq)]
enum CleanupEvent {
    WaitingForExit,
    PendingObserved,
    Reaped,
    FilesRemoved,
}

struct ExitGate {
    signal: mpsc::Receiver<Signal>,
    entered: oneshot::Receiver<()>,
    release: mpsc::Sender<()>,
    events: Arc<Mutex<Vec<CleanupEvent>>>,
}

impl ExitGate {
    async fn wait_for_reap_attempt(&mut self) {
        (&mut self.entered).await.unwrap();
    }

    fn record_pending_and_release(&self) {
        {
            let mut events = self.events.lock().unwrap();
            assert_eq!(
                *events,
                [CleanupEvent::WaitingForExit],
                "cleanup ran before the leader exited"
            );
            events.push(CleanupEvent::PendingObserved);
        }
        self.release.send(()).unwrap();
    }

    fn assert_finished(&self) {
        assert_eq!(
            *self.events.lock().unwrap(),
            [
                CleanupEvent::WaitingForExit,
                CleanupEvent::PendingObserved,
                CleanupEvent::Reaped,
                CleanupEvent::FilesRemoved,
            ]
        );
    }
}

fn blocked_reap() -> (Unimock, ExitGate) {
    let (record_signal, signal) = mpsc::channel();
    let (record_entered, entered) = oneshot::channel();
    let (release, wait_for_exit) = mpsc::channel();
    let record_entered = Mutex::new(Some(record_entered));
    let wait_for_exit = Mutex::new(wait_for_exit);
    let events = Arc::new(Mutex::new(Vec::new()));
    let reap_events = events.clone();
    let file_events = events.clone();
    let platform = Unimock::new((
        MockLeader
            .each_call(matching!())
            .returns(LeaderState::Running),
        MockSignal
            .next_call(matching!(&Signal::KILL))
            .answers_arc(Arc::new(move |_, signal| {
                let _ = record_signal.send(signal);
            })),
        MockReap
            .next_call(matching!(_))
            .answers_arc(Arc::new(move |_, _| {
                reap_events
                    .lock()
                    .unwrap()
                    .push(CleanupEvent::WaitingForExit);
                let _ = record_entered.lock().unwrap().take().unwrap().send(());
                let _ = wait_for_exit.lock().unwrap().recv();
                reap_events.lock().unwrap().push(CleanupEvent::Reaped);
                true
            })),
        MockRemoveFiles
            .some_call(matching!())
            .answers_arc(Arc::new(move |_| {
                file_events.lock().unwrap().push(CleanupEvent::FilesRemoved);
            }))
            .once(),
    ));
    (
        platform,
        ExitGate {
            signal,
            entered,
            release,
            events,
        },
    )
}
