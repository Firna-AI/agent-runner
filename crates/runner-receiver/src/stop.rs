//! Match connection-local Stop results to the send that requested them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use runner_protocol::stop::{MAX_STOP_REQUESTS, StopCancelResult};
use runner_protocol::wire::PositiveCount;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use crate::error::Error;

pub(crate) struct StopRequests {
    requests: Mutex<Requests>,
    slots: Arc<Semaphore>,
}

#[derive(Default)]
struct Requests {
    last: u64,
    pending: BTreeMap<PositiveCount, Pending>,
}

struct Pending {
    send: oneshot::Sender<bool>,
    _slot: OwnedSemaphorePermit,
}

pub(crate) struct StopRequest<'a> {
    requests: &'a StopRequests,
    pub(crate) number: PositiveCount,
    result: oneshot::Receiver<bool>,
    sent: bool,
}

impl Default for StopRequests {
    fn default() -> Self {
        Self {
            requests: Mutex::default(),
            slots: Arc::new(Semaphore::new(MAX_STOP_REQUESTS)),
        }
    }
}

impl StopRequests {
    pub(crate) async fn begin(&self) -> Result<StopRequest<'_>, Error> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .or(Err(Error::Closed))?;
        let mut requests = self.requests.lock().or(Err(Error::Closed))?;
        let number = PositiveCount::new(requests.last + 1).map_err(Error::CommandEncoding)?;
        let (send, result) = oneshot::channel();
        requests.last = number.get();
        requests
            .pending
            .insert(number, Pending { send, _slot: slot });
        Ok(StopRequest {
            requests: self,
            number,
            result,
            sent: false,
        })
    }

    pub(crate) fn resolve(&self, result: StopCancelResult) -> Result<(), Error> {
        let pending = self
            .requests
            .lock()
            .or(Err(Error::Closed))?
            .pending
            .remove(&result.request);
        if let Some(pending) = pending {
            let _ = pending.send.send(result.known);
        }
        Ok(())
    }
}

impl StopRequest<'_> {
    /// Hold the slot until the result arrives if the caller drops this request.
    pub(crate) fn sent(&mut self) {
        self.sent = true;
    }

    pub(crate) async fn known(mut self) -> Result<bool, Error> {
        (&mut self.result).await.or(Err(Error::Closed))
    }
}

impl Drop for StopRequest<'_> {
    fn drop(&mut self) {
        if !self.sent
            && let Ok(mut requests) = self.requests.requests.lock()
        {
            requests.pending.remove(&self.number);
        }
    }
}
