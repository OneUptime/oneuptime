//! One store's content scan, and the schedule that queues them (`claimDueStores` and `scanStore`
//! of Node's `DataSecurityRunner.ts`, at `9d77202ce4e`).

use super::super::jobs::{queue_evaluation, queue_store_scan};
use super::super::kinds::{kind, kind_info, provider};
use super::claim::{claim_due_stores, is_scannable_by_workers, STORES_CLAIMED_PER_RUN};
use super::findings::{record_content_scan, record_failed_scan, ScanOf, FAILED, SKIPPED};
use super::sampler::{sample_database, ContentScanResult};
use super::setup::{scan_setup, ScanSetup};
use super::sql_server::read_sql_server_target;
use crate::data_observability::collection::{
    database_connection_approval, ApprovedHosts, DatabaseHostGuard,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::trial_features::{TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::PgService;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What a store with no way to read it is recorded as.
const NO_WAY_IN: &str = "Content scanning needs the connection's content permission, or a connection string for a store you run.";
/// Why a scan whose project has free text read by the names-and-addresses model says it was not.
const MODEL_NOT_RUN: &str = "Names and street addresses in free text were not looked for: the model could not start on this server.";

/// What a scan reaches.
#[derive(Debug, Clone, Copy)]
pub struct ScanContext<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Where the server may open a database connection.
    pub guard: &'a dyn DatabaseHostGuard,
    /// The key connection strings are kept encrypted with, and the one before it.
    pub secrets: (&'a str, Option<&'a str>),
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`).
    pub trial_gate: &'a dyn TrialFeatureGate,
}

/// How a scan ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutcome {
    /// It read the store, and wrote this many findings.
    Read {
        /// The tables read.
        tables: u64,
        /// The findings written.
        findings: u64,
    },
    /// It could not, and the store says why.
    NotRead(String),
    /// The store is not one to scan, or stopped being one while it was read: nothing is written.
    NotScanned,
}

/// Claims the stores that are due and queues a job for each. Returns how many were queued.
pub async fn queue_due_scans(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let due = claim_due_stores(pool, STORES_CLAIMED_PER_RUN, now).await?;
    let mut queued = 0;
    for store in &due {
        if queue_store_scan(pool, store.project_id, store.data_store_id).await {
            queued += 1;
        }
    }
    Ok(queued)
}

struct Store {
    kind: String,
    connection_string: Option<String>,
    has_cloud_content: bool,
    exclusions: Vec<String>,
}

async fn read_store(
    ctx: &ScanContext<'_>,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Store>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT s."kind", s."connectionString", s."scanExclusions",
                  COALESCE(c."config"->>'dataSecurity' = 'content', false) AS "hasCloudContent"
           FROM "DataStore" s
           LEFT JOIN "CloudConnection" c ON c."_id" = s."cloudConnectionId"
             AND c."projectId" = s."projectId" AND c."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await?;
    row.map(|row| {
        let exclusions: Option<Value> = row.try_get("scanExclusions")?;
        Ok(Store {
            kind: row.try_get("kind")?,
            connection_string: row
                .try_get::<Option<String>, _>("connectionString")?
                .filter(|text| !text.is_empty()),
            has_cloud_content: row.try_get("hasCloudContent")?,
            exclusions: exclusions
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        })
    })
    .transpose()
}

/// The engine a self-managed database is sampled with here.
fn engine_of(kind_name: &str) -> Option<&'static str> {
    match kind_name {
        kind::POSTGRESQL => Some("postgresql"),
        kind::MYSQL => Some("mysql"),
        kind::SQL_SERVER => Some("sqlserver"),
        _ => None,
    }
}

/// Why this server does not sample a kind Node sampled.
fn not_sampled_here(kind_name: &str) -> String {
    format!(
        "OneUptime does not scan {kind_name} stores on this server yet: it scans PostgreSQL, MySQL, MariaDB and SQL Server databases."
    )
}

/// Where this server may connect for a connection string (`assertDatabaseConnectionAllowed`): the
/// addresses the egress guard approved for each host it names, which the session dials; or why
/// it may not connect. A SQL Server's host is held to the guard and dialed by name.
async fn approval_of(
    guard: &dyn DatabaseHostGuard,
    engine: &str,
    connection_string: &str,
) -> Result<ApprovedHosts, String> {
    if engine != "sqlserver" {
        return database_connection_approval(guard, engine, connection_string).await;
    }
    let target = read_sql_server_target(connection_string)?;
    match guard.refusal(&target.host).await {
        Some(refusal) => Err(refusal),
        None => Ok(ApprovedHosts::default()),
    }
}

/// What reading a store came to.
enum Sampled {
    Read(Box<ContentScanResult>),
    /// Nothing could read it: its status and why, and whether only a newer server will.
    Not {
        status: &'static str,
        why: String,
        is_for_later: bool,
    },
}

async fn sample_store(ctx: &ScanContext<'_>, store: &Store, setup: &ScanSetup) -> Sampled {
    let not = |status, why: String, is_for_later| Sampled::Not {
        status,
        why,
        is_for_later,
    };
    let is_self_managed =
        kind_info(&store.kind).is_some_and(|info| info.provider == provider::SELF_MANAGED);
    if !is_self_managed {
        return if store.has_cloud_content {
            not(FAILED, not_sampled_here(&store.kind), true)
        } else {
            not(SKIPPED, NO_WAY_IN.to_string(), true)
        };
    }
    let Some(stored) = &store.connection_string else {
        return not(SKIPPED, NO_WAY_IN.to_string(), true);
    };
    let Some(engine) = engine_of(&store.kind) else {
        return not(FAILED, not_sampled_here(&store.kind), true);
    };
    let (secret, previous) = ctx.secrets;
    let connection_string = match ou_crypto::decrypt_with_rotation(stored, secret, previous) {
        Ok(connection_string) => connection_string,
        Err(error) => {
            return not(
                FAILED,
                format!("The store's connection string could not be read: {error}"),
                false,
            )
        }
    };
    // Every host the connection string can reach is held to the egress guard, and the session
    // dials the addresses it approved.
    let approved = match approval_of(ctx.guard, engine, &connection_string).await {
        Ok(approved) => approved,
        Err(refusal) => return not(FAILED, refusal, false),
    };
    match sample_database(
        engine,
        &connection_string,
        &approved,
        &store.exclusions,
        setup,
    )
    .await
    {
        Ok(result) => Sampled::Read(Box::new(result)),
        Err(error) => not(FAILED, error, false),
    }
}

/// Samples one store's content (`scanStore`). Before it reads anything it asks the claim's rule
/// again: a store whose switch was turned off, or whose project turned content scanning off or
/// stopped being served, after it was claimed - or one Scan Now queued - is left alone. It asks
/// once more before it writes what it read, so the same turned off while it read keeps nothing of
/// the scan: no finding, and no masked sample.
pub async fn scan_store(
    ctx: &ScanContext<'_>,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<ScanOutcome, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let scan = ScanOf {
        project_id,
        data_store_id,
        started_at: Utc::now(),
    };
    let is_scannable = || is_scannable_by_workers(ctx.pool, project_id, data_store_id);
    if !is_scannable().await.map_err(failed)? {
        return Ok(ScanOutcome::NotScanned);
    }
    let Some(store) = read_store(ctx, project_id, data_store_id)
        .await
        .map_err(failed)?
    else {
        return Ok(ScanOutcome::NotScanned);
    };
    let setup = scan_setup(ctx.pool, project_id, ctx.secrets.0, scan.started_at)
        .await
        .map_err(failed)?;
    // Scanning connects OneUptime's own workers to the store: held back from a trial without a
    // card, for stores saved before that was asked too. The store waits for its next scan, as
    // one whose scanning is off does.
    if !ctx
        .trial_gate
        .may_use(&project_id.to_string())
        .await
        .map_err(|error| format!("Failed to read whether project {project_id} may scan: {error}"))?
    {
        let why = TrialHeldBackFeature::DataSecurityScans.held_back_message();
        let now = Utc::now();
        let next = now + Duration::hours(setup.interval_in_hours);
        record_failed_scan(ctx.service, scan, SKIPPED, &why, Some(next), now).await;
        return Ok(ScanOutcome::NotRead(why));
    }
    let sampled = sample_store(ctx, &store, &setup).await;
    if !is_scannable().await.map_err(failed)? {
        return Ok(ScanOutcome::NotScanned);
    }
    let now = Utc::now();
    match sampled {
        Sampled::Read(mut result) => {
            if setup.wants_model && result.rows_read > 0 {
                result.warnings.push(MODEL_NOT_RUN.to_string());
            }
            let findings =
                record_content_scan(ctx.service, ctx.pool, scan, &setup, &result, now).await?;
            // Sensitivity, checks and issues follow from what was found.
            queue_evaluation(ctx.pool, project_id).await;
            Ok(ScanOutcome::Read {
                tables: result.objects_read,
                findings,
            })
        }
        Sampled::Not {
            status,
            why,
            is_for_later,
        } => {
            // Tried again when its claim runs out, unless nothing here will read it any sooner.
            let next = is_for_later.then(|| now + Duration::hours(setup.interval_in_hours));
            record_failed_scan(ctx.service, scan, status, &why, next, now).await;
            Ok(ScanOutcome::NotRead(why))
        }
    }
}
