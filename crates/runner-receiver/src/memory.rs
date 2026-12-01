//! In-memory transactions for examples and tests.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use runner_protocol::ids::{RunnerId, StreamId};
use runner_protocol::turn_events::TurnContext;

use crate::command::{CommandPreparation, ThreadCommand};
use crate::delivery::StoredReceipt;
use crate::error::StoreError;
use crate::incoming::IncomingEvent;
use crate::store::{RunnerState, RunnerStore, StoreOutcome, StreamPosition};
use crate::turns::TurnStatus;

/// A store that keeps JSON state and receipts in memory for the life of the process.
#[derive(Default)]
pub struct MemoryStore(Mutex<BTreeMap<RunnerId, RunnerHistory>>);

#[derive(Default)]
struct RunnerHistory {
    state: Option<Vec<u8>>,
    receipts: BTreeMap<StreamId, Vec<StoredReceipt>>,
}

impl RunnerHistory {
    fn load_state(&self) -> Result<RunnerState, StoreError> {
        match &self.state {
            Some(bytes) => serde_json::from_slice(bytes).or(Err(StoreError)),
            None => Ok(RunnerState::default()),
        }
    }

    fn save_state(&mut self, state: &RunnerState) -> Result<(), StoreError> {
        self.state = Some(serde_json::to_vec(state).or(Err(StoreError))?);
        Ok(())
    }
}

impl MemoryStore {
    /// Copy the receipts committed for this runner and stream in event order.
    pub fn receipts(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<Vec<StoredReceipt>, StoreError> {
        let runners = self.0.lock().or(Err(StoreError))?;
        Ok(runners
            .get(runner)
            .and_then(|history| history.receipts.get(stream))
            .cloned()
            .unwrap_or_default())
    }

    /// Read the current state of a known backend or child turn.
    pub fn turn_status(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        turn: &TurnContext,
    ) -> Result<Option<TurnStatus>, StoreError> {
        let runners = self.0.lock().or(Err(StoreError))?;
        let Some(history) = runners.get(runner) else {
            return Ok(None);
        };
        Ok(history.load_state()?.turn_status(stream, turn))
    }
}

#[async_trait]
impl RunnerStore for MemoryStore {
    async fn load_stream(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<StreamPosition, StoreError> {
        let runners = self.0.lock().or(Err(StoreError))?;
        let Some(history) = runners.get(runner) else {
            return Ok(StreamPosition::default());
        };
        Ok(history.load_state()?.position(stream))
    }

    async fn prepare_command(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> Result<CommandPreparation, StoreError> {
        let mut runners = self.0.lock().or(Err(StoreError))?;
        let history = runners.entry(runner.clone()).or_default();
        let mut state = history.load_state()?;
        let preparation = state.prepare_command(stream, command);
        history.save_state(&state)?;
        Ok(preparation)
    }

    async fn store_event(
        &self,
        runner: &RunnerId,
        event: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError> {
        let mut runners = self.0.lock().or(Err(StoreError))?;
        let history = runners.entry(runner.clone()).or_default();
        let mut state = history.load_state()?;
        let outcome = state.apply(event)?;
        history.save_state(&state)?;
        if let StoreOutcome::Stored { receipt, .. } = &outcome {
            history
                .receipts
                .entry(receipt.stream_id.clone())
                .or_default()
                .push((**receipt).clone());
        }
        Ok(outcome)
    }
}

#[cfg(test)]
#[path = "_tests_/memory_tests.rs"]
mod memory_tests;
