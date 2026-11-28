//! Capture all configured root data and read bounded file contents.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use runner_core::protocol::files::reads::{FileContent, FileEncoding, FileRead};
use runner_core::protocol::files::reports::{FilesUnavailable, RefreshReport};
use runner_core::protocol::ids::RootId;
use runner_core::protocol::limits::MAX_FILE_CONTENT_BYTES;
use runner_core::{FileReport, RootSettings};

use crate::error::{Error, Result, count};
use crate::git::{Git, select_changes};
use crate::paths::{RootPath, read_limited, text};
use crate::tree;

pub(crate) fn matches_root(id: &RootId, request: Option<&RefreshReport>) -> bool {
    match request {
        Some(RefreshReport::Tree { root_id } | RefreshReport::Changes { root_id }) => root_id == id,
        Some(RefreshReport::Ports | RefreshReport::Skills) => false,
        None => true,
    }
}

pub(crate) fn capture(
    root: &RootSettings,
    context: bool,
    refresh: Option<&RefreshReport>,
) -> Result<Vec<FileReport>> {
    let path = RootPath::open(&root.path)?;
    let mut reports = Vec::new();
    let capture_changes = !matches!(refresh, Some(RefreshReport::Tree { .. }));
    let capture_tree = !matches!(refresh, Some(RefreshReport::Changes { .. }));
    if let Some(git) = Git::open(&path)? {
        let paths = git.working_paths()?;
        let mut changes = git.changes(root.base_branch.as_deref(), &paths, context)?;
        let tree = capture_tree
            .then(|| tree::collect(&path, Some((&paths, &changes)), context))
            .transpose()?;
        if capture_changes {
            select_changes(&mut changes);
            reports.push(FileReport::Changes {
                root_id: root.id.clone(),
                report: changes,
            });
        }
        if let Some(tree) = tree {
            reports.push(FileReport::Tree {
                root_id: root.id.clone(),
                report: tree,
            });
        }
    } else if capture_tree {
        reports.push(FileReport::Tree {
            root_id: root.id.clone(),
            report: tree::collect(&path, None, context)?,
        });
    } else {
        reports.push(FileReport::Unavailable(FilesUnavailable {
            root_id: root.id.clone(),
        }));
    }
    Ok(reports)
}

pub(crate) fn read(root: &RootSettings, request: FileRead) -> Result<FileContent> {
    let path = RootPath::open(&root.path).or(Err(Error::Unavailable))?;
    let resolved = path.resolve(&request.path)?;
    if !resolved.exists {
        return Err(Error::Missing);
    }
    let limit = request.max_bytes.get().min(MAX_FILE_CONTENT_BYTES as u64);
    let bytes = read_limited(path.regular_file(&resolved.path)?, limit)?;
    let (encoding, content) = match text(&bytes) {
        Some(text) => (FileEncoding::Utf8, text.to_owned()),
        None => (FileEncoding::Base64, STANDARD.encode(&bytes)),
    };
    let media_type = mime_guess::from_path(&request.path)
        .first_raw()
        .unwrap_or(match encoding {
            FileEncoding::Utf8 => "text/plain",
            FileEncoding::Base64 => "application/octet-stream",
        })
        .to_owned();
    Ok(FileContent {
        path: request.path,
        display_path: None,
        size_bytes: count(bytes.len() as u64),
        media_type,
        encoding,
        content,
    })
}
