//! Selected JSON paths, bounded capture, and whole-value validation.

use runner_protocol::turns::Agent;

use super::super::TokenUsage;
use super::super::fields::{Event, Format, Payload, Value};
use super::JsonReader;

#[test]
fn reads_selected_json_paths_across_every_split() {
    let fixture = r#"{
        "ignored":[{"model":"wrong","usage":{"input_tokens":999}},false,null,-0.12e+3],
        "typ\u0065":"message_start",
        "model":"top",
        "usage":{"input_tokens":2},
        "message":{"ignored":"}[\"\\\u00e9","model":"model-\"fé\uD83D\uDE00","usage":{"input_tokens":8}},
        "response":{"model":"response","usage":{"output_tokens":3}}
    }"#.as_bytes();
    let expected = Value {
        valid: true,
        event: Some(Event::MessageStart),
        root: Payload {
            model: Some("top".to_owned()),
            usage: Some(TokenUsage {
                input: Some(2),
                ..TokenUsage::default()
            }),
            ..Payload::default()
        },
        message: Payload {
            model: Some("model-\"fé😀".to_owned()),
            usage: Some(TokenUsage {
                input: Some(8),
                ..TokenUsage::default()
            }),
            ..Payload::default()
        },
        response: Payload {
            model: Some("response".to_owned()),
            usage: Some(TokenUsage {
                output: Some(3),
                ..TokenUsage::default()
            }),
            ..Payload::default()
        },
        usage: Some(TokenUsage {
            input: Some(8),
            output: Some(3),
            ..TokenUsage::default()
        }),
        ..Value::default()
    };
    assert_eq!(read(fixture.chunks(1)), expected, "one byte per chunk");
    for split in 0..=fixture.len() {
        let (first, last) = fixture.split_at(split);
        assert_eq!(read([first, last]), expected, "split at {split}");
    }
}

#[test]
fn skips_oversize_captures_and_keeps_other_fields() {
    let fixture = format!(
        r#"{{"model":"{}","usage":{{"input_tokens":2,"ignored":"{}"}},
         "message":{{"model":"{}","usage":{{{}}}}}}}"#,
        "m".repeat(255),
        "x".repeat(16384),
        "n".repeat(254),
        " ".repeat(16382),
    );
    let counts = TokenUsage {
        input: Some(2),
        ..TokenUsage::default()
    };
    assert_eq!(
        read(fixture.as_bytes().chunks(1)),
        Value {
            valid: true,
            root: Payload {
                usage: Some(counts),
                ..Payload::default()
            },
            message: Payload {
                model: Some("n".repeat(254)),
                usage: Some(TokenUsage::default()),
                ..Payload::default()
            },
            usage: Some(counts),
            over_limit: true,
            ..Value::default()
        }
    );
}

#[test]
fn requires_a_whole_valid_json_value_and_preserves_parsed_fields() {
    for tail in [
        r#"} {}"#,
        r#", "ignored":[1,]}"#,
        r#", "ignored":01}"#,
        r#", "ignored":[true,false,null"#,
        r#", "ignored":"\q"}"#,
    ] {
        let fixture = format!(r#"{{"usage":{{"input_tokens":7}}{tail}"#);
        assert_eq!(
            read([fixture.as_bytes()]),
            Value {
                valid: false,
                root: Payload {
                    usage: Some(TokenUsage {
                        input: Some(7),
                        ..TokenUsage::default()
                    }),
                    ..Payload::default()
                },
                usage: Some(TokenUsage {
                    input: Some(7),
                    ..TokenUsage::default()
                }),
                ..Value::default()
            },
            "{tail}",
        );
    }
}

#[test]
fn ignores_brackets_inside_strings_when_skipping_a_deep_value() {
    let fixture = [
        br#"{"ignored":"#.as_slice(),
        &b"[".repeat(64),
        br#""] } \" ] \\ [ {""#,
        &b"]".repeat(64),
        br#","usage":{"input_tokens":7}}"#,
    ]
    .concat();
    let value = read(fixture.chunks(1));
    assert_eq!(
        (value.valid, value.over_limit, value.root.usage),
        (
            true,
            true,
            Some(TokenUsage {
                input: Some(7),
                ..TokenUsage::default()
            }),
        )
    );
}

#[test]
fn a_cut_inside_a_deep_value_keeps_usage_already_read() {
    let value = read([
        br#"{"usage":{"input_tokens":7},"ignored":"#.as_slice(),
        &b"[".repeat(10_000),
        b"{\"incomplete\":",
    ]);
    assert_eq!(
        (value.valid, value.over_limit, value.root.usage),
        (
            false,
            true,
            Some(TokenUsage {
                input: Some(7),
                ..TokenUsage::default()
            }),
        )
    );
}

fn read<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Value {
    let mut reader = JsonReader::new(Agent::Claude, Format::Json);
    for chunk in chunks {
        reader.feed(chunk);
    }
    reader.finish().0
}
