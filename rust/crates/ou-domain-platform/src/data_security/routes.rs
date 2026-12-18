//! Data Security's routes this server serves (of Node's `DataSecurityAPI.ts`, at `9d77202ce4e`):
//! its Overview, and scanning or checking a store now.

use super::jobs::queue_evaluation;
use super::overview::overview;
use super::scan_now::{scan_now_refusal, ScanFacts, ScanProbe};
use crate::security_data::{DS_OPERATE, DS_READ};
use crate::security_data_hooks::common::{enqueue, worker_job};
use crate::served_route::{route, Call};
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_db_pg::trial_features::TrialHeldBackFeature;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job that samples one store's content.
const SCAN_STORE_JOB: &str = "DataSecurity:ScanStore";
/// What a store that is not the project's answers.
const STORE_NOT_FOUND: &str = "Data store not found.";
/// What checking a store a cloud connection found answers here.
pub const CLOUD_STORE_NOT_READ: &str = "OneUptime does not read cloud accounts on this server yet, so this store's configuration cannot be read again. Its checks run on what was last read of it.";

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

route!(
    /// `POST /data-security/overview`.
    read_overview,
    DS_READ,
    |call| {
        // The reader's zone, which the page sends: the issue trend counts the reader's days.
        let timezone = call.body.get("timezone").and_then(Value::as_str);
        overview(&call.pool, call.project_id, timezone)
            .await
            .map_err(db)
    }
);

/// What decides whether the store of the path is scanned now.
async fn scan_facts(call: &Call, id: Uuid) -> Result<ScanFacts, DbError> {
    let row = sqlx::query(
        r#"SELECT s."kind", s."provider", s."isContentScanEnabled", s."isArchived", s."scanProbeId",
                  s."probeConnectionVariable", p."_id" AS "probeId", p."name" AS "probeName",
                  p."isGlobalProbe", p."projectId" AS "probeProjectId", p."connectionStatus",
                  COALESCE(d."isContentScanEnabled", true) AS "scansContent",
                  COALESCE(d."isTelemetryScanEnabled", true) AS "scansTelemetry"
           FROM "DataStore" s
           LEFT JOIN "Probe" p ON p."_id" = s."scanProbeId" AND p."deletedAt" IS NULL
           LEFT JOIN "DataSecuritySetting" d
             ON d."projectId" = s."projectId" AND d."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(call.project_id)
    .fetch_optional(&call.pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Err(DbError::BadData(STORE_NOT_FOUND.to_string()));
    };
    let read = || -> Result<ScanFacts, sqlx::Error> {
        let probe = match row.try_get::<Option<Uuid>, _>("probeId")? {
            Some(_) => Some(ScanProbe {
                name: row
                    .try_get::<Option<String>, _>("probeName")?
                    .unwrap_or_default(),
                is_global: row.try_get::<Option<bool>, _>("isGlobalProbe")? == Some(true),
                project_id: row.try_get("probeProjectId")?,
                is_disconnected: row
                    .try_get::<Option<String>, _>("connectionStatus")?
                    .as_deref()
                    == Some("disconnected"),
            }),
            None => None,
        };
        Ok(ScanFacts {
            project_id: call.project_id,
            kind: row.try_get("kind")?,
            provider: row.try_get("provider")?,
            is_content_scan_enabled: row.try_get("isContentScanEnabled")?,
            is_archived: row.try_get("isArchived")?,
            probe_connection_variable: row.try_get("probeConnectionVariable")?,
            scan_probe: row
                .try_get::<Option<Uuid>, _>("scanProbeId")?
                .map(|_| probe),
            scans_content: row.try_get("scansContent")?,
            scans_telemetry: row.try_get("scansTelemetry")?,
        })
    };
    read().map_err(db)
}

route!(
    /// `POST /data-store/:id/scan-now`: the store's content, sampled now instead of at its next
    /// scheduled scan. Only what a claim would hand out is scanned: never a store whose scanning a
    /// person turned off, nor one nothing will scan.
    scan_store_now,
    DS_OPERATE,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataSecurityScans)
            .await?;
        let id = call.path_id("Not found.")?;
        let facts = scan_facts(&call, id).await?;
        if let Some(refusal) = scan_now_refusal(&facts) {
            return Err(DbError::BadData(refusal));
        }
        sqlx::query(
            r#"UPDATE "DataStore" SET "nextContentScanAt" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(call.now)
        .execute(&call.pool)
        .await
        .map_err(db)?;
        // A probe's store waits for its probe to ask: no worker scans it.
        if facts.scan_probe.is_none() {
            let job = worker_job(
                SCAN_STORE_JOB,
                json!({
                    "projectId": call.project_id.to_string(),
                    "dataStoreId": id.to_string(),
                }),
                Duration::ZERO,
                Some(format!("data-security-scan-{id}")),
            );
            enqueue(
                Some(&call.pool),
                &job,
                &format!("DataSecurity: could not queue the scan of store {id}:"),
            )
            .await;
        }
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-store/:id/check-now`: the project's checks, run again now.
    check_store_now,
    DS_OPERATE,
    |call| {
        let id = call.path_id("Not found.")?;
        let found: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "cloudConnectionId" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(call.project_id)
        .fetch_optional(&call.pool)
        .await
        .map_err(db)?;
        match found {
            None => Err(DbError::BadData(STORE_NOT_FOUND.to_string())),
            // A check of what was read before would not say what the store is now.
            Some(Some(_)) => Err(DbError::BadData(CLOUD_STORE_NOT_READ.to_string())),
            Some(None) => {
                queue_evaluation(&call.pool, call.project_id).await;
                Ok(json!({}))
            }
        }
    }
);

/// The routes this server serves of Data Security's.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/data-security/overview", post(read_overview))
        .route("/data-store/{id}/scan-now", post(scan_store_now))
        .route("/data-store/{id}/check-now", post(check_store_now))
}
