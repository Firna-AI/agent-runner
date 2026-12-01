//! Stop cancellation and fallback over the wire.

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::stop::StopCancelResult;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::wire::PositiveCount;
use runner_core::{MemoryDisk, Services};
use tokio::io::{AsyncWriteExt, DuplexStream, WriteHalf};

use crate::support::{Host, begin_stdio, builtin, read, send_line};

#[tokio::test]
async fn a_stop_cancel_miss_allows_a_fallback_with_the_same_command_id() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let (reader, mut writer) = begin_stdio(&host).await;
    send_line(
        &mut writer,
        br#"{"type":"stop.cancel","request":1,"commandId":"stop-unseen","threadId":"thread","turnId":"unseen"}"#,
    )
    .await;
    assert_eq!(
        read(&*reader).await,
        Some(Message::StopCancelResult(StopCancelResult {
            request: PositiveCount::ONE,
            known: false,
        }))
    );

    send_fallback_stop(&mut writer).await;
    send_line(&mut writer, br#"{"type":"unknown.command"}"#).await;
    let BuiltinEvent::TurnCompleted(end) = builtin(&*reader).await else {
        panic!("the fallback Stop must complete the unseen turn");
    };
    assert_eq!(end.turn.thread_id.as_str(), "thread");
    assert_eq!(end.turn.turn_id.as_str(), "unseen");
    assert_eq!(end.state, TurnEndState::Stopped);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "invalid_command"
    ));
    writer.shutdown().await.unwrap();
    assert_eq!(read(&*reader).await, None);
    host.wait().await;
}

async fn send_fallback_stop(writer: &mut WriteHalf<DuplexStream>) {
    send_line(
        writer,
        br#"{"type":"stop","commandId":"stop-unseen","threadId":"thread","turnId":"unseen"}"#,
    )
    .await;
}
