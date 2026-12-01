//! One outbound handshake and ordered numbered replay per connection.

mod command;
mod command_budget;
mod negotiation;
mod session;

pub(crate) use command::{IncomingCommand, QueuedCommand, command_id};
pub(crate) use command_budget::CommandPermit;
pub(crate) use negotiation::{Negotiated, ReplyActivity};
pub(crate) use session::{Inbound, Link};

use crate::error::Error;

fn recoverable(error: &Error) -> bool {
    matches!(
        error,
        Error::Transport(_)
            | Error::Welcome
            | Error::Confirm
            | Error::Disconnected
            | Error::CommandBudget
            | Error::StopResults
    )
}
