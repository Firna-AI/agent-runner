//! Buffer only bounded JSON fields selected by the reader.

use super::fields::Path;
use super::provider::USAGE_CAP;

const STRING_CAP: usize = 256;

/// One selected value while the reader scans its JSON.
pub(super) struct Capture {
    /// The path that selected this value.
    pub(super) path: Path,
    /// The container depth before the value began.
    pub(super) depth: usize,
    /// The JSON text read so far.
    pub(super) bytes: Vec<u8>,
    cap: usize,
}

impl Capture {
    /// Start buffering if the value starts with the expected JSON type.
    pub(super) fn start(path: Path, depth: usize, byte: u8) -> Option<Self> {
        let cap = match (path, byte) {
            (
                Path::Event
                | Path::Model(_)
                | Path::ServiceTier(_)
                | Path::ItemType
                | Path::ActionType,
                b'"',
            ) => STRING_CAP,
            (Path::Usage(_) | Path::ToolUsage(_), b'{') => USAGE_CAP,
            _ => return None,
        };
        Some(Self {
            path,
            depth,
            bytes: vec![byte],
            cap,
        })
    }

    /// Append a byte if the capture still has room.
    pub(super) fn push(&mut self, byte: u8) -> bool {
        if self.bytes.len() == self.cap {
            return false;
        }
        self.bytes.push(byte);
        true
    }
}
