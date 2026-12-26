//! Which stores OneUptime's workers may sample, and which of them are due
//! (`DataSecurityWorkerClaim.ts`), and which ones a probe may (`DataSecurityProbeClaim.ts`).
//!
//! The rule is one, asked when a store is claimed, again before it is read - a person may have
//! turned its scanning off since - and once more before anything of the scan is written: content
//! scanning on for the store and the project, not archived, of a kind a worker samples, of a
//! project that is served, and not a probe's.

use super::super::kinds::{provider, PROBE_SCANNABLE_KINDS, WORKER_CLAIMED_KINDS};
use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// How long a claimed store is held for the worker that took it.
pub(crate) const CLAIM_IN_HOURS: i64 = 1;
/// When a store was last claimed, in its `contentScanState`: the scan reads it from then on. A
/// probe's claim notes it too.
pub(crate) const CLAIMED_AT: &str = "claimedAt";
/// The most stores one run of the schedule claims.
pub const STORES_CLAIMED_PER_RUN: i64 = 50;
/// The subscription statuses of a served project.
const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];

/// A store a worker may sample, of a served project (`getWorkerContentScannableSql`): `$1` the
/// kinds, `$2` the statuses.
const IS_SCANNABLE: &str = r#"ds."scanProbeId" IS NULL
    AND ds."deletedAt" IS NULL
    AND ds."isContentScanEnabled" = true
    AND ds."isArchived" = false
    AND ds."kind" = ANY($1::text[])
    AND COALESCE(s."isContentScanEnabled", true) = true
    AND p."deletedAt" IS NULL
    AND p."isBlocked" = false
    AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
    AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))"#;

/// `isDataStoreContentScannableByProbe`: whether the probe `$2` may read the content of the store
/// `$1` now, and what it found may be kept. `$3` the provider, `$4` the kinds, `$5` the statuses.
/// The probe is the project's own.
const IS_SCANNABLE_BY_PROBE: &str = r#"SELECT EXISTS (
  SELECT 1 FROM "DataStore" ds
  INNER JOIN "Project" p ON ds."projectId" = p."_id"
  INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
  LEFT JOIN "DataSecuritySetting" s
    ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
  WHERE ds."_id" = $1
    AND ds."scanProbeId" = $2
    AND ds."deletedAt" IS NULL
    AND ds."isContentScanEnabled" = true
    AND ds."isArchived" = false
    AND ds."provider" = $3
    AND ds."kind" = ANY($4::text[])
    AND ds."probeConnectionVariable" IS NOT NULL
    AND ds."probeConnectionVariable" <> ''
    AND COALESCE(s."isContentScanEnabled", true) = true
    AND pr."isGlobalProbe" = false
    AND pr."projectId" = ds."projectId"
    AND pr."deletedAt" IS NULL
    AND p."deletedAt" IS NULL
    AND p."isBlocked" = false
    AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
    AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
)"#;

/// A store whose content is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueStore {
    /// The store.
    pub data_store_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for DueStore {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            data_store_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
        })
    }
}

fn kinds() -> Vec<String> {
    WORKER_CLAIMED_KINDS
        .iter()
        .map(|kind| (*kind).to_string())
        .collect()
}

/// Whether the probe may scan this store's content now, and what it found be kept.
pub async fn is_scannable_by_probe(
    pool: &PgPool,
    probe_id: Uuid,
    data_store_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(IS_SCANNABLE_BY_PROBE)
        .bind(data_store_id)
        .bind(probe_id)
        .bind(provider::SELF_MANAGED)
        .bind(PROBE_SCANNABLE_KINDS.to_vec())
        .bind(statuses())
        .fetch_one(pool)
        .await
}

fn statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|status| (*status).to_string())
        .collect()
}

/// `claimDueDataStoresForWorkers`: the longest overdue first, each held an hour on in the one
/// statement that takes it, so no two runs take the same store and one whose worker dies is due
/// again when the hold runs out.
pub async fn claim_due_stores(
    pool: &PgPool,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<DueStore>, sqlx::Error> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let sql = format!(
        r#"WITH "due" AS (
  SELECT ds."_id" AS "_id", ds."projectId" AS "projectId", ds."nextContentScanAt" AS "dueAt"
  FROM "DataStore" ds
  INNER JOIN "Project" p ON ds."projectId" = p."_id"
  LEFT JOIN "DataSecuritySetting" s
    ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
  WHERE (ds."nextContentScanAt" IS NULL OR ds."nextContentScanAt" <= $3)
    AND {IS_SCANNABLE}
  ORDER BY ds."nextContentScanAt" ASC NULLS FIRST
  LIMIT $4
  FOR NO KEY UPDATE OF ds SKIP LOCKED
),
"claimed" AS (
  UPDATE "DataStore" AS ds
  SET "nextContentScanAt" = $5::timestamptz,
      "contentScanState" = COALESCE(ds."contentScanState", '{{}}')
        || jsonb_build_object('{CLAIMED_AT}', $3::timestamptz)
  FROM "due"
  WHERE ds."_id" = "due"."_id"
  RETURNING ds."_id"
)
SELECT "due"."_id" AS "_id", "due"."projectId" AS "projectId"
FROM "due"
INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
ORDER BY "due"."dueAt" ASC NULLS FIRST"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(kinds())
        .bind(statuses())
        .bind(now)
        .bind(limit)
        .bind(now + Duration::hours(CLAIM_IN_HOURS))
        .fetch_all(pool)
        .await
}

/// The scan of a store that is read through another cloud connection from now on: due at once,
/// where that one lets a scan in and none read the store for as long as the project's scans are
/// apart.
pub(crate) async fn make_due_where_unread(
    pool: &PgPool,
    data_store_id: Uuid,
    cloud_connection_id: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "DataStore" ds
           SET "nextContentScanAt" = $2
           FROM "CloudConnection" c
           WHERE ds."_id" = $1 AND ds."nextContentScanAt" > $2
             AND c."_id" = $3::uuid AND c."deletedAt" IS NULL
             AND c."isEnabled" = true AND c."config"->>'dataSecurity' = 'content'
             AND (ds."contentScannedAt" IS NULL
               OR ds."contentScannedAt" <= $2 - make_interval(hours => COALESCE(
                 (SELECT s."contentScanIntervalInHours" FROM "DataSecuritySetting" s
                  WHERE s."projectId" = ds."projectId" AND s."deletedAt" IS NULL LIMIT 1), 24)))"#,
    )
    .bind(data_store_id)
    .bind(now)
    .bind(cloud_connection_id)
    .execute(pool)
    .await
    .map(drop)
}

/// `isDataStoreContentScannableByWorkers`: whether OneUptime's workers may read this store's
/// content now.
pub async fn is_scannable_by_workers(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"SELECT EXISTS (
  SELECT 1 FROM "DataStore" ds
  INNER JOIN "Project" p ON ds."projectId" = p."_id"
  LEFT JOIN "DataSecuritySetting" s
    ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
  WHERE ds."_id" = $3 AND ds."projectId" = $4
    AND {IS_SCANNABLE}
)"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(kinds())
        .bind(statuses())
        .bind(data_store_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
}
