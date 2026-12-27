//! `Measurement:Backfill`, and the one-time backfill of the exceptions found after the cutover.
//!
//! A measurement that is made, or whose ends are changed, has its values worked out for every
//! record its project has already (`Workers/Jobs/Measurement/BackfillMeasurements.ts`): a page
//! of them at a time, oldest first, from where the last run stopped. One asked for again while
//! it is walked starts over with the next run, as its cursor is only ever moved for the request
//! it was read with.
//!
//! - [`backfill_missing_telemetry_exceptions`]: one-shot idempotent backfill reading
//!   distinct `(projectId, primaryEntityId, fingerprint)` groups from ClickHouse
//!   `ExceptionItemV3` and inserting any group missing from PostgreSQL `"TelemetryException"`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_runtime::job_failures::one_failed;
use ou_telemetry::measurements::{recompute, MeasuredRecord};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use std::collections::HashSet;
use std::sync::Arc;

/// Job name for `Measurement:Backfill`.
pub const MEASUREMENT_BACKFILL_JOB: &str = "Measurement:Backfill";

/// How many records are worked out at once, and how many times over in one run: a large project
/// does not keep the others waiting.
const PAGE_SIZE: i64 = 500;
const MAX_PAGES_PER_RUN: usize = 10;

/// Registers the `Measurement:Backfill` executor on `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        MEASUREMENT_BACKFILL_JOB,
        Arc::new(MeasurementBackfillExecutor { deps: deps.clone() }),
    );
}

#[derive(Debug, Clone)]
struct MeasurementBackfillExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for MeasurementBackfillExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = run_measurement_backfill(&self.deps, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{MEASUREMENT_BACKFILL_JOB}: worked out {count} measurement value(s)"),
        })
    }
}

/// A measurement whose project's records are still to be worked out, and the last one that was.
#[derive(Debug)]
struct Walk {
    id: Uuid,
    project: Uuid,
    requested_at: DateTime<Utc>,
    cursor: Option<Place>,
}

/// A record's place among its project's: when it was made, and its id.
type Place = (DateTime<Utc>, Uuid);

/// The records one run worked out already: working a record out works out every measurement
/// of its project, so the walks of its other measurements in the same run have nothing to add.
type WorkedOut = HashSet<(&'static str, Uuid)>;

/// One run of `Measurement:Backfill`, the request made first first, until `deadline`. Returns
/// how many values it worked out. A kind of record failing does not stop the others.
pub async fn run_measurement_backfill(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let mut values = 0;
    let mut worked_out = WorkedOut::new();
    for record in MeasuredRecord::ALL {
        let pending = format!(
            r#"SELECT "_id", "projectId", "backfillRequestedAt", "backfillCursorCreatedAt",
                      "backfillCursorId"
               FROM "{}Measurement"
               WHERE "deletedAt" IS NULL AND "backfillRequestedAt" IS NOT NULL
                 AND "backfillCompletedAt" IS NULL
               ORDER BY "backfillRequestedAt", "_id" LIMIT $1"#,
            record.table()
        );
        type Pending = (
            Uuid,
            Uuid,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<Uuid>,
        );
        let pending: Vec<Pending> = sqlx::query_as(sqlx::AssertSqlSafe(pending))
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
        for (id, project, requested_at, created_at, last_id) in pending {
            if deadline.has_passed() {
                return Ok(values);
            }
            let walk = Walk {
                id,
                project,
                requested_at,
                cursor: created_at.zip(last_id),
            };
            match walk.run(deps, record, deadline, &mut worked_out).await {
                Ok(worked_out) => values += worked_out,
                Err(error) => {
                    tracing::error!(
                    "{MEASUREMENT_BACKFILL_JOB}: {}Measurement {} could not be worked out for its project's records: {error}",
                    record.table(),
                    walk.id
                );
                    one_failed("measurements", &error);
                }
            }
        }
    }
    Ok(values)
}

impl Walk {
    async fn run(
        &self,
        deps: &ExecutorDeps,
        record: MeasuredRecord,
        deadline: &JobDeadline,
        worked_out: &mut WorkedOut,
    ) -> Result<u64, sqlx::Error> {
        let mut values = 0;
        let mut cursor = self.cursor;
        for _ in 0..MAX_PAGES_PER_RUN {
            if deadline.has_passed() {
                break;
            }
            let page = self.page(deps, record, cursor).await?;
            let ids: Vec<Uuid> = page.iter().map(|(_, id)| *id).collect();
            let fresh: Vec<Uuid> = ids
                .iter()
                .copied()
                .filter(|id| !worked_out.contains(&(record.table(), *id)))
                .collect();
            if !fresh.is_empty() {
                values += recompute(
                    &deps.service,
                    &deps.pool,
                    deps.clickhouse.as_ref(),
                    deps.valkey.as_deref(),
                    record,
                    self.project,
                    &fresh,
                )
                .await?
                .values;
                worked_out.extend(fresh.iter().map(|id| (record.table(), *id)));
            }
            cursor = page.last().copied().or(cursor);
            let is_last = (ids.len() as i64) < PAGE_SIZE;
            // Asked for again, or gone, while it was walked: the next run starts it over.
            if !self.keep_place(deps, record, cursor, is_last).await? || is_last {
                break;
            }
        }
        Ok(values)
    }

    /// The project's next records after `cursor`, the oldest first.
    async fn page(
        &self,
        deps: &ExecutorDeps,
        record: MeasuredRecord,
        cursor: Option<Place>,
    ) -> Result<Vec<Place>, sqlx::Error> {
        let sql = format!(
            r#"SELECT "createdAt", "_id" FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ($2::timestamptz IS NULL OR ("createdAt", "_id") > ($2, $3::uuid))
               ORDER BY "createdAt", "_id" LIMIT $4"#,
            record.table()
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.project)
            .bind(cursor.map(|(created_at, _)| created_at))
            .bind(cursor.map(|(_, id)| id))
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
    }

    /// Keeps how far the walk came, and that it is done once `is_last`. Says whether the
    /// request it was read with still stands.
    async fn keep_place(
        &self,
        deps: &ExecutorDeps,
        record: MeasuredRecord,
        cursor: Option<Place>,
        is_last: bool,
    ) -> Result<bool, sqlx::Error> {
        let sql = format!(
            r#"UPDATE "{}Measurement"
               SET "backfillCursorCreatedAt" = $3, "backfillCursorId" = $4,
                   "backfillCompletedAt" = CASE WHEN $5 THEN now() END, "updatedAt" = now()
               WHERE "_id" = $1 AND "backfillRequestedAt" = $2 AND "deletedAt" IS NULL"#,
            record.table()
        );
        let kept = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .bind(self.requested_at)
            .bind(cursor.map(|(created_at, _)| created_at))
            .bind(cursor.map(|(_, id)| id))
            .bind(is_last)
            .execute(&deps.pool)
            .await?;
        Ok(kept.rows_affected() > 0)
    }
}

fn format_ch_dt(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

// ============================================================================
// Post-Cutover Exception Backfill Helper (`#14436` Done-when #4)
// ============================================================================

/// Scans distinct `(projectId, primaryEntityId, primaryEntityType, fingerprint)` groups
/// from ClickHouse `ExceptionItemV3` and idempotently inserts any group missing in
/// PostgreSQL `"TelemetryException"` (`ON CONFLICT DO NOTHING`), turning post-cutover
/// raw exceptions into tracked issues once without duplicating existing ones.
pub async fn backfill_missing_telemetry_exceptions(
    deps: &ExecutorDeps,
    since: Option<DateTime<Utc>>,
) -> Result<u64, HandlerError> {
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let where_time = match since {
        Some(ts) => format!(" AND time >= '{}'", format_ch_dt(ts)),
        None => String::new(),
    };
    let sql = format!(
        "SELECT toString(projectId) AS projectId, \
                toString(primaryEntityId) AS primaryEntityId, \
                argMax(primaryEntityType, time) AS primaryEntityType, \
                fingerprint, \
                count() AS occuranceCount, \
                toUnixTimestamp64Milli(min(time)) AS firstSeenMs, \
                toUnixTimestamp64Milli(max(time)) AS lastSeenMs, \
                argMax(message, time) AS message, \
                argMax(exceptionType, time) AS exceptionType, \
                argMax(stackTrace, time) AS stackTrace, \
                argMin(release, time) AS firstSeenInRelease, \
                argMax(release, time) AS lastSeenInRelease, \
                argMax(environment, time) AS environment \
         FROM ExceptionItemV3 \
         WHERE fingerprint != ''{where_time} \
         GROUP BY projectId, primaryEntityId, fingerprint \
         LIMIT 50000"
    );

    let rows = ch
        .query_readonly_json_rows::<JsonValue>(&sql, 60)
        .await
        .map_err(|e| HandlerError::Failed(format!("ExceptionItemV3 backfill read failed: {e}")))?;

    let mut inserted = 0u64;
    let now = Utc::now();

    for r in rows {
        let project_id_str = r
            .get("projectId")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let entity_id_str = r
            .get("primaryEntityId")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let fingerprint = r
            .get("fingerprint")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let (Ok(project_id), Ok(primary_entity_id)) = (
            Uuid::parse_str(project_id_str),
            Uuid::parse_str(entity_id_str),
        ) else {
            continue;
        };
        if fingerprint.is_empty() {
            continue;
        }
        let primary_entity_type = r
            .get("primaryEntityType")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("OpenTelemetry");
        let occ_count = r
            .get("occuranceCount")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(1)
            .clamp(1, i64::from(i32::MAX)) as i32;
        let first_seen = r
            .get("firstSeenMs")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or(now);
        let last_seen = r
            .get("lastSeenMs")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or(now);
        let opt_str = |k: &str| -> Option<String> {
            r.get(k)
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let res = sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "primaryEntityId", "primaryEntityType", "fingerprint",
                   "message", "exceptionType", "stackTrace",
                   "firstSeenAt", "lastSeenAt", "occuranceCount",
                   "firstSeenInRelease", "lastSeenInRelease", "environment",
                   "isResolved", "isArchived", "unhandled",
                   "createdByActorType"
               ) VALUES (
                   $1, $14, $14, 1, $2,
                   $3, $4, $5,
                   $6, $7, $8,
                   $9, $10, $11,
                   $12, $13, $15,
                   FALSE, FALSE, FALSE,
                   'System'
               )
               ON CONFLICT ("projectId", "primaryEntityId", "fingerprint") DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(fingerprint)
        .bind(opt_str("message"))
        .bind(opt_str("exceptionType"))
        .bind(opt_str("stackTrace"))
        .bind(first_seen)
        .bind(last_seen)
        .bind(occ_count)
        .bind(opt_str("firstSeenInRelease"))
        .bind(opt_str("lastSeenInRelease"))
        .bind(now)
        .bind(opt_str("environment"))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        inserted = inserted.saturating_add(res.rows_affected());
    }

    Ok(inserted)
}
