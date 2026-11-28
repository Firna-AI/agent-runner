//! Render Git patch bytes and retain the origins of their content lines.

use git2::{Diff, DiffFormat};
use runner_core::file_service::{CapturedPatch, PatchLine};
use runner_core::protocol::limits::MAX_FILE_CONTENT_BYTES;

use crate::error::{Result, check_size};

pub(super) fn capture(
    diff: &Diff<'_>,
    old: Option<&[u8]>,
    new: Option<&[u8]>,
) -> Result<CapturedPatch> {
    let mut patch = CapturedPatch::default();
    let [old_starts, new_starts] = [old, new].map(line_starts);
    let result = diff.print(DiffFormat::Patch, |_, _, line| {
        let origin = line.origin();
        let content = line.content();
        if matches!(origin, ' ' | '+' | '-') {
            patch.bytes.push(origin as u8);
            let start = patch.bytes.len();
            let old = line
                .old_lineno()
                .and_then(|line| line_start(&old_starts, line));
            let new = line
                .new_lineno()
                .and_then(|line| line_start(&new_starts, line));
            if (line.old_lineno().is_some() && old.is_none())
                || (line.new_lineno().is_some() && new.is_none())
            {
                return false;
            }
            let end = start + without_line_ending(content).len();
            if start < end {
                patch.lines.push(PatchLine::Source {
                    range: start..end,
                    old,
                    new,
                });
            }
        } else if origin == 'H'
            && let Some(start) = hunk_label(content)
        {
            let offset = patch.bytes.len();
            patch.lines.push(PatchLine::HunkLabel(
                offset + start..offset + without_line_ending(content).len(),
            ));
        }
        let remaining = MAX_FILE_CONTENT_BYTES + 1 - patch.bytes.len();
        patch
            .bytes
            .extend_from_slice(&content[..content.len().min(remaining)]);
        patch.bytes.len() <= MAX_FILE_CONTENT_BYTES
    });
    check_size(patch.bytes.len() as u64, MAX_FILE_CONTENT_BYTES as u64)?;
    result?;
    let text = String::from_utf8_lossy(&patch.bytes);
    check_size(text.len() as u64, MAX_FILE_CONTENT_BYTES as u64)?;
    Ok(patch)
}

fn line_starts(source: Option<&[u8]>) -> Vec<usize> {
    let Some(source) = source else {
        return Vec::new();
    };
    std::iter::once(0)
        .chain(
            source
                .iter()
                .enumerate()
                .filter_map(|(offset, byte)| (*byte == b'\n').then_some(offset + 1)),
        )
        .collect()
}

fn line_start(lines: &[usize], number: u32) -> Option<usize> {
    lines.get(number.checked_sub(1)? as usize).copied()
}

fn without_line_ending(content: &[u8]) -> &[u8] {
    content
        .strip_suffix(b"\r\n")
        .or_else(|| content.strip_suffix(b"\n"))
        .unwrap_or(content)
}

fn hunk_label(header: &[u8]) -> Option<usize> {
    let rest = header.strip_prefix(b"@@ ")?;
    let start = 7 + rest.windows(4).position(|chunk| chunk == b" @@ ")?;
    (start < without_line_ending(header).len()).then_some(start)
}
