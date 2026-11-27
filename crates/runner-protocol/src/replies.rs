//! Connection-local replies that stay outside the outbox.

use crate::files::reads::{FileDiffReply, FileReadReply};
use crate::optional_reports::SkillReadReply;
use crate::tagged::tagged_enum;

tagged_enum! {
    /// A reply to a command, sent only on its connection.
    Reply {
        /// The result of a file read.
        FileRead(FileReadReply) = "files.read.result",
        /// The result of a file diff.
        FileDiff(FileDiffReply) = "files.diff.result",
        /// The result of a skill read.
        SkillRead(SkillReadReply) = "skill.read.result",
    }
}
