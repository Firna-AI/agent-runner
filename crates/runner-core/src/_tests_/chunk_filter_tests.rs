//! Splitting output across reads keeps complete secret copies masked.

use runner_protocol::sensitive::SensitiveString;

use super::{Chunks, OutputFilter};

#[test]
fn masks_a_secret_split_across_command_output_chunks() {
    let filter = OutputFilter::default();
    filter
        .register_secret(&SensitiveString::new("secrét"))
        .unwrap();
    let mut chunks = Chunks::default();
    let first = chunks.push(&filter, "before secr", false).unwrap();
    let second = chunks.push(&filter, "ét!", true).unwrap();
    assert_eq!(first + &second, "before [redacted]!");
}
