//! File command replies and attachment intake outside the report queue.

use std::ops::Range;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use runner_protocol::codec::encoded_size;
use runner_protocol::files::reads::{
    DiffContent, FileContent, FileDiff, FileDiffOutcome, FileDiffReply, FileEncoding, FileError,
    FileRead, FileReadOutcome, FileReadReply,
};
use runner_protocol::ids::{CommandId, RootId};
use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use runner_protocol::optional_reports::{
    SkillError, SkillErrorCode, SkillRead, SkillReadOutcome, SkillReadReply,
};
use runner_protocol::replies::Reply;
use runner_protocol::wire::Count;

use crate::error::Error;
use crate::file_service::{CapturedDiff, CapturedFile, PatchLine, mask_ranges, unavailable_file};
use crate::filter::OutputFilter;
use crate::link::{CommandPermit, Negotiated, ReplyActivity};
use crate::settings::RootSettings;

use super::Shared;
use super::engine::Engine;
use super::update_jobs::ServiceJobs;

pub(super) enum FileReadJob {
    Read(FileRead),
    Diff(FileDiff),
    Skill(SkillRead),
}

impl Engine {
    pub(super) async fn file_reply(
        &mut self,
        job: FileReadJob,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
        permit: CommandPermit,
    ) -> Result<(), Error> {
        if self
            .shared
            .services
            .filter
            .identity(job.id().as_str())
            .is_err()
        {
            return self.shared.invalid(None).await;
        }
        let shared = self.shared.clone();
        let activity = ReplyActivity::begin(&jobs.pending);
        self.jobs.spawn(async move {
            let reply = async {
                let Ok(_slot) = negotiated.reply_slots.acquire().await else {
                    return Ok(());
                };
                drop(permit);
                let reply = shared.read_reply(job).await?;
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

impl FileReadJob {
    fn id(&self) -> &CommandId {
        match self {
            Self::Read(request) => &request.command_id,
            Self::Diff(request) => &request.command_id,
            Self::Skill(request) => &request.command_id,
        }
    }
}

impl Shared {
    fn file_root(&self, id: &RootId) -> Result<&RootSettings, FileError> {
        self.settings
            .roots
            .iter()
            .find(|root| &root.id == id)
            .ok_or_else(unavailable_file)
    }

    async fn read_reply(&self, job: FileReadJob) -> Result<Reply, Error> {
        let operations = self.services.files.operations();
        let filter = &self.services.filter;
        Ok(match job {
            FileReadJob::Read(request) => {
                let result = match self.file_root(&request.root_id) {
                    Ok(root) => operations.read(root, &request).await,
                    Err(error) => Err(error),
                };
                let result = match result {
                    Ok(capture) => file_outcome(capture, filter)?,
                    Err(error) => read_failure(mask_file_error(error, filter)?),
                };
                bounded_reply(Reply::FileRead(FileReadReply {
                    command_id: request.command_id,
                    result,
                }))?
            }
            FileReadJob::Diff(request) => {
                let result = match self.file_root(&request.root_id) {
                    Ok(root) => operations.diff(root, &request).await,
                    Err(error) => Err(error),
                };
                let result = match result {
                    Ok(diff) => FileDiffOutcome::Success {
                        ok: Default::default(),
                        diff: mask_diff(diff, filter)?,
                    },
                    Err(error) => diff_failure(mask_file_error(error, filter)?),
                };
                bounded_reply(Reply::FileDiff(FileDiffReply {
                    command_id: request.command_id,
                    result,
                }))?
            }
            FileReadJob::Skill(request) => {
                let outcome = match operations.skill_read(&request).await {
                    Ok(text) => SkillReadOutcome::Success {
                        ok: Default::default(),
                        text: filter.text(&text)?,
                    },
                    Err(mut error) => {
                        error.message = filter.text(&error.message)?;
                        skill_failure(error)
                    }
                };
                bounded_reply(Reply::SkillRead(SkillReadReply {
                    command_id: request.command_id,
                    outcome,
                }))?
            }
        })
    }
}

fn file_outcome(capture: CapturedFile, filter: &OutputFilter) -> Result<FileReadOutcome, Error> {
    let (encoding, content) = match std::str::from_utf8(&capture.bytes) {
        Ok(text) if !text.contains('\0') => (FileEncoding::Utf8, filter.text(text)?),
        _ => (
            FileEncoding::Base64,
            base64::Engine::encode(&STANDARD, filter.bytes(&capture.bytes)?),
        ),
    };
    if encoding == FileEncoding::Base64 && filter.identity(&content).is_err() {
        return Ok(read_failure(unavailable_file()));
    }
    Ok(FileReadOutcome::Success {
        ok: Default::default(),
        file: FileContent {
            display_path: display(&capture.path, filter)?,
            path: capture.path,
            media_type: filter.text(&capture.media_type)?,
            size_bytes: Count::new(capture.bytes.len() as u64)?,
            encoding,
            content,
        },
    })
}

fn mask_file_error(mut error: FileError, filter: &OutputFilter) -> Result<FileError, Error> {
    let message = match &mut error {
        FileError::NotFound { message }
        | FileError::Unavailable { message }
        | FileError::TooLarge { message, .. } => message,
    };
    *message = filter.text(message)?;
    Ok(error)
}

fn skill_failure(error: SkillError) -> SkillReadOutcome {
    SkillReadOutcome::Failure {
        ok: Default::default(),
        error,
    }
}

fn read_failure(error: FileError) -> FileReadOutcome {
    FileReadOutcome::Failure {
        ok: Default::default(),
        error,
    }
}

fn diff_failure(error: FileError) -> FileDiffOutcome {
    FileDiffOutcome::Failure {
        ok: Default::default(),
        error,
    }
}

fn bounded_reply(mut reply: Reply) -> Result<Reply, Error> {
    let size = encoded_size(&reply)?;
    if size > MAX_TRANSPORT_BYTES {
        let error = FileError::TooLarge {
            message: "The reply exceeds the transport limit.".to_owned(),
            size_bytes: Count::new(size as u64)?,
            limit_bytes: Count::new(MAX_TRANSPORT_BYTES as u64)?,
        };
        match &mut reply {
            Reply::FileRead(reply) => reply.result = read_failure(error),
            Reply::FileDiff(reply) => reply.result = diff_failure(error),
            Reply::SkillRead(reply) => {
                reply.outcome = skill_failure(SkillError {
                    code: SkillErrorCode::TooLarge,
                    message: "The reply exceeds the transport limit.".into(),
                })
            }
        }
    }
    Ok(reply)
}

fn display(value: &str, filter: &OutputFilter) -> Result<Option<String>, Error> {
    let masked = filter.text(value)?;
    Ok((masked != value).then_some(masked))
}

fn mask_diff(diff: CapturedDiff, filter: &OutputFilter) -> Result<DiffContent, Error> {
    let [old_matches, new_matches] = filter.match_ranges([
        diff.old.as_deref().unwrap_or_default(),
        diff.new.as_deref().unwrap_or_default(),
    ])?;
    let ranges = patch_ranges(&diff.patch.lines, [&old_matches, &new_matches]);
    let patch = filter.text(&mask_ranges(&diff.patch.bytes, ranges))?;
    let old_content =
        diff_text(diff.old.as_deref()).map(|text| mask_ranges(text.as_bytes(), old_matches));
    let new_content =
        diff_text(diff.new.as_deref()).map(|text| mask_ranges(text.as_bytes(), new_matches));
    let binary = (diff.old.is_some() && old_content.is_none())
        || (diff.new.is_some() && new_content.is_none());
    Ok(DiffContent {
        display_path: display(&diff.path, filter)?,
        display_base_branch: diff
            .base_branch
            .as_deref()
            .map(|value| display(value, filter))
            .transpose()?
            .flatten(),
        path: diff.path,
        base_branch: diff.base_branch,
        old_content,
        new_content,
        patch,
        binary,
    })
}

fn diff_text(bytes: Option<&[u8]>) -> Option<&str> {
    let bytes = bytes?;
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

fn patch_ranges(lines: &[PatchLine], matches: [&[Range<usize>]; 2]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    if matches.iter().all(|ranges| ranges.is_empty()) {
        return ranges;
    }
    for line in lines {
        let (range, old, new) = match line {
            PatchLine::Source { range, old, new } => (range, old, new),
            PatchLine::HunkLabel(range) => {
                ranges.push(range.clone());
                continue;
            }
        };
        for (start, matches) in [*old, *new].into_iter().zip(matches) {
            let Some(start) = start else { continue };
            let end = start + range.len();
            let first = matches.partition_point(|candidate| candidate.end <= start);
            for matched in matches[first..]
                .iter()
                .take_while(|matched| matched.start < end)
            {
                let from = range.start + matched.start.saturating_sub(start);
                let to = range.start + matched.end.min(end) - start;
                if from < to {
                    ranges.push(from..to);
                }
            }
        }
    }
    ranges.sort_unstable_by_key(|range| range.start);
    ranges
}
