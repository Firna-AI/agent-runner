//! Agent JSON lines over an in-memory pipe.

use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt;

use super::read_json_line;

#[tokio::test]
async fn agent_json_lines_repair_lone_surrogates() {
    let input = br#"
{"input":["a\uD800\uD83d\uDe00\udfff", "\\ud800", "\"\udbff"]}
{"type":"result"}
"#;
    let mut output = input.as_slice().lines();

    assert_eq!(
        read_json_line::<Value>(&mut output).await.ok(),
        Some(json!({"input": ["a�😀�", r"\ud800", "\"�"]}))
    );
    assert_eq!(
        read_json_line::<Value>(&mut output).await.ok(),
        Some(json!({"type": "result"}))
    );
}
