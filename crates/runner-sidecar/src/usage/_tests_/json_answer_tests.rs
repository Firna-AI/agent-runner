//! Usage members that the reader can recover from complete and cut objects.

use runner_protocol::turns::Agent;

use super::super::TokenUsage;
use super::answer_reader::read;

#[test]
fn cut_usage_preserves_a_delimited_count() {
    let usage = read(
        Agent::Claude,
        "application/json",
        "identity",
        br#"{"usage":{"input_tokens":7,"#,
    );
    assert_eq!(
        (usage.tokens, usage.provider_usage, usage.partial),
        (
            TokenUsage {
                input: Some(7),
                ..TokenUsage::default()
            },
            None,
            true,
        )
    );
}

#[test]
fn cut_usage_does_not_accept_an_unterminated_number() {
    let usage = read(
        Agent::Claude,
        "application/json",
        "identity",
        br#"{"usage":{"output_tokens":5,"input_tokens":12"#,
    );
    assert_eq!(
        (usage.tokens, usage.partial),
        (
            TokenUsage {
                output: Some(5),
                ..TokenUsage::default()
            },
            true,
        )
    );
}

#[test]
fn cut_cache_details_keep_only_delimited_members() {
    let usage = read(
        Agent::Codex,
        "application/json",
        "identity",
        br#"{"usage":{"input_tokens":30,"input_tokens_details":{"cached_tokens":8,"cache_write_tokens":9"#,
    );
    assert_eq!(
        (usage.tokens, usage.partial),
        (
            TokenUsage {
                input: Some(30),
                cache_read: Some(8),
                ..TokenUsage::default()
            },
            true,
        )
    );
}

#[test]
fn repeated_usage_keys_keep_the_last_count_and_its_siblings() {
    for (agent, bytes, expected) in [
        (
            Agent::Claude,
            br#"{"usage":{"input_tokens":19,"output_tokens":5,"input_tokens":7}}"#.as_slice(),
            TokenUsage {
                input: Some(7),
                output: Some(5),
                ..TokenUsage::default()
            },
        ),
        (
            Agent::Codex,
            br#"{"usage":{"input_tokens":19,"input_tokens_details":{"cached_tokens":9,"cache_write_tokens":4,"cached_tokens":7}}}"#.as_slice(),
            TokenUsage {
                input: Some(19),
                cache_read: Some(7),
                cache_write: Some(4),
                ..TokenUsage::default()
            },
        ),
    ] {
        let usage = read(agent, "application/json", "identity", bytes);
        assert_eq!((usage.tokens, usage.partial), (expected, false), "{agent:?}");
    }
}
