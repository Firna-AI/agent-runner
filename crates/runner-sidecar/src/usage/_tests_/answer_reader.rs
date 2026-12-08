//! The reader of one model answer that the usage tests share.

use axum::http::{HeaderMap, HeaderValue, header};
use runner_protocol::ids::TurnId;
use runner_protocol::turns::Agent;

use crate::hooks::RequestId;

use super::{Answer, ModelUsage};

/// Read a model answer through normal body completion.
pub(super) fn read(
    agent: Agent,
    media: &'static str,
    encoding: &'static str,
    bytes: &[u8],
) -> ModelUsage {
    let headers = HeaderMap::from_iter([
        (header::CONTENT_TYPE, HeaderValue::from_static(media)),
        (header::CONTENT_ENCODING, HeaderValue::from_static(encoding)),
    ]);
    let mut answer = Answer::new(agent, &headers);
    let turn = TurnId::new("answer-test-turn").unwrap();
    let request = RequestId::from_u128(1);
    let mut record = ModelUsage::new(turn, "answer-test-login".to_owned(), agent, request);
    answer.observe(bytes);
    answer.finish(&mut record, true);
    record
}
