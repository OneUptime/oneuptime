//! A RUM application seen alive, as Node's `RumApplicationService.updateLastSeen`
//! records it through `ResourceHeartbeat`: `lastSeenAt` and a connected
//! collector, written at most about once a minute across every process (a
//! Valkey key held for 60-75 s says one wrote), and not again by this
//! process for a minute after it wrote or saw another had.
//!
//! In the same way, when a chunk of a recording was last stored, and when one was last refused
//! for a used-up budget (`writeReplayHealthColumn`): what the replay budget alerts, Settings and
//! Replay Health read.

use crate::replay_policy::PolicyReadError;
use crate::replay_valkey::ReplayValkey;
use async_trait::async_trait;
use chrono::{SubsecRound, Utc};
use ou_telemetry::ttl_cache::{CacheClock, TtlCache};
use parking_lot::Mutex;
use rand::Rng;
use sha1::{Digest, Sha1};
use sqlx::PgPool;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// The liveness gate's namespace (`LAST_SEEN_CACHE_NAMESPACE`).
pub const LAST_SEEN_CACHE_NAMESPACE: &str = "rum-application-last-seen";
/// How long the gate is held, before jitter (`LAST_SEEN_THROTTLE_SECONDS`).
pub const LAST_SEEN_THROTTLE_SECONDS: u64 = 60;
/// How long this process remembers a write (`recentHeartbeatMemo`).
const MEMO_TTL: Duration = Duration::from_secs(60);
/// How many writes it remembers.
const MEMO_MAX_ENTRIES: usize = 10_000;

/// What a request says of its application's recordings, a column of the application's row each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayMark {
    /// A chunk was stored.
    ChunkStored,
    /// A chunk was refused, the project's or the application's budget being used up.
    BudgetUsedUp,
}

impl ReplayMark {
    /// The mark's Valkey namespace, and for how many seconds it is not written again.
    fn gate(self) -> (&'static str, u64) {
        match self {
            Self::ChunkStored => ("rum-application-replay-chunk-received", 60),
            Self::BudgetUsedUp => ("rum-application-replay-budget-exceeded", 300),
        }
    }

    /// Its write. `updatedAt` stays: a new one tells every recorder that its settings changed.
    fn sql(self) -> &'static str {
        match self {
            Self::ChunkStored => {
                r#"UPDATE "RumApplication" SET "sessionReplayLastChunkReceivedAt" = $1 WHERE "_id" = $2::uuid"#
            }
            Self::BudgetUsedUp => {
                r#"UPDATE "RumApplication" SET "sessionReplayBudgetExceededAt" = $1 WHERE "_id" = $2::uuid"#
            }
        }
    }
}

/// `ResourceHeartbeat.write`'s update: the row's liveness, unless another
/// writer holds the row (`updateColumnsByIdIfUnlockedWithoutHooks`).
const LAST_SEEN_SQL: &str = r#"WITH "updated" AS (UPDATE "RumApplication" SET "lastSeenAt" = $1, "otelCollectorStatus" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" IN (SELECT "_id" FROM "RumApplication" WHERE "_id" = $3::uuid FOR UPDATE SKIP LOCKED) RETURNING "_id") SELECT "_id"::text FROM "updated""#;

/// `GlobalCache.withJitter`: a TTL lengthened by up to a quarter, so the
/// gates of many applications do not all lapse together.
pub fn with_jitter(seconds: u64) -> u64 {
    let factor = 1.0 + rand::thread_rng().gen::<f64>() * 0.25;
    (seconds as f64 * factor).ceil() as u64
}

/// The fingerprint of the metadata a session replay heartbeat carries:
/// none (`extrasFingerprint`).
fn no_extras_fingerprint() -> String {
    hex::encode(Sha1::digest(
        br#"{"agentVersion":null,"clientType":null,"sdkLanguage":null}"#,
    ))
}

/// Where an application seen alive is recorded.
#[async_trait]
pub trait ApplicationLiveness: Send + Sync + fmt::Debug {
    /// Records the application seen alive now (`updateLastSeen`).
    async fn update_last_seen(&self, rum_application_id: &str) -> Result<(), PolicyReadError>;

    /// Records that `mark` is so now (`markSessionReplayChunkReceived`,
    /// `markSessionReplayBudgetExceeded`).
    async fn mark_replay(
        &self,
        rum_application_id: &str,
        mark: ReplayMark,
    ) -> Result<(), PolicyReadError>;
}

/// The applications seen alive, held in memory: for an ingest without
/// PostgreSQL and for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryApplicationLiveness {
    seen: Mutex<Vec<String>>,
    marked: Mutex<Vec<(String, ReplayMark)>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryApplicationLiveness {
    /// None seen yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The applications seen alive, in the order they were.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().clone()
    }

    /// What was marked, of which application, in order.
    pub fn marked(&self) -> Vec<(String, ReplayMark)> {
        self.marked.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ApplicationLiveness for InMemoryApplicationLiveness {
    async fn update_last_seen(&self, rum_application_id: &str) -> Result<(), PolicyReadError> {
        self.seen.lock().push(rum_application_id.to_string());
        Ok(())
    }

    async fn mark_replay(
        &self,
        rum_application_id: &str,
        mark: ReplayMark,
    ) -> Result<(), PolicyReadError> {
        self.marked
            .lock()
            .push((rum_application_id.to_string(), mark));
        Ok(())
    }
}

/// The RUM applications' liveness writer.
pub struct RumApplicationLiveness {
    pool: PgPool,
    valkey: Option<Arc<dyn ReplayValkey>>,
    clock: Arc<dyn CacheClock>,
    memo: Mutex<TtlCache<bool>>,
    in_flight: Mutex<HashSet<String>>,
}

impl fmt::Debug for RumApplicationLiveness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RumApplicationLiveness")
            .field("valkey", &self.valkey)
            .finish_non_exhaustive()
    }
}

impl RumApplicationLiveness {
    /// The writer of the rows in `pool`, gated by the keys in `valkey` (none
    /// writes each time, as Node does without Valkey).
    pub fn new(
        pool: PgPool,
        valkey: Option<Arc<dyn ReplayValkey>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            pool,
            valkey,
            clock,
            memo: Mutex::new(TtlCache::new(MEMO_MAX_ENTRIES)),
            in_flight: Mutex::new(HashSet::new()),
        }
    }

    /// Records the application seen alive now; one write at a time per
    /// application in this process (`SingleFlight`).
    async fn record(&self, rum_application_id: &str) -> Result<(), sqlx::Error> {
        let memo_key = format!(
            "{LAST_SEEN_CACHE_NAMESPACE}:{rum_application_id}:{}",
            no_extras_fingerprint()
        );
        if self.memo.lock().get(&memo_key, self.clock.now()).is_some() {
            return Ok(());
        }
        if !self.in_flight.lock().insert(memo_key.clone()) {
            return Ok(());
        }
        let written = self.write_once(rum_application_id, &memo_key).await;
        self.in_flight.lock().remove(&memo_key);
        written
    }

    async fn write_once(&self, id: &str, memo_key: &str) -> Result<(), sqlx::Error> {
        let gate = format!("{LAST_SEEN_CACHE_NAMESPACE}-{id}");
        let (write_liveness, gates_answered) = match &self.valkey {
            None => (true, false),
            Some(valkey) => match valkey
                .set_if_absent(&gate, "1", with_jitter(LAST_SEEN_THROTTLE_SECONDS))
                .await
            {
                Ok(set) => (set, true),
                Err(_) => (true, false),
            },
        };
        if !write_liveness {
            self.remember(memo_key);
            return Ok(());
        }
        match self.write(id).await {
            Ok(wrote) => {
                if wrote && gates_answered {
                    self.remember(memo_key);
                }
                Ok(())
            }
            Err(err) => {
                let message = format!(
                    "ResourceHeartbeat: metadata write failed for rum application {id}, falling back to a liveness-only update: {err}"
                );
                tracing::warn!("{message}");
                if let Some(valkey) = &self.valkey {
                    let _ = valkey.delete(&gate).await;
                }
                self.write(id).await.map(|_| ())
            }
        }
    }

    /// Whether the row was there to write, and free.
    async fn write(&self, id: &str) -> Result<bool, sqlx::Error> {
        let updated: Vec<String> = sqlx::query_scalar(LAST_SEEN_SQL)
            .bind(Utc::now().trunc_subsecs(3))
            .bind("connected")
            .bind(id)
            .fetch_all(&self.pool)
            .await?;
        Ok(!updated.is_empty())
    }

    /// Writes `mark` of the application, unless this process or another did a moment ago. A
    /// Valkey that does not answer lets it through: an old time is worse than one more write.
    async fn write_mark(&self, id: &str, mark: ReplayMark) -> Result<(), sqlx::Error> {
        let (namespace, seconds) = mark.gate();
        let gate = format!("{namespace}-{id}");
        // One at a time in this process, the row as well: none waits for another's write.
        if self.memo.lock().get(&gate, self.clock.now()).is_some()
            || !self.in_flight.lock().insert(gate.clone())
        {
            return Ok(());
        }
        let written = self.write_mark_once(id, mark, &gate, seconds).await;
        self.in_flight.lock().remove(&gate);
        written
    }

    async fn write_mark_once(
        &self,
        id: &str,
        mark: ReplayMark,
        gate: &str,
        seconds: u64,
    ) -> Result<(), sqlx::Error> {
        let is_first = match &self.valkey {
            Some(valkey) => valkey.set_if_absent(gate, "1", seconds).await.ok(),
            None => None,
        };
        if is_first != Some(false) {
            let written = sqlx::query(mark.sql())
                .bind(Utc::now().trunc_subsecs(3))
                .bind(id)
                .execute(&self.pool)
                .await;
            if let Err(error) = written {
                if let Some(valkey) = &self.valkey {
                    let _ = valkey.delete(gate).await;
                }
                return Err(error);
            }
        }
        if is_first.is_some() {
            self.remember(gate);
        }
        Ok(())
    }

    fn remember(&self, memo_key: &str) {
        self.memo
            .lock()
            .set(memo_key, true, MEMO_TTL, self.clock.now());
    }
}

#[async_trait]
impl ApplicationLiveness for RumApplicationLiveness {
    async fn update_last_seen(&self, rum_application_id: &str) -> Result<(), PolicyReadError> {
        Ok(self.record(rum_application_id).await?)
    }

    async fn mark_replay(
        &self,
        rum_application_id: &str,
        mark: ReplayMark,
    ) -> Result<(), PolicyReadError> {
        Ok(self.write_mark(rum_application_id, mark).await?)
    }
}
