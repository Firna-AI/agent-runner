//! Bounded buffering while an overlapping streamed redaction is still open.

use runner_protocol::events::{BuiltinEvent, Event};

use super::super::filter_tests::{answer, delta};
use super::{Pattern, Sanitizer};

#[test]
fn a_repeating_token_emits_one_marker_and_keeps_only_a_bounded_suffix() {
    let mut filter = Sanitizer {
        patterns: vec![Pattern {
            value: "x".repeat(40),
            fragments: true,
        }],
        ..Sanitizer::default()
    };
    let mut shown = String::new();
    let mut peak_pending = 0;
    for _ in 0..32 {
        for event in filter.accept(delta("stream", &"x".repeat(16))).unwrap() {
            let Event::Builtin(BuiltinEvent::AssistantDelta(delta)) = event else {
                panic!("expected assistant delta");
            };
            shown.push_str(&delta.text);
        }
        peak_pending = peak_pending.max(filter.held.iter().map(|state| state.text.len()).sum());
    }
    let complete = filter.accept(answer("complete", &"x".repeat(512))).unwrap();
    assert_eq!(complete, [answer("complete", "[redacted]")]);
    let peak_released = filter
        .held
        .iter()
        .flat_map(|state| &state.released)
        .map(String::len)
        .max()
        .unwrap_or(0);
    assert!(
        shown == "[redacted]" && peak_pending <= 40 && peak_released <= 40,
        "before the reply ends, output was {shown:?}, pending held {peak_pending} bytes, and a released prefix held {peak_released} bytes"
    );
    assert_eq!(
        filter.accept(delta("stream", "!done")).unwrap(),
        [delta("stream", "!done")]
    );
}
