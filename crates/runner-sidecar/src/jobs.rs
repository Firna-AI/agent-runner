//! Gateway-owned work that must finish after its request ends.

use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

#[derive(Clone, Default)]
pub(crate) struct Jobs {
    pub(crate) tracker: TaskTracker,
    pub(crate) stopping: CancellationToken,
}

impl Jobs {
    pub(crate) async fn finish(&self) {
        self.stopping.cancel();
        self.tracker.close();
        self.tracker.wait().await;
    }
}
