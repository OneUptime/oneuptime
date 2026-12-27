//! The refusals of the ingestion keys OneUptime knows, written to `TelemetryIngestionKeyRefusal`
//! as Node's `TelemetryIngestRefusalRecorder` and `TelemetryIngestionKeyRefusalService` wrote
//! them (#6378, at 9d77202ce4e). The ingestion keys pages read them (their Last Refused
//! column), and so do the RUM setup check and OneUptime Health's flood finding.
//!
//! A refused sender keeps sending, so a refusal is counted in memory, by key, reason and surface,
//! and the counts are added to their rows in batches: a (key, reason, surface) not written in the
//! past [`REFUSAL_WRITE_INTERVAL`] is written [`REFUSAL_WRITE_DELAY`] after its first refusal, and
//! after that its refusals only add to the count until the interval since its last write is over.
//! One write at a time takes everything due as one batch, one statement for every
//! [`MAX_REFUSAL_ROWS_PER_STATEMENT`] rows. Nothing here fails a refusal or makes it wait: a write
//! that fails costs that batch's counts.
//!
//! The recorder is the process's, as Node's was: [`install`] puts it in place when a server
//! boots, and the ingest guards count each refusal of a key they know with [`record`].

use crate::auth::TelemetryIngestSurface;
use crate::ingest_refusals::TelemetryIngestRefusalReason;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::{Mutex, RwLock};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How often a (key, reason, surface) refused again and again is written
/// (`REFUSAL_WRITE_INTERVAL_MS`).
pub const REFUSAL_WRITE_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// The soonest a write follows a refusal, and the least time between two writes
/// (`REFUSAL_WRITE_DELAY_MS`).
pub const REFUSAL_WRITE_DELAY: Duration = Duration::from_secs(1);
/// Distinct (key, reason, surface) counts held between writes, and as many marks of when each was
/// last written (`MAX_PENDING_REFUSALS`).
pub const MAX_PENDING_REFUSALS: usize = 5000;
/// The most a row counts: PostgreSQL's `integer` bound (`MAX_TELEMETRY_INGEST_REFUSED_COUNT`).
pub const MAX_REFUSED_COUNT: i64 = 2_147_483_647;
/// Rows one statement adds to (`MAX_TELEMETRY_INGEST_REFUSAL_ROWS_PER_STATEMENT`).
pub const MAX_REFUSAL_ROWS_PER_STATEMENT: usize = 500;
/// The gap after which a queue's refusals begin a new stretch
/// (`TELEMETRY_INGEST_REFUSAL_STRETCH_GAP_MS`).
pub const REFUSAL_STRETCH_GAP: ChronoDuration = ChronoDuration::minutes(15);
/// A failed write, or a full count, is said at most this often.
const LOG_INTERVAL: Duration = Duration::from_secs(60);

/// The key a request was refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusedKey<'a> {
    /// Its project.
    pub project_id: &'a str,
    /// Its id.
    pub ingestion_key_id: &'a str,
}

/// What a key's refusals for one reason on one surface add to its row
/// (`TelemetryIngestRefusalBatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRefusalBatch {
    /// The key's project.
    pub project_id: String,
    /// The key.
    pub ingestion_key_id: String,
    /// Why its requests were refused.
    pub reason: TelemetryIngestRefusalReason,
    /// The surface they came by.
    pub surface: &'static str,
    /// How many were refused, at least 1.
    pub count: i64,
    /// When the first was.
    pub first_refused_at: DateTime<Utc>,
    /// When the last was.
    pub last_refused_at: DateTime<Utc>,
}

impl KeyRefusalBatch {
    /// The row it adds to.
    fn row_id(&self) -> String {
        format!(
            "{}|{}|{}",
            self.ingestion_key_id.to_ascii_lowercase(),
            self.reason.as_str(),
            self.surface
        )
    }
}

/// Where the counts are written (`TelemetryIngestionKeyRefusalService.addRefusals`).
#[async_trait]
pub trait KeyRefusalWriter: Send + Sync {
    /// Adds `batches` to their rows.
    async fn add_refusals(&self, batches: Vec<KeyRefusalBatch>) -> Result<(), String>;
}

#[derive(Default)]
struct Counts {
    pending: HashMap<String, KeyRefusalBatch>,
    // When each (key, reason, surface) was last written.
    written_at: HashMap<String, Instant>,
    // When the armed timer fires, if one is.
    timer_at: Option<Instant>,
    overflow_said_at: Option<Instant>,
}

impl Counts {
    /// When a (key, reason, surface) may be written next: at once, or an interval after its last
    /// write.
    fn due_at(&self, id: &str, now: Instant) -> Instant {
        self.written_at
            .get(id)
            .map_or(now, |written| *written + REFUSAL_WRITE_INTERVAL)
    }

    /// When the timer is to fire for a count due at `due`, if it is to be armed: by then, and no
    /// sooner than the delay from now; never later than one armed already.
    fn arm(&mut self, due: Instant, now: Instant) -> Option<Instant> {
        let fire_at = due.max(now + REFUSAL_WRITE_DELAY);
        if self.timer_at.is_some_and(|armed| armed <= fire_at) {
            return None;
        }
        self.timer_at = Some(fire_at);
        Some(fire_at)
    }

    /// Counts one refusal; the time the timer is to fire for it, when it is to be armed.
    fn count(&mut self, refusal: KeyRefusalBatch, now: Instant) -> Option<Instant> {
        let id = refusal.row_id();
        if !self.pending.contains_key(&id) && self.pending.len() >= MAX_PENDING_REFUSALS {
            if self
                .overflow_said_at
                .is_none_or(|said| now.saturating_duration_since(said) >= LOG_INTERVAL)
            {
                self.overflow_said_at = Some(now);
                tracing::warn!(
                    "{MAX_PENDING_REFUSALS} counts of refused telemetry are waiting to be written; not counting more until they are"
                );
            }
            return None;
        }
        let entry = self
            .pending
            .entry(id.clone())
            .or_insert_with(|| KeyRefusalBatch {
                count: 0,
                ..refusal.clone()
            });
        entry.count = (entry.count + 1).min(MAX_REFUSED_COUNT);
        entry.last_refused_at = refusal.last_refused_at;
        let due = self.due_at(&id, now);
        self.arm(due, now)
    }

    /// What is due at `now` (everything, with `all`), taken out of the counts, each marked as
    /// written now.
    fn take_due(&mut self, now: Instant, all: bool) -> Vec<KeyRefusalBatch> {
        let due: Vec<String> = self
            .pending
            .keys()
            .filter(|id| all || self.due_at(id, now) <= now)
            .cloned()
            .collect();
        let mut batches = Vec::with_capacity(due.len());
        for id in due {
            if let Some(batch) = self.pending.remove(&id) {
                self.written_at.insert(id, now);
                batches.push(batch);
            }
        }
        // Marks older than an interval say nothing any more; the bound keeps the newest.
        self.written_at
            .retain(|_, written| now.saturating_duration_since(*written) < REFUSAL_WRITE_INTERVAL);
        if self.written_at.len() > MAX_PENDING_REFUSALS {
            let mut marks: Vec<(String, Instant)> = self.written_at.drain().collect();
            marks.sort_by_key(|(_, written)| std::cmp::Reverse(*written));
            marks.truncate(MAX_PENDING_REFUSALS);
            self.written_at = marks.into_iter().collect();
        }
        batches
    }

    /// The time the timer is to fire for the count due first, when one is to be armed.
    fn next_fire(&mut self, now: Instant) -> Option<Instant> {
        let due = self.pending.keys().map(|id| self.due_at(id, now)).min()?;
        self.arm(due, now)
    }
}

/// The counts of refused requests waiting to be written, and their writer
/// (`TelemetryIngestRefusalCounter`).
pub struct KeyRefusalRecorder {
    writer: Arc<dyn KeyRefusalWriter>,
    counts: Mutex<Counts>,
    writing: tokio::sync::Mutex<Option<Instant>>,
}

impl fmt::Debug for KeyRefusalRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRefusalRecorder")
            .field("pending", &self.counts.lock().pending.len())
            .finish_non_exhaustive()
    }
}

impl KeyRefusalRecorder {
    /// A recorder writing with `writer`.
    pub fn new(writer: Arc<dyn KeyRefusalWriter>) -> Arc<Self> {
        Arc::new(Self {
            writer,
            counts: Mutex::new(Counts::default()),
            writing: tokio::sync::Mutex::new(None),
        })
    }

    /// Counts one request `key` was refused for, and arms the timer that writes it. Never fails
    /// and never waits.
    pub fn record(
        self: &Arc<Self>,
        key: RefusedKey<'_>,
        reason: TelemetryIngestRefusalReason,
        surface: TelemetryIngestSurface,
    ) {
        if key.project_id.trim().is_empty() || key.ingestion_key_id.trim().is_empty() {
            return;
        }
        let at = Utc::now();
        let refusal = KeyRefusalBatch {
            project_id: key.project_id.to_string(),
            ingestion_key_id: key.ingestion_key_id.to_string(),
            reason,
            surface: surface.as_slug(),
            count: 1,
            first_refused_at: at,
            last_refused_at: at,
        };
        let fire_at = self.counts.lock().count(refusal, Instant::now());
        if let Some(fire_at) = fire_at {
            self.fire_at(fire_at);
        }
    }

    /// Writes what is due at `now` as one batch, and arms the timer for what is left.
    pub async fn write_due(self: &Arc<Self>, now: Instant) {
        self.write(now, false).await;
    }

    /// Writes every count, due or not, and waits for it: at shutdown.
    pub async fn flush_all(self: &Arc<Self>) {
        self.write(Instant::now(), true).await;
    }

    async fn write(self: &Arc<Self>, now: Instant, all: bool) {
        // One write at a time, and the next at least the delay after the last.
        let mut last_write = self.writing.lock().await;
        if !all && last_write.is_some_and(|last| now < last + REFUSAL_WRITE_DELAY) {
            drop(last_write);
            let next = self.counts.lock().next_fire(now);
            if let Some(fire_at) = next {
                self.fire_at(fire_at);
            }
            return;
        }
        let batches = self.counts.lock().take_due(now, all);
        if !batches.is_empty() {
            *last_write = Some(now);
            if let Err(error) = self.writer.add_refusals(batches).await {
                // Lost, not retried: the key may be gone, or the database is down and a retry
                // would only add to its load. The next refusal starts a new count.
                say_write_failed(&error);
            }
        }
        drop(last_write);
        let next = self.counts.lock().next_fire(Instant::now());
        if let Some(fire_at) = next {
            self.fire_at(fire_at);
        }
    }

    /// Writes what is due at `fire_at`, on the runtime it is asked from; none, none is written.
    fn fire_at(self: &Arc<Self>, fire_at: Instant) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.counts.lock().timer_at = None;
            return;
        };
        let recorder = Arc::clone(self);
        runtime.spawn(async move {
            tokio::time::sleep_until(fire_at.into()).await;
            {
                let mut counts = recorder.counts.lock();
                if counts.timer_at == Some(fire_at) {
                    counts.timer_at = None;
                }
            }
            recorder.write_due(Instant::now()).await;
        });
    }
}

fn say_write_failed(error: &str) {
    static SAID_AT: Mutex<Option<Instant>> = parking_lot::const_mutex(None);
    let now = Instant::now();
    let mut said_at = SAID_AT.lock();
    if said_at.is_some_and(|said| now.saturating_duration_since(said) < LOG_INTERVAL) {
        return;
    }
    *said_at = Some(now);
    tracing::warn!(%error, "could not write the counts of refused telemetry");
}

/// The process's recorder.
static RECORDER: RwLock<Option<Arc<KeyRefusalRecorder>>> = parking_lot::const_rwlock(None);

/// Puts `recorder` in place for the process, or takes it away with `None`; the one it replaces.
pub fn install(recorder: Option<Arc<KeyRefusalRecorder>>) -> Option<Arc<KeyRefusalRecorder>> {
    std::mem::replace(&mut *RECORDER.write(), recorder)
}

/// The process's recorder, if one is in place.
pub fn installed() -> Option<Arc<KeyRefusalRecorder>> {
    RECORDER.read().clone()
}

/// Counts one request `key` was refused for in the process's recorder, if one is in place.
pub fn record(
    key: RefusedKey<'_>,
    reason: TelemetryIngestRefusalReason,
    surface: TelemetryIngestSurface,
) {
    if let Some(recorder) = installed() {
        recorder.record(key, reason, surface);
    }
}

/// Whether a reason's refusals are told apart by stretch (#11440): the queue's, which come and go.
pub fn is_counted_by_stretch(reason: TelemetryIngestRefusalReason) -> bool {
    matches!(
        reason,
        TelemetryIngestRefusalReason::QueueBacklogged | TelemetryIngestRefusalReason::QueueFull
    )
}

/// One batch per (key, reason, surface), as one statement may update a row once
/// (`mergeTelemetryIngestRefusalBatches`): counts summed, the earliest first and the latest last
/// kept. For a reason counted by stretch, a batch that begins more than the gap after another ends
/// is a later stretch, which replaces the earlier one.
pub fn merge_refusal_batches(batches: Vec<KeyRefusalBatch>) -> Vec<KeyRefusalBatch> {
    let mut merged: Vec<KeyRefusalBatch> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for mut batch in batches {
        batch.count = batch.count.clamp(1, MAX_REFUSED_COUNT);
        let id = batch.row_id();
        let Some(&index) = at.get(&id) else {
            at.insert(id, merged.len());
            merged.push(batch);
            continue;
        };
        let existing = &mut merged[index];
        if is_counted_by_stretch(batch.reason) {
            if batch.first_refused_at - existing.last_refused_at > REFUSAL_STRETCH_GAP {
                *existing = batch;
                continue;
            }
            if existing.first_refused_at - batch.last_refused_at > REFUSAL_STRETCH_GAP {
                continue;
            }
        }
        existing.count = (existing.count + batch.count).min(MAX_REFUSED_COUNT);
        existing.first_refused_at = existing.first_refused_at.min(batch.first_refused_at);
        existing.last_refused_at = existing.last_refused_at.max(batch.last_refused_at);
    }
    merged
}

/// The statement adding `rows` rows to `TelemetryIngestionKeyRefusal`
/// (`buildTelemetryIngestRefusalUpsert`): it inserts a row, or adds to the key's row for the
/// reason and surface its count, keeping the earliest first and the latest last. A queue's batch
/// that begins more than the gap after the row's latest refusal begins a new stretch, whose count
/// and first refusal replace the row's. A batch whose key is gone, or is another project's, is
/// skipped.
pub fn refusal_upsert_sql(rows: usize) -> String {
    let values: Vec<String> = (0..rows)
        .map(|row| {
            let at = row * 7;
            format!(
                "(${}::uuid, ${}::uuid, ${}::varchar, ${}::varchar, ${}::integer, ${}::timestamptz, ${}::timestamptz)",
                at + 1,
                at + 2,
                at + 3,
                at + 4,
                at + 5,
                at + 6,
                at + 7
            )
        })
        .collect();
    let stretch_reasons: Vec<String> = TelemetryIngestRefusalReason::ALL
        .iter()
        .filter(|reason| is_counted_by_stretch(**reason))
        .map(|reason| format!("'{}'", reason.as_str()))
        .collect();
    let new_stretch = format!(
        r#"(EXCLUDED."reason" IN ({}) AND "TelemetryIngestionKeyRefusal"."lastRefusedAt" < EXCLUDED."firstRefusedAt" - ({} * interval '1 millisecond'))"#,
        stretch_reasons.join(", "),
        REFUSAL_STRETCH_GAP.num_milliseconds()
    );
    format!(
        r#"INSERT INTO "TelemetryIngestionKeyRefusal" ("projectId", "telemetryIngestionKeyId", "reason", "surface", "refusedCount", "firstRefusedAt", "lastRefusedAt", "version",
         "createdByActorType")
     SELECT refused."projectId", refused."telemetryIngestionKeyId", refused."reason", refused."surface", refused."refusedCount", refused."firstRefusedAt", refused."lastRefusedAt", 1,
            'System'
     FROM (VALUES {values}) AS refused ("projectId", "telemetryIngestionKeyId", "reason", "surface", "refusedCount", "firstRefusedAt", "lastRefusedAt")
     WHERE EXISTS (SELECT 1 FROM "TelemetryIngestionKey" AS ingestionKey WHERE ingestionKey."_id" = refused."telemetryIngestionKeyId" AND ingestionKey."projectId" = refused."projectId")
     ON CONFLICT ("telemetryIngestionKeyId", "reason", "surface") DO UPDATE SET
       "refusedCount" = CASE WHEN {new_stretch} THEN EXCLUDED."refusedCount" ELSE LEAST("TelemetryIngestionKeyRefusal"."refusedCount"::bigint + EXCLUDED."refusedCount", {MAX_REFUSED_COUNT}) END,
       "firstRefusedAt" = CASE WHEN {new_stretch} THEN EXCLUDED."firstRefusedAt" ELSE LEAST("TelemetryIngestionKeyRefusal"."firstRefusedAt", EXCLUDED."firstRefusedAt") END,
       "lastRefusedAt" = GREATEST("TelemetryIngestionKeyRefusal"."lastRefusedAt", EXCLUDED."lastRefusedAt"),
       "updatedAt" = now()"#,
        values = values.join(", "),
    )
}

/// The counts written to PostgreSQL (`TelemetryIngestionKeyRefusalService`). No hooks run: the
/// rows are counts the ingest endpoints report, and nothing listens for them; the key's own row
/// is untouched, so its cached policy stays cached.
#[derive(Debug)]
pub struct PgKeyRefusalWriter {
    pool: PgPool,
}

impl PgKeyRefusalWriter {
    /// The writer of the rows on `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl KeyRefusalWriter for PgKeyRefusalWriter {
    /// One statement per [`MAX_REFUSAL_ROWS_PER_STATEMENT`] rows, one after another; a failure
    /// stops the rest, the database most likely being unwell. A batch whose ids are no UUIDs
    /// names no row, and is left out.
    async fn add_refusals(&self, batches: Vec<KeyRefusalBatch>) -> Result<(), String> {
        let rows: Vec<(Uuid, Uuid, KeyRefusalBatch)> = merge_refusal_batches(batches)
            .into_iter()
            .filter_map(|batch| {
                let project = Uuid::parse_str(batch.project_id.trim()).ok()?;
                let key = Uuid::parse_str(batch.ingestion_key_id.trim()).ok()?;
                Some((project, key, batch))
            })
            .collect();
        for chunk in rows.chunks(MAX_REFUSAL_ROWS_PER_STATEMENT) {
            // Only placeholders and the reasons' own slugs are in the statement's text.
            let sql = refusal_upsert_sql(chunk.len());
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
            for (project, key, batch) in chunk {
                query = query
                    .bind(*project)
                    .bind(*key)
                    .bind(batch.reason.as_str())
                    .bind(batch.surface)
                    .bind(i32::try_from(batch.count).unwrap_or(i32::MAX))
                    .bind(batch.first_refused_at)
                    .bind(batch.last_refused_at);
            }
            query
                .execute(&self.pool)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TelemetryIngestRefusalReason as Reason;

    impl KeyRefusalRecorder {
        /// How many (key, reason, surface) counts wait to be written.
        fn pending_count(&self) -> usize {
            self.counts.lock().pending.len()
        }
    }

    #[derive(Default)]
    struct Kept(Mutex<Vec<Vec<KeyRefusalBatch>>>);

    #[async_trait]
    impl KeyRefusalWriter for Kept {
        async fn add_refusals(&self, batches: Vec<KeyRefusalBatch>) -> Result<(), String> {
            self.0.lock().push(batches);
            Ok(())
        }
    }

    const KEY: RefusedKey<'static> = RefusedKey {
        project_id: "11111111-1111-4111-8111-111111111111",
        ingestion_key_id: "22222222-2222-4222-8222-222222222222",
    };

    fn batch(reason: Reason, count: i64, first_minutes: i64, last_minutes: i64) -> KeyRefusalBatch {
        let now = Utc::now();
        KeyRefusalBatch {
            project_id: KEY.project_id.to_string(),
            ingestion_key_id: KEY.ingestion_key_id.to_string(),
            reason,
            surface: "otel-logs",
            count,
            first_refused_at: now - ChronoDuration::minutes(first_minutes),
            last_refused_at: now - ChronoDuration::minutes(last_minutes),
        }
    }

    #[tokio::test]
    async fn a_refusal_is_written_once_due_and_its_next_ones_an_interval_later() {
        let kept = Arc::new(Kept::default());
        let recorder = KeyRefusalRecorder::new(kept.clone());
        let start = Instant::now();
        for _ in 0..3 {
            recorder.record(KEY, Reason::KeyDisabled, TelemetryIngestSurface::OtelLogs);
        }
        recorder.record(KEY, Reason::KeyExpired, TelemetryIngestSurface::Fluent);
        assert_eq!(recorder.pending_count(), 2);

        // Both are due at once: one write, with the three refusals counted as one row's.
        recorder.write_due(start).await;
        {
            let written = kept.0.lock();
            assert_eq!(written.len(), 1);
            let mut rows: Vec<(Reason, &str, i64)> = written[0]
                .iter()
                .map(|row| (row.reason, row.surface, row.count))
                .collect();
            rows.sort_by_key(|row| row.0.as_str());
            assert_eq!(
                rows,
                [
                    (Reason::KeyDisabled, "otel-logs", 3),
                    (Reason::KeyExpired, "fluent", 1)
                ]
            );
        }

        // Refused again: kept until the interval since the last write is over.
        recorder.record(KEY, Reason::KeyDisabled, TelemetryIngestSurface::OtelLogs);
        recorder.write_due(start + Duration::from_secs(60)).await;
        assert_eq!(kept.0.lock().len(), 1);
        assert_eq!(recorder.pending_count(), 1);
        recorder
            .write_due(start + REFUSAL_WRITE_INTERVAL + Duration::from_secs(1))
            .await;
        let written = kept.0.lock();
        assert_eq!(written.len(), 2);
        assert_eq!(written[1].len(), 1);
        assert_eq!(written[1][0].count, 1);
        assert_eq!(recorder.pending_count(), 0);
    }

    #[tokio::test]
    async fn the_timer_writes_a_refusal_a_moment_after_it() {
        let kept = Arc::new(Kept::default());
        let recorder = KeyRefusalRecorder::new(kept.clone());
        recorder.record(KEY, Reason::QueueFull, TelemetryIngestSurface::OtelTraces);
        let waited = Instant::now();
        while kept.0.lock().is_empty() && waited.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(kept.0.lock().len(), 1);
        assert!(waited.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn every_count_is_written_at_shutdown_and_a_key_without_ids_is_not_counted() {
        let kept = Arc::new(Kept::default());
        let recorder = KeyRefusalRecorder::new(kept.clone());
        recorder.record(
            RefusedKey {
                project_id: "",
                ingestion_key_id: KEY.ingestion_key_id,
            },
            Reason::KeyDisabled,
            TelemetryIngestSurface::OtelLogs,
        );
        assert_eq!(recorder.pending_count(), 0);
        recorder.record(
            KEY,
            Reason::OriginNotAllowed,
            TelemetryIngestSurface::SessionReplay,
        );
        recorder.flush_all().await;
        assert_eq!(kept.0.lock().len(), 1);
        assert_eq!(kept.0.lock()[0][0].surface, "session-replay");
    }

    #[test]
    fn batches_of_one_row_are_added_together_and_a_queues_later_stretch_replaces_its_earlier() {
        let merged = merge_refusal_batches(vec![
            batch(Reason::KeyDisabled, 2, 30, 20),
            batch(Reason::KeyDisabled, 3, 50, 5),
            batch(Reason::QueueFull, 4, 120, 100),
            batch(Reason::QueueFull, 1, 10, 1),
            batch(Reason::QueueBacklogged, 0, 3, 2),
        ]);
        assert_eq!(merged.len(), 3);
        let disabled = &merged[0];
        assert_eq!(disabled.count, 5);
        assert_eq!(
            disabled.last_refused_at - disabled.first_refused_at,
            ChronoDuration::minutes(45)
        );
        // The queue's refusals 90 minutes apart: the later stretch only.
        assert_eq!(merged[1].reason, Reason::QueueFull);
        assert_eq!(merged[1].count, 1);
        // A count is one at least.
        assert_eq!(merged[2].count, 1);
    }

    #[test]
    fn the_statement_names_seven_values_a_row_and_the_queues_reasons() {
        let sql = refusal_upsert_sql(2);
        assert!(sql.contains("($8::uuid, $9::uuid, $10::varchar"));
        assert!(sql.contains("$14::timestamptz)"));
        assert!(!sql.contains("$15"));
        assert!(sql.contains(r#"EXCLUDED."reason" IN ('queue-backlogged', 'queue-full')"#));
        assert!(sql.contains("900000 * interval '1 millisecond'"));
        assert!(sql.contains(r#"ON CONFLICT ("telemetryIngestionKeyId", "reason", "surface")"#));
    }

    #[test]
    fn state_count_drops_new_rows_past_pending_cap_and_write_failure_logs_throttled() {
        let mut state = Counts::default();
        let now = Instant::now();
        for idx in 0..MAX_PENDING_REFUSALS {
            let mut b = batch(Reason::KeyDisabled, 1, 1, 1);
            b.ingestion_key_id = format!("key-{idx}");
            let _ = state.count(b, now);
        }
        assert_eq!(state.pending.len(), MAX_PENDING_REFUSALS);
        let mut overflow = batch(Reason::KeyDisabled, 1, 1, 1);
        overflow.ingestion_key_id = "key-overflow".to_string();
        assert!(state.count(overflow, now).is_none());
        assert_eq!(state.pending.len(), MAX_PENDING_REFUSALS);

        say_write_failed("pg unavailable");
        say_write_failed("pg still unavailable");
    }
}
