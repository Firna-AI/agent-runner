//! Events that pause a store operation until the test releases it.

use tokio::sync::oneshot::{self, Receiver, Sender};

pub(super) struct Gate {
    started: Sender<()>,
    release: Receiver<()>,
}

impl Gate {
    pub(super) fn new() -> (Self, Receiver<()>, Sender<()>) {
        let (started, entered) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        (
            Self {
                started,
                release: wait,
            },
            entered,
            release,
        )
    }

    pub(super) async fn wait(self) -> Result<(), oneshot::error::RecvError> {
        let _ = self.started.send(());
        self.release.await
    }
}
