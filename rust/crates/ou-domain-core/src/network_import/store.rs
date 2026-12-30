//! The rows of imports (`NetworkDeviceDiscoveryImport`), and the job that works them.

use super::model::{results_json, HostResult, ImportProgress, ImportRow, ImportStatus};
use chrono::{DateTime, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Node's name of a project's import job (`DISCOVERY_IMPORT_JOB`).
pub const RUN_DISCOVERY_IMPORTS: &str = "NetworkDeviceDiscovery:RunDiscoveryImports";

/// The columns [`read_row`] reads, beside `hosts`.
const IMPORT_COLUMNS: &str = r#"i."_id", i."projectId", i."networkDeviceDiscoveryScanId", i."status",
    i."settings", i."results", i."progress", i."monitorTemplateName", i."error",
    i."stopRequestedAt", i."resumeCount", i."retryOfImportId", i."createdByUserId",
    i."createdAt", i."updatedAt", i."startedAt", i."completedAt",
    (SELECT COALESCE(NULLIF(btrim(u."name"), ''), u."email") FROM "User" u
     WHERE u."_id" = i."createdByUserId") AS "createdByUserName""#;

fn read_row(row: &sqlx::postgres::PgRow) -> Result<ImportRow, sqlx::Error> {
    let status: String = row.try_get("status")?;
    Ok(ImportRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        scan_id: row.try_get("networkDeviceDiscoveryScanId")?,
        status: ImportStatus::read(&status).unwrap_or(ImportStatus::Failed),
        settings: row.try_get("settings")?,
        hosts: row.try_get("hosts").unwrap_or_default(),
        results: row.try_get("results")?,
        progress: row.try_get("progress")?,
        monitor_template_name: row.try_get("monitorTemplateName")?,
        error: row.try_get("error")?,
        stop_requested_at: row.try_get("stopRequestedAt")?,
        resume_count: row.try_get("resumeCount")?,
        retry_of_import_id: row.try_get("retryOfImportId")?,
        created_by_user_id: row.try_get("createdByUserId")?,
        created_by_user_name: row.try_get("createdByUserName")?,
        created_at: row.try_get("createdAt")?,
        updated_at: row.try_get("updatedAt")?,
        started_at: row.try_get("startedAt")?,
        completed_at: row.try_get("completedAt")?,
    })
}

/// The import `id`, its hosts with it when `with_hosts`.
pub async fn read_import(
    pool: &PgPool,
    id: Uuid,
    with_hosts: bool,
) -> Result<Option<ImportRow>, sqlx::Error> {
    let hosts = if with_hosts { r#", i."hosts""# } else { "" };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {IMPORT_COLUMNS}{hosts} FROM "NetworkDeviceDiscoveryImport" i
           WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(read_row)
    .transpose()
}

/// The last import of a scan.
pub async fn latest_of_scan(
    pool: &PgPool,
    project_id: Uuid,
    scan_id: Uuid,
) -> Result<Option<ImportRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {IMPORT_COLUMNS} FROM "NetworkDeviceDiscoveryImport" i
           WHERE i."projectId" = $1 AND i."networkDeviceDiscoveryScanId" = $2
             AND i."deletedAt" IS NULL
           ORDER BY i."createdAt" DESC, i."_id" DESC LIMIT 1"#
    )))
    .bind(project_id)
    .bind(scan_id)
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(read_row)
    .transpose()
}

/// Which imports of a project a list has, of those made of scans and of those made of anything
/// else.
#[derive(Debug, Clone)]
pub struct ListedImports {
    /// The scans whose imports it has; `None` for every scan.
    pub of_scans: Option<Vec<Uuid>>,
    /// Whether it has everybody's of the others.
    pub of_others: bool,
    /// Who sees the others that they started, whatever `of_others` says.
    pub started_by: Option<Uuid>,
}

/// The scans that the project's unfinished imports are made of.
pub async fn scans_being_imported(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT i."networkDeviceDiscoveryScanId" FROM "NetworkDeviceDiscoveryImport" i
           WHERE i."projectId" = $1 AND i."status" IN ('Queued', 'Running')
             AND i."deletedAt" IS NULL AND i."networkDeviceDiscoveryScanId" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Those of the project's imports in `listed` that have not finished, the oldest first, `limit`
/// at most.
pub async fn active_imports(
    pool: &PgPool,
    project_id: Uuid,
    listed: &ListedImports,
    limit: i64,
) -> Result<Vec<ImportRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {IMPORT_COLUMNS} FROM "NetworkDeviceDiscoveryImport" i
           WHERE i."projectId" = $1 AND i."status" IN ('Queued', 'Running')
             AND i."deletedAt" IS NULL
             AND CASE WHEN i."networkDeviceDiscoveryScanId" IS NULL
               THEN $3 OR i."createdByUserId" = $4
               ELSE $2::uuid[] IS NULL OR i."networkDeviceDiscoveryScanId" = ANY($2) END
           ORDER BY i."createdAt" ASC, i."_id" ASC LIMIT $5"#
    )))
    .bind(project_id)
    .bind(listed.of_scans.as_deref())
    .bind(listed.of_others)
    .bind(listed.started_by)
    .bind(limit)
    .fetch_all(pool)
    .await?
    .iter()
    .map(read_row)
    .collect()
}

/// The project's imports that have not finished and were not written since `before`: their job
/// never ran, or the worker that ran it is gone.
pub async fn silent_imports(
    pool: &PgPool,
    before: DateTime<Utc>,
) -> Result<Vec<ImportRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {IMPORT_COLUMNS} FROM "NetworkDeviceDiscoveryImport" i
           WHERE i."status" IN ('Queued', 'Running') AND i."deletedAt" IS NULL
             AND i."updatedAt" < $1
           ORDER BY i."createdAt" ASC, i."_id" ASC LIMIT 10000"#
    )))
    .bind(before)
    .fetch_all(pool)
    .await?
    .iter()
    .map(read_row)
    .collect()
}

/// The next import of the project to work on: the one under way, else the one queued longest.
pub async fn next_import(pool: &PgPool, project_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryImport"
           WHERE "projectId" = $1 AND "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL
           ORDER BY ("status" = 'Running') DESC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

/// An import to queue.
#[derive(Debug, Clone)]
pub struct NewImport {
    /// Its project.
    pub project_id: Uuid,
    /// The scan it imports from.
    pub scan_id: Option<Uuid>,
    /// What it was asked with.
    pub settings: Value,
    /// Its hosts.
    pub hosts: Value,
    /// Their results so far: none reached.
    pub results: Vec<HostResult>,
    /// The template its monitors are made from.
    pub monitor_template_name: Option<String>,
    /// Who asked for it.
    pub user_id: Uuid,
    /// The import whose failed hosts it tries again.
    pub retry_of: Option<Uuid>,
}

/// Queues an import, and the job that works it.
pub async fn queue_import(pool: &PgPool, import: &NewImport) -> Result<Uuid, String> {
    let id = Uuid::now_v7();
    let template_name = import
        .monitor_template_name
        .as_deref()
        .map(|name| super::names::cut(name, 100));
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
               "_id", "projectId", "networkDeviceDiscoveryScanId", "status", "settings", "hosts",
               "results", "progress", "monitorTemplateName", "retryOfImportId", "resumeCount",
               "createdByUserId", "createdByActorType", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'Queued', $4, $5, $6, $7, $8, $9, 0, $10, 'User', 1, now(), now())"#,
    )
    .bind(id)
    .bind(import.project_id)
    .bind(import.scan_id)
    .bind(&import.settings)
    .bind(&import.hosts)
    .bind(results_json(&import.results))
    .bind(ImportProgress::of(&import.results).to_json())
    .bind(template_name)
    .bind(import.retry_of)
    .bind(import.user_id)
    .execute(pool)
    .await
    .map_err(|err| err.to_string())?;
    enqueue_job(pool, import.project_id, &id.to_string()).await?;
    Ok(id)
}

/// Queues the project's import job (`DiscoveryImportRunner.enqueue`); `occasion` tells one
/// asking from another, so a project's job is queued once for each.
pub async fn enqueue_job(pool: &PgPool, project_id: Uuid, occasion: &str) -> Result<(), String> {
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": RUN_DISCOVERY_IMPORTS,
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!("discovery-import-{project_id}-{occasion}"));
    PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Marks a queued import as under way.
pub async fn start_import(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "status" = 'Running', "startedAt" = COALESCE("startedAt", now()),
               "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Queued' AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Keeps what came of an import's hosts so far.
pub async fn keep_results(
    pool: &PgPool,
    id: Uuid,
    results: &[HostResult],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "results" = $2, "progress" = $3, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(results_json(results))
    .bind(ImportProgress::of(results).to_json())
    .execute(pool)
    .await
    .map(|_| ())
}

/// Ends an import that has not ended, with what came of its hosts and, when it failed, why.
/// Returns whether it was this that ended it.
pub async fn end_import(
    pool: &PgPool,
    id: Uuid,
    status: ImportStatus,
    results: &[HostResult],
    error: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let ended = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "status" = $2, "results" = $3, "progress" = $4, "error" = COALESCE($5, "error"),
               "completedAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(status.as_str())
    .bind(results_json(results))
    .bind(ImportProgress::of(results).to_json())
    .bind(error)
    .execute(pool)
    .await?;
    Ok(ended.rows_affected() > 0)
}

/// Asks an import to stop.
pub async fn request_stop(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "stopRequestedAt" = COALESCE("stopRequestedAt", now()), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Whether an import is to go no further: a person asked it to stop, or it ended elsewhere.
pub async fn is_stop_requested(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT NOT EXISTS (
             SELECT 1 FROM "NetworkDeviceDiscoveryImport"
             WHERE "_id" = $1 AND "status" IN ('Queued', 'Running')
               AND "stopRequestedAt" IS NULL AND "deletedAt" IS NULL)"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Counts one more time a silent import is picked up again, while nothing wrote it since
/// `read_at`. Returns whether it is this that picks it up.
pub async fn count_resume(
    pool: &PgPool,
    id: Uuid,
    read_at: Option<DateTime<Utc>>,
) -> Result<bool, sqlx::Error> {
    let resumed = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "resumeCount" = "resumeCount" + 1, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Running' AND "updatedAt" IS NOT DISTINCT FROM $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(read_at)
    .execute(pool)
    .await?;
    Ok(resumed.rows_affected() > 0)
}
