//! The receiving heartbeat (Node's `InstanceReceivingHeartbeat.ts`): how
//! OneUptime knows, afterwards, when it was not receiving data itself
//! (#2825).
//!
//! Every [`RECEIVING_HEARTBEAT_INTERVAL_MS`], a process that takes in what
//! agents, collectors, probes and heartbeat senders send records in
//! `"InstanceReceivingPeriod"` that it is receiving - but only while it
//! really can: its routes are mounted (it starts once they are), and it
//! reaches Valkey, ClickHouse and PostgreSQL, which the record itself needs.
//!
//! So the record's gaps are exactly the stretches no process could take in
//! and store data: every replica down at once (a Docker Compose restart or
//! upgrade, a full rollout), the app down while workers kept running, or a
//! datastore down. [`crate::receiving_coverage`] reads them, so nobody's
//! monitor, probe, Runner or host is marked down for that time; a rolling
//! update, where some replica is always up, leaves none.

use ou_runtime::faults::caught;
use std::future::Future;
use std::time::Duration;

use sqlx::PgPool;
use tokio::time::{Instant, MissedTickBehavior};

use crate::receiving_coverage::{
    prune_old_ingest_loss_periods, prune_old_receiving_periods, record_receiving_heartbeat,
    RECEIVING_HEARTBEAT_INTERVAL_MS,
};

/// Old periods are pruned at most this often, per process
/// (`PRUNE_INTERVAL_MS`).
const PRUNE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Records, at once and then every [`RECEIVING_HEARTBEAT_INTERVAL_MS`], that
/// this process is receiving, while `can_receive` says that it can, until
/// `stop` resolves: a process that begins to shut down stops vouching then,
/// not when its datastores close. Nothing it does fails the process: a
/// heartbeat that fails is a missing one, which is what it should be.
pub async fn keep_receiving_record<Receiving, Answer>(
    pool: PgPool,
    can_receive: Receiving,
    stop: impl Future<Output = ()>,
) where
    Receiving: Fn() -> Answer,
    Answer: Future<Output = bool>,
{
    tokio::pin!(stop);
    let mut every = tokio::time::interval(Duration::from_millis(
        u64::try_from(RECEIVING_HEARTBEAT_INTERVAL_MS).unwrap_or(30_000),
    ));
    // A slow database must not stack heartbeats on top of each other.
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut pruned_at: Option<Instant> = None;
    loop {
        tokio::select! {
            () = &mut stop => return,
            _ = every.tick() => {
                let recorded = caught(record_if_receiving(&pool, &can_receive)).await;
                if recorded != Ok(true) {
                    continue;
                }
                if pruned_at.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
                    pruned_at = Some(Instant::now());
                    let _ = caught(prune(&pool)).await;
                }
            }
        }
    }
}

/// One heartbeat: whether it was recorded.
async fn record_if_receiving<Receiving, Answer>(pool: &PgPool, can_receive: &Receiving) -> bool
where
    Receiving: Fn() -> Answer,
    Answer: Future<Output = bool>,
{
    if !can_receive().await {
        return false;
    }
    match record_receiving_heartbeat(pool).await {
        Ok(has_started_again) => {
            if has_started_again {
                tracing::info!(
                    "This instance is receiving data again. The time it was not receiving is not held against any resource."
                );
            }
            true
        }
        Err(err) => {
            tracing::error!(error = %err, "Could not record that this instance is receiving data.");
            false
        }
    }
}

async fn prune(pool: &PgPool) {
    if let Err(err) = prune_old_receiving_periods(pool).await {
        tracing::error!(error = %err, "Could not prune old receiving periods.");
    }
    if let Err(err) = prune_old_ingest_loss_periods(pool).await {
        tracing::error!(error = %err, "Could not prune old ingest loss periods.");
    }
}
