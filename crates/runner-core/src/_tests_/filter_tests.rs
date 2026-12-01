//! Credential fragment and streamed boundary cases.

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{MessageId, ThreadId, TurnId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::{
    AssistantCompleted, AssistantDelta, TurnCompleted, TurnContext, TurnEndState,
};
use runner_protocol::wire::Count;

use super::OutputFilter;

fn turn() -> TurnContext {
    TurnContext {
        thread_id: ThreadId::new("thread-a").unwrap(),
        turn_id: TurnId::new("turn-a").unwrap(),
    }
}

pub(super) fn delta(id: &str, text: &str) -> Event {
    Event::Builtin(BuiltinEvent::AssistantDelta(AssistantDelta {
        turn: turn(),
        message_id: MessageId::new(id).unwrap(),
        text: text.to_owned(),
    }))
}

pub(super) fn answer(id: &str, text: &str) -> Event {
    Event::Builtin(BuiltinEvent::AssistantCompleted(AssistantCompleted {
        turn: turn(),
        message_id: MessageId::new(id).unwrap(),
        text: text.to_owned(),
        user_message_ids: Vec::new(),
    }))
}

fn end() -> Event {
    Event::Builtin(BuiltinEvent::TurnCompleted(TurnCompleted {
        turn: turn(),
        state: TurnEndState::Finished,
        duration_ms: Count::ZERO,
        files: Vec::new(),
        omitted_file_count: Count::ZERO,
        user_message_ids: Vec::new(),
        files_unavailable: None,
        end_reason: None,
    }))
}

fn filter(values: &[&str]) -> OutputFilter {
    let filter = OutputFilter::default();
    for value in values {
        filter
            .register_token(&SensitiveString::new(*value))
            .unwrap();
    }
    filter
}

#[test]
fn whole_values_mask_at_any_length_and_only_tokens_mask_21_scalar_fragments() {
    let filter = filter(&[
        "before-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-after",
        "start-αβγδεζηθικλμνξοπρστυφχψω-end",
        "tiny",
    ]);
    filter
        .register_secret(&SensitiveString::new(
            "secret-012345678901234567890123456789-end",
        ))
        .unwrap();
    assert_eq!(
        filter
            .text("tiny ABCDEFGHIJKLMNOPQRST ABCDEFGHIJKLMNOPQRSTU JKLMNOPQRSTUVWXYZ0123456789")
            .unwrap(),
        "[redacted] ABCDEFGHIJKLMNOPQRST [redacted] [redacted]"
    );
    assert_eq!(
        filter
            .text("αβγδεζηθικλμνξοπρστυ αβγδεζηθικλμνξοπρστυφ")
            .unwrap(),
        "αβγδεζηθικλμνξοπρστυ [redacted]"
    );
    assert_eq!(
        filter
            .text("012345678901234567890 secret-012345678901234567890123456789-end")
            .unwrap(),
        "012345678901234567890 [redacted]"
    );
}

#[test]
fn masks_marker_credentials_and_preserves_a_standalone_marker() {
    let filter = filter(&["[redacted]tail", "a", "["]);
    assert_eq!(
        joined_deltas("a", &["[redacted]", "tail production a"], &filter),
        "[redacted] production [redacted]"
    );
    assert_eq!(
        filter
            .event(answer("a", "[redacted]tail production a"))
            .unwrap(),
        [answer("a", "[redacted] production [redacted]")]
    );
    assert_eq!(
        filter.text("[redacted] production").unwrap(),
        "[redacted] production"
    );
}

#[test]
fn masks_a_value_that_starts_inside_a_literal_marker() {
    assert_masks(
        &["redacted]sample"],
        ["[redac", "ted]sam", "ple!"],
        "[redacted]!",
    );
}

#[test]
fn masks_overlapping_registered_values_as_one_span() {
    assert_masks(
        &["user-admin", "admin-Pa55word!"],
        ["user-ad", "min-Pa55", "word!."],
        "[redacted].",
    );
}

#[test]
fn diff_redaction_ranges_preserve_byte_offsets_and_keep_adjacent_matches_separate() {
    let filter = filter(&["abc", "bcde", "xy", "ted]tail"]);
    let old = [[0xff; 24].as_slice(), "éabcdexy [redacted]tail".as_bytes()].concat();

    assert_eq!(
        filter.match_ranges([&old, b"unchanged"]).unwrap(),
        [vec![26..31, 31..33, 34..48], vec![]]
    );
}

fn assert_masks(values: &[&str], chunks: [&str; 3], expected: &str) {
    let filter = filter(values);
    assert_eq!(filter.text(&chunks.concat()).unwrap(), expected);
    assert_eq!(joined_deltas("reply", &chunks, &filter), expected);
}

fn joined_deltas(id: &str, chunks: &[&str], filter: &OutputFilter) -> String {
    chunks
        .iter()
        .flat_map(|chunk| filter.event(delta(id, chunk)).unwrap())
        .map(|event| {
            let Event::Builtin(BuiltinEvent::AssistantDelta(delta)) = event else {
                panic!("expected assistant delta");
            };
            assert_eq!(delta.message_id.as_str(), id);
            assert_eq!(delta.turn, turn());
            delta.text
        })
        .collect()
}

#[test]
fn masks_a_fragment_held_in_chunks_at_reply_or_turn_end() {
    for (ending, expected) in [
        (
            answer("a", "part: EFGHIJKLMNOPQRSTUVWXY"),
            answer("a", "part: [redacted]"),
        ),
        (end(), end()),
    ] {
        let filter = filter(&["before-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-after"]);
        assert_eq!(
            filter.event(delta("a", "part: EFGHIJKLMN")).unwrap(),
            [delta("a", "part: ")]
        );
        assert!(filter.event(delta("a", "OPQRSTUVWX")).unwrap().is_empty());
        assert_eq!(
            filter.event(delta("a", "Y")).unwrap(),
            [delta("a", "[redacted]")]
        );
        assert_eq!(filter.event(ending).unwrap(), [expected]);
    }
}

#[test]
fn a_token_suffix_too_short_to_be_masked_is_emitted_immediately() {
    let filter = filter(&["ABCDEFGHIJKLMNOPQRSTUVWXYZ"]);
    assert_eq!(filter.event(delta("a", "VW")).unwrap(), [delta("a", "VW")]);
}

#[test]
fn complete_redaction_spans_release_their_input() {
    let token = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    for (span, later_secret) in [(token, "XYZsuffix"), ("[redacted]", "redacted]suffix")] {
        let filter = filter(&[token]);
        assert_eq!(
            filter.event(delta("a", span)).unwrap(),
            [delta("a", "[redacted]")]
        );
        filter
            .register_secret(&SensitiveString::new(later_secret))
            .unwrap();
        assert_eq!(
            filter.event(delta("a", "suffix!")).unwrap(),
            [delta("a", "suffix!")],
            "after a complete span from {span:?}"
        );
    }
}

#[test]
fn a_late_chunk_cannot_complete_a_fragment_already_released_for_that_reply() {
    let fragments = filter(&["before-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-after"]);
    assert_eq!(
        fragments
            .event(answer("a", "EFGHIJKLMNOPQRSTUVWX"))
            .unwrap(),
        [answer("a", "EFGHIJKLMNOPQRSTUVWX")]
    );
    assert_eq!(
        fragments.event(delta("b", "YZ?")).unwrap(),
        [delta("b", "YZ?")]
    );
    assert_eq!(joined_deltas("a", &["Y", "Z?"], &fragments), "[redacted]?");
    let filter = filter(&["private-value"]);
    assert_eq!(
        filter.event(answer("c", "Final private-")).unwrap(),
        [answer("c", "Final private-")]
    );
    assert!(filter.event(delta("c", "val")).unwrap().is_empty());
    assert_eq!(
        filter.event(delta("c", "ue and value")).unwrap(),
        [delta("c", "[redacted] and value")]
    );
}

#[test]
fn turn_end_flushes_held_messages_in_insertion_order_and_keeps_continuation_context() {
    let filter = filter(&["private-value", "abc", "abcdef"]);
    assert_eq!(filter.text("abcdef abc").unwrap(), "[redacted] [redacted]");
    for (id, text) in [("a", "priv"), ("b", "private-"), ("a", "ate-")] {
        assert!(filter.event(delta(id, text)).unwrap().is_empty());
    }
    assert_eq!(
        filter.event(end()).unwrap(),
        [delta("a", "private-"), delta("b", "private-"), end()]
    );
    assert_eq!(
        filter.event(delta("a", "value and value")).unwrap(),
        [delta("a", "[redacted] and value")]
    );
}
