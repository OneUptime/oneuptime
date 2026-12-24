//! Telling OneUptime that the agent is alive, on a task of its own (Node's `Heartbeat.ts`): it
//! waits for no request for work and for no command.

use super::{stopped, AiAgent};
use crate::ai_agent::ingest::IngestOutcomeKind;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::time::{interval_at, Instant, MissedTickBehavior};
use tracing::{debug, info, warn};

/// Sends a heartbeat every time one is due, for as long as the agent is registered: one at a
/// time, and none for a turn that has passed.
pub(super) async fn keep_alive(agent: Arc<AiAgent>, mut stop: watch::Receiver<bool>) {
    let every = agent.pace.heartbeat_every;
    let mut turns = interval_at(Instant::now() + every, every);
    turns.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut failures: u32 = 0;
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            _ = turns.tick() => {}
        }
        let Some(identity) = agent.session.current() else {
            continue;
        };
        // Not cut short when the agent stops: OneUptime would read it after the sign-off, and
        // take the agent for connected.
        let answer = agent.beat(&identity).await;
        if answer.is_rejection() {
            warn!(answer = %answer.message, "OneUptime rejected the heartbeat");
        } else if answer.kind != IngestOutcomeKind::Ok {
            failures = failures.saturating_add(1);
            if failures == 1 {
                warn!("Heartbeat failed: {}", answer.message);
            } else {
                debug!("Heartbeat failed again: {}", answer.message);
            }
        } else if failures > 0 {
            info!(
                failed_before = failures,
                "Heartbeats are reaching OneUptime again."
            );
            failures = 0;
        }
        agent.note_answer(&identity, &answer);
    }
}
