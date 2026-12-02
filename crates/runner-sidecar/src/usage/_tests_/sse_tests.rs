//! SSE data fields and framing independent of HTTP chunk boundaries.

use runner_protocol::turns::Agent;

use super::super::TokenUsage;
use super::super::fields::{Event, Payload, Value};
use super::SseReader;

#[test]
fn joins_data_lines_and_dispatches_events_across_every_split() {
    let fixture = b"event: ignored\r\n:data: ignored\r\nid: 1\r\n\r\n\
        datastream: ignored\ndata:  {\"type\":\"message_delta\",\r\n\
        data:\"usage\":{\"output_tokens\":9}}\r\n\r\n\
        data: {\"type\":\"message_stop\"}\r\r\
        data: {\"model\":\"kept\",\"usage\":{\"input_tokens\":1\n\
        data: 2}}\n\n\
        data: {\"type\":\"error\"}\n";
    let expected = [
        Value {
            valid: true,
            event: Some(Event::MessageDelta),
            root: Payload {
                usage: Some(TokenUsage {
                    output: Some(9),
                    ..TokenUsage::default()
                }),
                ..Payload::default()
            },
            usage: Some(TokenUsage {
                output: Some(9),
                ..TokenUsage::default()
            }),
            ..Value::default()
        },
        Value {
            valid: true,
            event: Some(Event::MessageStop),
            ..Value::default()
        },
        Value {
            valid: false,
            root: Payload {
                model: Some("kept".to_owned()),
                ..Payload::default()
            },
            ..Value::default()
        },
    ];
    assert_eq!(read(fixture.chunks(1)), expected, "one byte per chunk");
    for split in 0..=fixture.len() {
        let (first, last) = fixture.split_at(split);
        assert_eq!(read([first, last]), expected, "split at {split}");
    }
}

fn read<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Vec<Value> {
    let mut reader = SseReader::new(Agent::Claude);
    let mut events = Vec::new();
    for chunk in chunks {
        reader.feed(chunk, |event| events.push(event));
    }
    events
}
