//! The wait limit uses the virtual Tokio clock.

use std::time::Duration;

use tokio::time::{Instant, advance};

use super::Background;
use crate::claude::wire::{Cron, HookInput};

#[tokio::test(start_paused = true)]
async fn the_wait_limit_resets_for_a_member_and_applies_after_the_current_reply() {
    let mut background = Background::default();
    let start = Instant::now();
    let limit = Duration::from_secs(30 * 24 * 60 * 60);
    background.note(HookInput {
        hook_event_name: "Stop".into(),
        agent_id: None,
        background_tasks: Vec::new(),
        session_crons: vec![Cron {
            id: "wake".into(),
            schedule: "once".into(),
            prompt: "Check the result.".into(),
        }],
    });
    background.result();
    assert_eq!(background.deadline(), Some(start + limit));

    let later = Duration::from_secs(86_400);
    advance(later).await;
    background.input(true);
    background.result();
    assert_eq!(background.deadline(), Some(start + later + limit));

    advance(limit - later).await;
    background.state("running");
    advance(later).await;
    assert_eq!(background.deadline(), None);
    background.result();
    assert_eq!(background.deadline(), Some(Instant::now()));
}
