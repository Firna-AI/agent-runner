//! Ordered attachment transfers and validation of complete files.

mod storage;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use runner_core::file_service::{AttachmentKind, ResolvedAttachment};
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::ids::{AttachmentId, ThreadId};
use runner_core::protocol::limits::MAX_ATTACHMENT_PART_BYTES;
use runner_core::protocol::wire::Count;
use runner_core::{FileSettings, RootSettings};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::paths::RootPath;
use crate::tree::CONTEXT;

use self::storage::{Directory, StagedFile};

const IMAGE_BYTES: u64 = 25_000_000;
const METADATA_NAME: &str = ".attachment.json";

pub(crate) struct Attachments {
    location: Location,
    transfers: Mutex<BTreeMap<AttachmentId, TransferSlot>>,
}

type TransferSlot = Arc<Mutex<Option<Transfer>>>;

enum Location {
    Explicit(PathBuf),
    Context(PathBuf),
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Metadata {
    thread_id: ThreadId,
    name: String,
    media_type: String,
    size_bytes: Count,
}

struct Transfer {
    staged: StagedFile,
    metadata: Metadata,
    received: u64,
    last_part: u64,
    part_count: u64,
}

impl Attachments {
    pub(crate) fn new(settings: &FileSettings, first_root: Option<&RootSettings>) -> Option<Self> {
        let location = match (&settings.attachments_dir, first_root) {
            (Some(path), _) if path.is_absolute() => Location::Explicit(path.clone()),
            (Some(path), Some(root)) => Location::Explicit(root.path.join(path)),
            (None, Some(root)) if settings.context_folder => Location::Context(root.path.clone()),
            _ => return None,
        };
        Some(Self {
            location,
            transfers: Mutex::default(),
        })
    }

    pub(crate) fn put(&self, part: AttachmentPut) -> Result<()> {
        let id = part.attachment_id.clone();
        let slot = self
            .transfers
            .lock()
            .or(Err(Error::Unavailable))?
            .entry(id.clone())
            .or_default()
            .clone();
        let mut active = slot.lock().or(Err(Error::Unavailable))?;
        let result = self.write_part(&mut active, part);
        if active.is_none()
            && let Ok(mut transfers) = self.transfers.lock()
            && Arc::strong_count(&slot) == 2
        {
            transfers.remove(&id);
        }
        result
    }

    fn write_part(&self, active: &mut Option<Transfer>, part: AttachmentPut) -> Result<()> {
        let id = &part.attachment_id;
        if active
            .as_ref()
            .is_some_and(|active| active.metadata.thread_id != part.thread_id)
        {
            return Err(Error::Unavailable);
        }
        let mut transfer = active.take();
        let number = part.part_number.get();
        let directory = self.directory()?;
        if directory.prepare_upload(id, &part.thread_id, number == 1)? {
            return Ok(());
        }
        let metadata = Metadata {
            thread_id: part.thread_id,
            name: part.name,
            media_type: part.media_type,
            size_bytes: part.size_bytes,
        };
        let total = part.part_count.get();
        if number == 1 {
            transfer = Some(Transfer {
                staged: StagedFile::create(directory, safe_name(&metadata.name))?,
                metadata,
                received: 0,
                last_part: 0,
                part_count: total,
            });
        } else if transfer
            .as_ref()
            .is_none_or(|transfer| transfer.metadata != metadata)
        {
            return Err(Error::Unavailable);
        }
        let mut transfer = transfer.ok_or(Error::Unavailable)?;
        if transfer.last_part.checked_add(1) != Some(number)
            || transfer.part_count != total
            || number > total
        {
            return Err(Error::Unavailable);
        }
        let bytes = decode_part(&part.data)?;
        transfer.received += bytes.len() as u64;
        let size = transfer.metadata.size_bytes.get();
        if transfer.received > size || (number == total && transfer.received != size) {
            return Err(Error::Unavailable);
        }
        transfer.staged.write(&bytes)?;
        if number == total {
            transfer.staged.publish(id, &transfer.metadata)?;
        } else {
            transfer.last_part = number;
            *active = Some(transfer);
        }
        Ok(())
    }

    pub(crate) fn resolve(
        &self,
        thread: &ThreadId,
        ids: &[AttachmentId],
    ) -> Result<Vec<ResolvedAttachment>> {
        let directory = self.directory()?;
        ids.iter()
            .map(|id| {
                let (path, metadata) = directory.open_attachment(id)?;
                if &metadata.thread_id != thread {
                    return Err(Error::Missing);
                }
                let kind = if metadata
                    .media_type
                    .to_ascii_lowercase()
                    .starts_with("image/")
                    && metadata.size_bytes.get() <= IMAGE_BYTES
                {
                    AttachmentKind::CodexImage
                } else {
                    AttachmentKind::File
                };
                Ok(ResolvedAttachment {
                    path,
                    kind,
                    name: metadata.name,
                    media_type: metadata.media_type,
                    size_bytes: metadata.size_bytes,
                })
            })
            .collect()
    }

    fn directory(&self) -> Result<Directory> {
        let path = match &self.location {
            Location::Explicit(path) => normalize_explicit(path)?,
            Location::Context(path) => RootPath::open(path)?
                .path()
                .join(CONTEXT)
                .join("attachments"),
        };
        Directory::create(path)
    }
}

fn decode_part(data: &str) -> Result<Vec<u8>> {
    if data.len() > MAX_ATTACHMENT_PART_BYTES.div_ceil(3) * 4 {
        return Err(Error::Unavailable);
    }
    let bytes = STANDARD.decode(data).or(Err(Error::Unavailable))?;
    if bytes.len() > MAX_ATTACHMENT_PART_BYTES {
        return Err(Error::Unavailable);
    }
    Ok(bytes)
}

fn safe_name(name: &str) -> String {
    let mut basename: String = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .map(|ch| if ch.is_control() { '_' } else { ch })
        .collect();
    if basename.is_empty()
        || basename == "."
        || basename == ".."
        || basename.eq_ignore_ascii_case(METADATA_NAME)
    {
        return "attachment".to_owned();
    }
    if basename.len() > 240 {
        basename.truncate(basename.floor_char_boundary(240));
    }
    basename
}

fn normalize_explicit(path: &Path) -> Result<PathBuf> {
    let mut prefix = path;
    let mut suffix = Vec::new();
    loop {
        match prefix.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(suffix.into_iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(prefix.file_name().ok_or(Error::Unavailable)?);
                prefix = prefix.parent().ok_or(Error::Unavailable)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
