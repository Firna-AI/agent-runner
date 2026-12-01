//! Match connection-local Stop results to the send that requested them.

use std::collections::BTreeMap;
use std::sync::Mutex;

use runner_protocol::stop::{MAX_STOP_REQUESTS, StopCancelResult};
use runner_protocol::wire::PositiveCount;
use tokio::sync::{oneshot, watch};

use crate::error::Error;

#[derive(Default)]
pub(crate) struct StopRequests {
    requests: Mutex<Requests>,
    released: watch::Sender<()>,
}

#[derive(Default)]
struct Requests {
    last: u64,
    pending: BTreeMap<PositiveCount, oneshot::Sender<bool>>,
}

pub(crate) struct StopRequest<'a> {
    requests: &'a StopRequests,
    pub(crate) number: PositiveCount,
    result: oneshot::Receiver<bool>,
    sent: bool,
}

impl StopRequests {
    pub(crate) fn releases(&self) -> watch::Receiver<()> {
        self.released.subscribe()
    }

    pub(crate) fn has_capacity(&self) -> Result<bool, Error> {
        Ok(self.requests.lock().or(Err(Error::Closed))?.has_capacity())
    }

    pub(crate) fn try_begin(&self) -> Result<Option<StopRequest<'_>>, Error> {
        let mut requests = self.requests.lock().or(Err(Error::Closed))?;
        if !requests.has_capacity() {
            return Ok(None);
        }
        let number = PositiveCount::new(requests.last + 1).map_err(Error::CommandEncoding)?;
        let (send, result) = oneshot::channel();
        requests.last = number.get();
        requests.pending.insert(number, send);
        Ok(Some(StopRequest {
            requests: self,
            number,
            result,
            sent: false,
        }))
    }

    pub(crate) fn resolve(&self, result: StopCancelResult) -> Result<(), Error> {
        if let Some(pending) = self.remove(result.request)? {
            let _ = pending.send(result.known);
        }
        Ok(())
    }

    fn remove(&self, number: PositiveCount) -> Result<Option<oneshot::Sender<bool>>, Error> {
        let pending = self
            .requests
            .lock()
            .or(Err(Error::Closed))?
            .pending
            .remove(&number);
        if pending.is_some() {
            self.released.send_replace(());
        }
        Ok(pending)
    }
}

impl Requests {
    fn has_capacity(&self) -> bool {
        self.pending.len() < MAX_STOP_REQUESTS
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
        if !self.sent {
            let _ = self.requests.remove(self.number);
        }
    }
}
