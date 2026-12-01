//! Match connection-local Stop results to the send that requested them.

use std::collections::BTreeMap;
use std::sync::Mutex;

use runner_protocol::stop::StopCancelResult;
use runner_protocol::wire::PositiveCount;
use tokio::sync::oneshot;

use crate::error::Error;

#[derive(Default)]
pub(crate) struct StopRequests(Mutex<Requests>);

#[derive(Default)]
struct Requests {
    last: u64,
    pending: BTreeMap<PositiveCount, oneshot::Sender<bool>>,
}

pub(crate) struct StopRequest<'a> {
    requests: &'a StopRequests,
    pub(crate) number: PositiveCount,
    result: oneshot::Receiver<bool>,
}

impl StopRequests {
    pub(crate) fn begin(&self) -> Result<StopRequest<'_>, Error> {
        let mut requests = self.0.lock().or(Err(Error::Closed))?;
        let number = PositiveCount::new(requests.last + 1).map_err(Error::CommandEncoding)?;
        let (send, result) = oneshot::channel();
        requests.last = number.get();
        requests.pending.insert(number, send);
        Ok(StopRequest {
            requests: self,
            number,
            result,
        })
    }

    pub(crate) fn resolve(&self, result: StopCancelResult) -> Result<(), Error> {
        let send = self
            .0
            .lock()
            .or(Err(Error::Closed))?
            .pending
            .remove(&result.request);
        if let Some(send) = send {
            let _ = send.send(result.known);
        }
        Ok(())
    }
}

impl StopRequest<'_> {
    pub(crate) async fn known(mut self) -> Result<bool, Error> {
        (&mut self.result).await.or(Err(Error::Closed))
    }
}

impl Drop for StopRequest<'_> {
    fn drop(&mut self) {
        if let Ok(mut requests) = self.requests.0.lock() {
            requests.pending.remove(&self.number);
        }
    }
}
