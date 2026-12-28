//! What Data Security's schedules have to do (the project lists of Node's
//! `Server/Utils/DataSecurity/DataSecurityRunner.ts` at `9d77202ce4e`).
//!
//! The crons only decide what is due, every project of it, a page at a time; each piece of work
//! is its own queue job ([`super::jobs`]).

use super::entity_criticality::AS_DATA_SECURITY_LEFT_IT;
use super::kinds::{source, DATA_STORE_KINDS, SWEEP_STORE_SOURCES, TELEMETRY_KINDS};
use sqlx::PgPool;
use uuid::Uuid;

/// The most projects one statement of a schedule's list returns
/// (`DISCOVERY_PROJECTS_PAGE_SIZE`).
const PROJECTS_PAGE_SIZE: i64 = 1000;

/// `buildDiscoveryProjectsStatement`: the projects discovery has something to do for, after
/// `$1`, in id order - one with a store source, one with a store a sweep keeps still listed, or
/// one whose Security Events reads something or whose devices report network flows, so the
/// stores OneUptime keeps for its security are declared.
const DISCOVERY_PROJECTS: &str = r#"SELECT p."_id"
FROM "Project" p
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1
  AND (
    EXISTS (SELECT 1 FROM "CloudConnection" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "DatabaseServer" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "SecurityEventConnection" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "SecurityLogSource" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "SecurityTelemetrySource" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "DetectionRule" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL)
    OR EXISTS (
      SELECT 1 FROM "InventoryItem"
      WHERE "projectId" = p."_id" AND "deletedAt" IS NULL
        AND "entityType" = 'database' AND "isArchived" = false
    )
    OR EXISTS (
      SELECT 1 FROM "DataStore"
      WHERE "projectId" = p."_id" AND "deletedAt" IS NULL
        AND "kind" = ANY($3) AND "isArchived" = false AND "discoveredFrom" = ANY($4)
    )
    OR EXISTS (
      SELECT 1 FROM "CloudResource"
      WHERE "projectId" = p."_id" AND "deletedAt" IS NULL
        AND "isArchived" = false AND "cloudResourceType" = ANY($5)
    )
  )
ORDER BY p."_id" ASC
LIMIT $2"#;

/// `buildEvaluationProjectsStatement`: the projects with a store to evaluate, or with an entry
/// of Data Security's own on Entity Criticality that outlived its store, and checks not switched
/// off.
fn evaluation_projects_statement() -> String {
    format!(
        r#"SELECT p."_id"
FROM "Project" p
LEFT JOIN "DataSecuritySetting" s
  ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1
  AND COALESCE(s."isConfigurationScanEnabled", true) = true
  AND (
    EXISTS (
      SELECT 1 FROM "DataStore"
      WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "isArchived" = false
    )
    OR EXISTS (
      SELECT 1 FROM "SecurityEntityCriticality"
      WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND {AS_DATA_SECURITY_LEFT_IT}
    )
  )
ORDER BY p."_id" ASC
LIMIT $2"#
    )
}

/// `listDiscoveryProjectIds`: every project the quarter-hourly discovery is queued for - never
/// one that only sends telemetry, whose stores the telemetry scan makes.
pub async fn discovery_projects(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    let kinds: Vec<&str> = DATA_STORE_KINDS
        .iter()
        .map(|info| info.kind)
        .filter(|kind| !TELEMETRY_KINDS.contains(kind))
        .collect();
    let sources: Vec<&str> = SWEEP_STORE_SOURCES
        .into_iter()
        .chain([source::ONEUPTIME])
        .collect();
    let types: Vec<&str> = DATA_STORE_KINDS
        .iter()
        .filter_map(|info| info.cloud_resource_type)
        .collect();
    let mut projects = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(DISCOVERY_PROJECTS)
            .bind(after)
            .bind(PROJECTS_PAGE_SIZE)
            .bind(&kinds)
            .bind(&sources)
            .bind(&types)
            .fetch_all(pool)
            .await?;
        if !is_full(&page, &mut projects, &mut after) {
            return Ok(projects);
        }
    }
}

/// `listEvaluationProjectIds`: every project the daily evaluation is queued for.
pub async fn evaluation_projects(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    let statement = evaluation_projects_statement();
    let mut projects = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(after)
            .bind(PROJECTS_PAGE_SIZE)
            .fetch_all(pool)
            .await?;
        if !is_full(&page, &mut projects, &mut after) {
            return Ok(projects);
        }
    }
}

/// Takes a page in, and says whether another may follow: a short page is the last.
fn is_full(page: &[Uuid], projects: &mut Vec<Uuid>, after: &mut Uuid) -> bool {
    projects.extend(page);
    if let Some(last) = page.last() {
        *after = *last;
    }
    i64::try_from(page.len()).unwrap_or(0) >= PROJECTS_PAGE_SIZE
}
