//! Run direct replies off the engine loop and bind them to the active connection.

use std::future::Future;
use std::sync::Arc;

use runner_protocol::ids::CommandId;
use runner_protocol::replies::Reply;

use crate::error::Error;
use crate::link::{CommandPermit, Negotiated, ReplyActivity};

use super::engine::Engine;
use super::update_jobs::ServiceJobs;

impl Engine {
    /// Run the reply work while its connection can receive the result.
    pub(super) async fn connection_reply(
        &mut self,
        id: &CommandId,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
        permit: CommandPermit,
        work: impl Future<Output = Result<Reply, Error>> + Send + 'static,
    ) -> Result<(), Error> {
        if self.shared.services.filter.identity(id.as_str()).is_err() {
            return self.shared.invalid(None).await;
        }
        let activity = ReplyActivity::begin(&jobs.pending);
        self.jobs.spawn(async move {
            let reply = async {
                let Ok(_slot) = negotiated.reply_slots.acquire().await else {
                    return Ok(());
                };
                drop(permit);
                let reply = work.await?;
                let _ = negotiated.replies.send(activity.with_reply(reply)).await;
                Ok(())
            };
            tokio::select! {
                biased;
                _ = negotiated.replies.closed() => Ok(()),
                result = reply => result,
            }
        });
        Ok(())
    }
}
