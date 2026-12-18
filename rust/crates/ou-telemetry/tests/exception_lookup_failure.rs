//! When a project's exceptions cannot be read (#11027, #15410), as Node's
//! `ExceptionUtil.resolveGroups` and `HeldExceptionOccurrences` handled it
//! (`ExceptionLookupFailure.test.ts` at `9d77202ce4e`):
//! - the read is tried again after 200 ms and 1 s;
//! - an occurrence whose exception this process knew of, however long ago, goes to it;
//! - any other is held, and no exception is made for it on a guess: a later batch counts it on
//!   the exception it belongs to, at the time it happened, once the read works.
//!
//! And a duplicate a failed lookup made before #11027 - an exception under the occurrence's v1
//! made after one under a fingerprint it tries later - is merged back by the next occurrence
//! that finds it, once.
//!
//! The occurrences are resolved and upserted on a real PostgreSQL, through a read that the test
//! can make fail; the rows are read back from `"TelemetryException"`.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::exception::{
    compute_occurrence_fingerprints, ExceptionContent, OccurrenceFingerprints,
};
use ou_telemetry::exception_split_heal::KnownGroup;
use ou_telemetry::exception_store::{
    held_occurrence_count, resolve_exception_items_with, save_or_update_telemetry_exceptions_batch,
    ExceptionGroupLookup, KnownGroupReader, PgKnownGroupReader,
    GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS,
};
use ou_telemetry::otlp_codec::{ExceptionItemV3, ScalarEntityKeys};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "a-secret-of-the-tests";

/// The read of `"TelemetryException"`, which the test can make fail.
#[derive(Debug)]
struct FlakyReader {
    inner: PgKnownGroupReader,
    down: AtomicBool,
    fail_next: Mutex<usize>,
    reads: AtomicUsize,
    pauses: Mutex<Vec<std::time::Duration>>,
}

#[async_trait]
impl KnownGroupReader for FlakyReader {
    async fn read(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, sqlx::Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let fails_now = {
            let mut fail_next = self.fail_next.lock();
            let fails = *fail_next > 0;
            *fail_next = fail_next.saturating_sub(1);
            fails
        };
        if self.down.load(Ordering::SeqCst) || fails_now {
            return Err(sqlx::Error::PoolTimedOut);
        }
        self.inner.read(project_id, fingerprints).await
    }

    async fn pause_before_retry(&self, delay: std::time::Duration) {
        self.pauses.lock().push(delay);
    }
}

struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    project: String,
    service: String,
    reader: Arc<FlakyReader>,
    lookup: ExceptionGroupLookup,
}

async fn world() -> Result<Option<World>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', $1, 1)"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let reader = Arc::new(FlakyReader {
        inner: PgKnownGroupReader::new(pool.clone()),
        down: AtomicBool::new(false),
        fail_next: Mutex::new(0),
        reads: AtomicUsize::new(0),
        pauses: Mutex::new(Vec::new()),
    });
    let lookup = ExceptionGroupLookup::with_reader(reader.clone(), &pool);
    Ok(Some(World {
        _db: db,
        pool,
        project,
        service: Uuid::new_v4().to_string(),
        reader,
        lookup,
    }))
}

/// An exception grouped by its frames: v2's, v3's and v4's fingerprints are one, v1's another.
fn checkout_error() -> ExceptionContent {
    ExceptionContent {
        exception_type: "TypeError".to_string(),
        message: "Cannot read properties of undefined (reading 'total')".to_string(),
        stack_trace: "TypeError: Cannot read properties of undefined (reading 'total')\n    at checkout (/app/src/cart.js:10:5)\n    at main (/app/src/index.js:3:1)".to_string(),
    }
}

/// The exceptions of one project: fingerprint, count, first and last seen, merged into.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: String,
    fingerprint: String,
    count: i32,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    merged_into: Option<String>,
}

/// A row of [`World::exceptions`], column by column.
type RowColumns = (
    String,
    String,
    i32,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
);

impl World {
    fn fingerprints(&self, content: &ExceptionContent) -> OccurrenceFingerprints {
        compute_occurrence_fingerprints(&self.project, &self.service, content, None, SECRET)
    }

    /// One occurrence of `content` at `at`, as the ingest makes it.
    fn occurrence(
        &self,
        content: &ExceptionContent,
        at: DateTime<Utc>,
    ) -> (ExceptionItemV3, OccurrenceFingerprints) {
        let fingerprints = self.fingerprints(content);
        let nanos = u64::try_from(at.timestamp_nanos_opt().unwrap_or_default()).unwrap_or_default();
        let row = ExceptionItemV3 {
            id: Uuid::now_v7().to_string(),
            created_at: at.format("%Y-%m-%d %H:%M:%S").to_string(),
            project_id: self.project.clone(),
            primary_entity_id: self.service.clone(),
            primary_entity_type: Some("Service".to_string()),
            time: at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            time_unix_nano: nanos,
            exception_type: Some(content.exception_type.clone()),
            stack_trace: Some(content.stack_trace.clone()),
            message: Some(content.message.clone()),
            span_status_code: None,
            escaped: None,
            trace_id: None,
            span_id: None,
            session_id: String::new(),
            user_id: String::new(),
            duplicate_of: String::new(),
            fingerprint: fingerprints.primary_fingerprint.clone(),
            span_name: None,
            release: None,
            environment: None,
            parsed_frames: None,
            attributes: Default::default(),
            attribute_keys: Vec::new(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            retention_date: "2099-01-01 00:00:00".to_string(),
        };
        (row, fingerprints)
    }

    /// Resolves and upserts one batch as the ingest does, at `now`: the fingerprints its
    /// occurrences are stored under in ClickHouse.
    async fn upsert(
        &self,
        mut occurrences: Vec<(ExceptionItemV3, OccurrenceFingerprints)>,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let payloads = resolve_exception_items_with(&self.lookup, &mut occurrences, &[], now).await;
        save_or_update_telemetry_exceptions_batch(&self.pool, &payloads, now).await?;
        Ok(occurrences
            .into_iter()
            .map(|(row, _)| row.fingerprint)
            .collect())
    }

    /// An exception made at `made_at` under `fingerprint`, counted `count` times.
    async fn seed(
        &self,
        fingerprint: &str,
        content: &ExceptionContent,
        made_at: DateTime<Utc>,
        count: i32,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4().to_string();
        let data = json!({
            "_id": id,
            "version": 1,
            "projectId": self.project,
            "primaryEntityId": self.service,
            "primaryEntityType": "Service",
            "fingerprint": fingerprint,
            "message": content.message,
            "stackTrace": content.stack_trace,
            "exceptionType": content.exception_type,
            "occuranceCount": count,
            "createdAt": made_at,
            "updatedAt": made_at,
            "firstSeenAt": made_at,
            "lastSeenAt": made_at,
            "isResolved": false,
            "isArchived": false,
        });
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint", "message", "stackTrace", "exceptionType", "occuranceCount", "createdAt", "updatedAt", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived")
               SELECT "_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint", "message", "stackTrace", "exceptionType", "occuranceCount", "createdAt", "updatedAt", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived"
               FROM jsonb_populate_record(NULL::"TelemetryException", $1::jsonb)"#,
        )
        .bind(data)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The project's exceptions, oldest first, rows that only keep a former fingerprint left out.
    async fn exceptions(&self) -> Result<Vec<Row>, Box<dyn std::error::Error>> {
        let rows: Vec<RowColumns> = sqlx::query_as(
            r#"SELECT "_id"::text, "fingerprint", COALESCE("occuranceCount", 0)::int,
                      "firstSeenAt", "lastSeenAt", "mergedIntoTelemetryExceptionId"::text
               FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               ORDER BY "createdAt", "_id""#,
        )
        .bind(&self.project)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, fingerprint, count, first_seen_at, last_seen_at, merged_into)| Row {
                    id,
                    fingerprint,
                    count,
                    first_seen_at,
                    last_seen_at,
                    merged_into,
                },
            )
            .collect())
    }

    async fn merges_recorded(&self) -> Result<i64, Box<dyn std::error::Error>> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TelemetryExceptionActivity"
               WHERE "projectId" = $1::uuid AND "activityType" = 'MergedInto'"#,
        )
        .bind(&self.project)
        .fetch_one(&self.pool)
        .await?)
    }

    fn reads(&self) -> usize {
        self.reader.reads.load(Ordering::SeqCst)
    }

    fn set_down(&self, down: bool) {
        self.reader.down.store(down, Ordering::SeqCst);
    }
}

fn ms(at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|at| at.timestamp_millis())
}

#[tokio::test]
async fn a_read_that_fails_once_is_tried_again_and_counts_the_occurrence_at_once() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let content = checkout_error();
    let primary = world.fingerprints(&content).primary_fingerprint;
    world
        .seed(&primary, &content, now - Duration::days(3), 10)
        .await?;
    *world.reader.fail_next.lock() = 1;

    let stored = world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;

    assert_eq!(world.reads(), 2);
    assert_eq!(
        *world.reader.pauses.lock(),
        vec![std::time::Duration::from_millis(
            GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS[0]
        )]
    );
    assert_eq!(stored, vec![primary.clone()]);
    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:#?}");
    assert_eq!(exceptions[0].count, 11);
    assert_eq!(held_occurrence_count(&world.project), 0);
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_every_try_makes_nothing_and_the_next_batch_counts_the_occurrence(
) -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let content = checkout_error();
    let fingerprints = world.fingerprints(&content);
    let made_at = now - Duration::days(3);
    world
        .seed(&fingerprints.primary_fingerprint, &content, made_at, 10)
        .await?;
    world.set_down(true);

    let stored = world
        .upsert(
            vec![world.occurrence(&content, now - Duration::seconds(2))],
            now,
        )
        .await?;

    // Tried three times, a pause before each try again.
    assert_eq!(
        world.reads(),
        GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS.len() + 1
    );
    assert_eq!(world.reader.pauses.lock().len(), 2);
    // Stored under the fingerprint a new exception would be made under - never under v1.
    assert_eq!(stored, vec![fingerprints.primary_fingerprint.clone()]);
    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "nothing is made: {exceptions:#?}");
    assert_eq!(exceptions[0].count, 10, "nothing is counted on a guess");
    assert_eq!(held_occurrence_count(&world.project), 1);

    // The read works again: the held occurrence is counted with the next batch, once.
    world.set_down(false);
    world
        .upsert(
            vec![world.occurrence(&content, now - Duration::seconds(1))],
            now,
        )
        .await?;
    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:#?}");
    assert_eq!(exceptions[0].fingerprint, fingerprints.primary_fingerprint);
    assert_eq!(exceptions[0].count, 12);
    assert_eq!(
        ms(exceptions[0].last_seen_at),
        Some((now - Duration::seconds(1)).timestamp_millis())
    );
    assert_eq!(held_occurrence_count(&world.project), 0);

    // And never again.
    world.upsert(Vec::new(), now).await?;
    assert_eq!(world.exceptions().await?[0].count, 12);
    Ok(())
}

#[tokio::test]
async fn an_exception_this_process_read_before_however_long_ago_gets_the_occurrence_at_once(
) -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let content = checkout_error();
    let fingerprints = world.fingerprints(&content);
    // Made since grouping v2, under its v2 (one of the fingerprints after v1).
    world
        .seed(
            &fingerprints.hashes.v2,
            &content,
            now - Duration::days(3),
            10,
        )
        .await?;
    world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;
    assert_eq!(world.exceptions().await?[0].count, 11);

    // Twenty minutes on, past what a read answers for, the read fails: what this process knew
    // settles it.
    world.set_down(true);
    let later = now + Duration::minutes(20);
    let reads_before = world.reads();
    let stored = world
        .upsert(vec![world.occurrence(&content, later)], later)
        .await?;
    assert_eq!(
        world.reads() - reads_before,
        GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS.len() + 1,
        "the read was tried, and failed, every time"
    );
    assert_eq!(stored, vec![fingerprints.hashes.v2.clone()]);
    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "{exceptions:#?}");
    assert_eq!(exceptions[0].count, 12);
    assert_eq!(held_occurrence_count(&world.project), 0);
    Ok(())
}

#[tokio::test]
async fn an_exception_no_one_has_seen_is_made_once_the_read_works_first_seen_when_it_happened(
) -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let content = checkout_error();
    let primary = world.fingerprints(&content).primary_fingerprint;
    world.set_down(true);

    let stored = world
        .upsert(
            vec![world.occurrence(&content, now - Duration::seconds(30))],
            now,
        )
        .await?;
    world
        .upsert(
            vec![
                world.occurrence(&content, now - Duration::seconds(20)),
                world.occurrence(&content, now - Duration::seconds(10)),
            ],
            now,
        )
        .await?;
    assert!(world.exceptions().await?.is_empty(), "nothing is made");
    assert_eq!(held_occurrence_count(&world.project), 3);

    world.set_down(false);
    world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;

    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 1, "one exception: {exceptions:#?}");
    assert_eq!(exceptions[0].fingerprint, primary);
    assert_eq!(exceptions[0].count, 4);
    assert_eq!(
        ms(exceptions[0].first_seen_at),
        Some((now - Duration::seconds(30)).timestamp_millis())
    );
    assert_eq!(ms(exceptions[0].last_seen_at), Some(now.timestamp_millis()));
    // Its occurrences stored meanwhile are under the fingerprint it was made under.
    assert_eq!(stored, vec![primary]);
    assert_eq!(held_occurrence_count(&world.project), 0);
    Ok(())
}

/// An exception made since grouping v2 under its v4, and the duplicate a failed lookup made of it
/// under its v1 later, before #11027.
async fn split_by_a_failed_lookup(
    world: &World,
    now: DateTime<Utc>,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let content = checkout_error();
    let fingerprints = world.fingerprints(&content);
    assert_ne!(
        fingerprints.fingerprint_v1,
        fingerprints.primary_fingerprint
    );
    let original = world
        .seed(
            &fingerprints.primary_fingerprint,
            &content,
            now - Duration::days(10),
            5,
        )
        .await?;
    let duplicate = world
        .seed(
            &fingerprints.fingerprint_v1,
            &content,
            now - Duration::days(2),
            3,
        )
        .await?;
    Ok((original, duplicate))
}

#[tokio::test]
async fn a_duplicate_a_failed_lookup_made_is_merged_back_by_the_next_occurrence_once() -> TestResult
{
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let (original, duplicate) = split_by_a_failed_lookup(&world, now).await?;
    let content = checkout_error();
    let v1 = world.fingerprints(&content).fingerprint_v1;

    // It tries v1 first, and finds the duplicate.
    let stored = world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;
    assert_eq!(stored, vec![v1]);

    let exceptions = world.exceptions().await?;
    let by_id = |id: &str| exceptions.iter().find(|row| row.id == id).cloned();
    let survivor = by_id(&original).ok_or("the original is kept")?;
    let merged = by_id(&duplicate).ok_or("the duplicate is kept, merged")?;
    // Merged into the older one, which takes in its count, and the occurrence counted on both.
    assert_eq!(merged.merged_into.as_deref(), Some(original.as_str()));
    assert_eq!(survivor.merged_into, None);
    assert_eq!(survivor.count, 5 + 3 + 1);
    assert_eq!(
        ms(survivor.first_seen_at),
        Some((now - Duration::days(10)).timestamp_millis()),
        "the survivor's first seen is as it was"
    );
    assert_eq!(world.merges_recorded().await?, 1);

    // Once, whatever the batches that follow.
    world
        .upsert(
            vec![world.occurrence(&content, now + Duration::seconds(1))],
            now,
        )
        .await?;
    assert_eq!(world.merges_recorded().await?, 1);
    let exceptions = world.exceptions().await?;
    let survivor = exceptions
        .iter()
        .find(|row| row.id == original)
        .ok_or("the original is kept")?;
    assert_eq!(survivor.count, 5 + 3 + 2);
    Ok(())
}

#[tokio::test]
async fn a_duplicate_is_not_merged_while_the_read_fails_but_once_it_works() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let (original, duplicate) = split_by_a_failed_lookup(&world, now).await?;
    let content = checkout_error();

    world.set_down(true);
    world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;
    assert!(world
        .exceptions()
        .await?
        .iter()
        .all(|row| row.merged_into.is_none()));
    assert_eq!(world.merges_recorded().await?, 0);
    assert_eq!(held_occurrence_count(&world.project), 1);

    world.set_down(false);
    world
        .upsert(
            vec![world.occurrence(&content, now + Duration::seconds(1))],
            now,
        )
        .await?;
    let exceptions = world.exceptions().await?;
    let merged = exceptions
        .iter()
        .find(|row| row.id == duplicate)
        .ok_or("the duplicate is kept")?;
    assert_eq!(merged.merged_into.as_deref(), Some(original.as_str()));
    let survivor = exceptions
        .iter()
        .find(|row| row.id == original)
        .ok_or("the original is kept")?;
    // Its count, the duplicate's, and both occurrences: the held one and the batch's.
    assert_eq!(survivor.count, 5 + 3 + 2);
    assert_eq!(held_occurrence_count(&world.project), 0);
    Ok(())
}

#[tokio::test]
async fn an_exception_made_under_v1_before_the_other_is_no_duplicate() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let content = checkout_error();
    let fingerprints = world.fingerprints(&content);
    // Made before grouping v2, under v1, beside one made since under a later fingerprint.
    world
        .seed(
            &fingerprints.fingerprint_v1,
            &content,
            now - Duration::days(30),
            7,
        )
        .await?;
    world
        .seed(
            &fingerprints.primary_fingerprint,
            &content,
            now - Duration::days(1),
            2,
        )
        .await?;
    world
        .upsert(vec![world.occurrence(&content, now)], now)
        .await?;
    let exceptions = world.exceptions().await?;
    assert_eq!(exceptions.len(), 2);
    assert!(exceptions.iter().all(|row| row.merged_into.is_none()));
    assert_eq!(exceptions[0].count, 8, "the occurrence finds v1's");
    assert_eq!(world.merges_recorded().await?, 0);
    Ok(())
}

/// The OTLP logs ingest on `world`'s PostgreSQL, with its write-ahead log in `wal`.
fn ingest_service(
    world: &World,
    wal: &tempfile::TempDir,
) -> Result<ou_telemetry::otlp_http::OtlpIngestService, Box<dyn std::error::Error>> {
    use ou_telemetry::auth::{
        InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
        TelemetryIngestionSwitch,
    };
    use ou_telemetry::otlp_http::InMemoryPipelineConfigProvider;
    use ou_telemetry::pipelines::InMemoryScrubRuleStore;
    use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
    use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
    Ok(ou_telemetry::otlp_http::OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            ou_db_ch::WalConfig::new(wal.path()),
        ))?),
        encryption_secret: SECRET.to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(world.pool.clone())),
            Arc::new(ou_cache::LocalCacheBackend::new(4096)),
        )),
    })
}

/// One log record of the service `checkout`, carrying `content` as its exception when given.
fn checkout_log(content: Option<&ExceptionContent>) -> serde_json::Value {
    let attributes = content.map_or_else(Vec::new, |content| {
        vec![
            json!({"key": "exception.type", "value": {"stringValue": content.exception_type}}),
            json!({"key": "exception.message", "value": {"stringValue": content.message}}),
            json!({"key": "exception.stacktrace", "value": {"stringValue": content.stack_trace}}),
        ]
    });
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "checkout"}}]},
            "scopeLogs": [{"scope": {}, "logRecords": [{
                "timeUnixNano": Utc::now().timestamp_nanos_opt().unwrap_or_default().to_string(),
                "severityNumber": 17,
                "body": {"stringValue": "checkout failed"},
                "attributes": attributes,
            }]}],
        }],
    })
}

#[tokio::test]
async fn the_logs_ingest_merges_back_a_duplicate_a_failed_lookup_made() -> TestResult {
    use ou_telemetry::auth::{
        AuthorizedIngest, BatchCount, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    };
    use ou_telemetry::otlp_codec::decode_logs_json;
    let Some(mut world) = world().await? else {
        return Ok(());
    };
    let wal = tempfile::tempdir()?;
    let service = ingest_service(&world, &wal)?;
    let auth = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: world.project.clone(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    };
    // A record with no exception files the service.
    let plain = decode_logs_json(checkout_log(None).to_string().as_bytes())?;
    service.ingest_typed_logs(&auth, &plain, None).await?;
    world.service = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1::uuid AND "name" = 'checkout'"#,
    )
    .bind(&world.project)
    .fetch_one(&world.pool)
    .await?;
    let now = Utc::now();
    let (original, duplicate) = split_by_a_failed_lookup(&world, now).await?;

    let content = checkout_error();
    let record = decode_logs_json(checkout_log(Some(&content)).to_string().as_bytes())?;
    let stats = service.ingest_typed_logs(&auth, &record, None).await?;
    assert_eq!(stats.exception_rows, 1);

    let exceptions = world.exceptions().await?;
    let merged = exceptions
        .iter()
        .find(|row| row.id == duplicate)
        .ok_or("the duplicate is kept")?;
    assert_eq!(merged.merged_into.as_deref(), Some(original.as_str()));
    let survivor = exceptions
        .iter()
        .find(|row| row.id == original)
        .ok_or("the original is kept")?;
    assert_eq!(survivor.count, 5 + 3 + 1);
    assert_eq!(exceptions.len(), 2, "nothing is made: {exceptions:#?}");
    assert_eq!(world.merges_recorded().await?, 1);
    Ok(())
}
