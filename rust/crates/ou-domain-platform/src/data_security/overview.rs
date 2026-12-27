//! Data Security's Overview (`getOverview` of Node's `DataSecurityAPI.ts`, at `9d77202ce4e`):
//! how sensitive and how exposed the project's stores are, what is open, and how issues came and
//! went over the last thirty days of the reader's calendar.
//!
//! It counts what Data Security found and checks: not the stores OneUptime declares of itself,
//! which nothing scans or checks, so they would only count as never checked.

use super::kinds::{DECLARED_KINDS, TELEMETRY_KINDS};
use super::resolution::{is_verified_fix, resolved as resolution};
use crate::state::CallerPrincipal;
use chrono::NaiveDate;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The days the issue trend shows.
const TREND_DAYS: i32 = 30;
/// The open issues listed.
const TOP_ISSUES: i64 = 5;
/// The most rows paged through `PgService` when building a label/owner-scoped overview
/// (matching Node's `limit: 10000` in `DataSecurityAPI.getOverview`).
const MAX_SCOPED_ROWS: usize = 10_000;
const SCOPE_PAGE_SIZE: u32 = 1_000;
/// A store's sensitivities, most sensitive first.
const SENSITIVITIES: [&str; 4] = ["Restricted", "Confidential", "Internal", "Public"];
/// An issue's severities, worst first.
const SEVERITIES: [&str; 4] = ["Critical", "High", "Medium", "Low"];
/// The categories of data, in the order the Overview lists them.
const CATEGORIES: [&str; 7] = [
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Secrets and credentials",
    "Special category",
    "Business confidential",
];

/// The reader's zone, when the database knows it: one it does not is dropped, and the trend's days
/// stay UTC's.
async fn known_timezone(pool: &PgPool, asked: Option<&str>) -> String {
    const UTC: &str = "UTC";
    let Some(asked) = asked.filter(|zone| {
        !zone.is_empty()
            && zone.len() <= 64
            && zone.contains('/')
            && zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
    }) else {
        return UTC.to_string();
    };
    let known: Result<bool, sqlx::Error> =
        sqlx::query_scalar("SELECT (now() AT TIME ZONE $1) IS NOT NULL")
            .bind(asked)
            .fetch_one(pool)
            .await;
    if matches!(known, Ok(true)) {
        asked.to_string()
    } else {
        UTC.to_string()
    }
}

/// How many of each value `counted` holds, every value of `of` named.
fn by_value(of: &[&str], counted: &[(String, i64)]) -> Value {
    Value::Object(Map::from_iter(of.iter().map(|value| {
        let count = counted
            .iter()
            .find(|(counted, _)| counted == value)
            .map_or(0, |(_, count)| *count);
        ((*value).to_string(), json!(count))
    })))
}

/// Which records of a table the caller of `POST /data-security/overview` may read.
enum TableScope {
    /// The caller's grants reach every record of this table in the project.
    All,
    /// Only records whose `_id` is in this set (empty when the caller cannot read the table
    /// or no rows fall in their label/owner scope).
    Ids(Vec<Uuid>),
}

impl TableScope {
    fn as_sql_filter(&self) -> (bool, &[Uuid]) {
        match self {
            Self::All => (true, &[]),
            Self::Ids(ids) => (false, ids.as_slice()),
        }
    }
}

struct OverviewScope {
    stores: TableScope,
    issues: TableScope,
    findings: TableScope,
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

async fn collect_readable_ids(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    props: &InteractionProps,
) -> Result<Vec<Uuid>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} is not in the schema.")))?;
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    let sort = Map::from_iter([("_id".to_string(), json!("ASC"))]);
    let mut ids = Vec::new();
    let mut skip: u64 = 0;
    while ids.len() < MAX_SCOPED_ROWS {
        let found = match service
            .find_by(
                table,
                query.clone(),
                Some(&select),
                Some(&sort),
                skip,
                SCOPE_PAGE_SIZE,
                props,
                false,
            )
            .await
        {
            Ok(found) => found,
            Err(DbError::NotAuthorized(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let batch_len = found.rows.len();
        for row in &found.rows {
            if let Some(id) = row
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
            {
                ids.push(id);
            }
        }
        if batch_len < SCOPE_PAGE_SIZE as usize {
            break;
        }
        skip = skip.saturating_add(u64::from(SCOPE_PAGE_SIZE));
    }
    Ok(ids)
}

async fn resolve_overview_scope(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    principal: &CallerPrincipal,
) -> Result<OverviewScope, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(OverviewScope {
            stores: TableScope::All,
            issues: TableScope::All,
            findings: TableScope::All,
        });
    }
    let project_str = project_id.to_string();
    let stores = if principal.reads_every_record_of("DataStore") {
        TableScope::All
    } else {
        let query = Map::from_iter([
            ("projectId".to_string(), json!(project_str)),
            ("isArchived".to_string(), json!(false)),
        ]);
        TableScope::Ids(collect_readable_ids(service, "DataStore", query, props).await?)
    };
    let issues = if principal.reads_every_record_of("DataSecurityIssue") {
        TableScope::All
    } else {
        let query = Map::from_iter([("projectId".to_string(), json!(project_str))]);
        TableScope::Ids(collect_readable_ids(service, "DataSecurityIssue", query, props).await?)
    };
    let findings = if principal.reads_every_record_of("DataStoreFinding") {
        TableScope::All
    } else {
        let query = Map::from_iter([
            ("projectId".to_string(), json!(project_str)),
            ("isSuppressed".to_string(), json!(false)),
        ]);
        TableScope::Ids(collect_readable_ids(service, "DataStoreFinding", query, props).await?)
    };
    Ok(OverviewScope {
        stores,
        issues,
        findings,
    })
}

/// Everything Data Security's Overview shows, scoped to what `props`/`principal` may read.
pub async fn overview(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    timezone: Option<&str>,
    props: &InteractionProps,
    principal: &CallerPrincipal,
) -> Result<Value, DbError> {
    let scope = resolve_overview_scope(service, project_id, props, principal).await?;
    let (all_stores, store_ids) = scope.stores.as_sql_filter();
    let (all_issues, issue_ids) = scope.issues.as_sql_filter();
    let (all_findings, finding_ids) = scope.findings.as_sql_filter();
    let timezone = known_timezone(pool, timezone).await;
    let declared: Vec<String> = DECLARED_KINDS.iter().map(|kind| kind.to_string()).collect();
    let telemetry: Vec<String> = TELEMETRY_KINDS
        .iter()
        .map(|kind| kind.to_string())
        .collect();
    let stores = sqlx::query(
        r#"WITH "store" AS (
             SELECT COALESCE("sensitivityOverride", "sensitivity", 'Public') AS "sensitivity",
                    "exposure", "configurationReadAt", "contentScannedAt"
             FROM "DataStore"
             WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
               AND NOT ("kind" = ANY($2))
               AND ($3 OR "_id" = ANY($4))
           )
           SELECT COUNT(*) AS "stores",
                  COUNT(*) FILTER (WHERE "configurationReadAt" IS NOT NULL OR "contentScannedAt" IS NOT NULL) AS "evaluated",
                  COUNT(*) FILTER (WHERE "contentScannedAt" IS NOT NULL) AS "scanned",
                  COUNT(*) FILTER (WHERE "sensitivity" IN ('Restricted', 'Confidential')
                    AND "exposure" IN ('Public', 'Other accounts')) AS "exposed"
           FROM "store""#,
    )
    .bind(project_id)
    .bind(&declared)
    .bind(all_stores)
    .bind(store_ids)
    .fetch_one(pool)
    .await
    .map_err(db)?;
    let by_sensitivity: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT COALESCE("sensitivityOverride", "sensitivity", 'Public'), COUNT(*)
           FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
             AND NOT ("kind" = ANY($2))
             AND ($3 OR "_id" = ANY($4))
           GROUP BY 1"#,
    )
    .bind(project_id)
    .bind(&declared)
    .bind(all_stores)
    .bind(store_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let by_category: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "category", COUNT(*)
           FROM "DataStore" s, jsonb_array_elements_text(
             CASE WHEN jsonb_typeof(s."dataCategories") = 'array' THEN s."dataCategories" ELSE '[]' END
           ) AS "category"
           WHERE s."projectId" = $1 AND s."isArchived" = false AND s."deletedAt" IS NULL
             AND NOT (s."kind" = ANY($2))
             AND ($3 OR s."_id" = ANY($4))
           GROUP BY 1"#,
    )
    .bind(project_id)
    .bind(&declared)
    .bind(all_stores)
    .bind(store_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let open_by_severity: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "severity", COUNT(*) FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "status" = 'Open' AND "severity" IS NOT NULL
             AND "deletedAt" IS NULL
             AND ($2 OR "_id" = ANY($3))
           GROUP BY 1"#,
    )
    .bind(project_id)
    .bind(all_issues)
    .bind(issue_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let top_issues = sqlx::query(
        r#"SELECT i."_id", i."title", i."severity", i."riskScore", i."checkId", i."dataStoreId",
                  s."name" AS "storeName"
           FROM "DataSecurityIssue" i
           LEFT JOIN "DataStore" s
             ON s."_id" = i."dataStoreId" AND s."deletedAt" IS NULL
             AND ($5 OR s."_id" = ANY($6))
           WHERE i."projectId" = $1 AND i."status" = 'Open' AND i."severity" IS NOT NULL
             AND i."deletedAt" IS NULL
             AND ($3 OR i."_id" = ANY($4))
           ORDER BY COALESCE(i."riskScore", 0) DESC, i."firstDetectedAt" ASC NULLS LAST, i."_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(TOP_ISSUES)
    .bind(all_issues)
    .bind(issue_ids)
    .bind(all_stores)
    .bind(store_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?
    .iter()
    .map(|issue| {
        let text = |column: &str| {
            issue
                .try_get::<Option<String>, _>(column)
                .map(Option::unwrap_or_default)
        };
        Ok(json!({
            "issueId": issue.try_get::<Uuid, _>("_id")?.to_string(),
            "title": text("title")?,
            "severity": text("severity")?,
            "riskScore": issue.try_get::<Option<i32>, _>("riskScore")?.unwrap_or(0),
            "checkId": text("checkId")?,
            "dataStoreId": issue
                .try_get::<Option<Uuid>, _>("dataStoreId")?
                .map(|id| id.to_string())
                .unwrap_or_default(),
            "dataStoreName": text("storeName")?,
        }))
    })
    .collect::<Result<Vec<Value>, sqlx::Error>>()
    .map_err(db)?;
    // The last days of the reader's calendar, today's included, each a day of their zone: one the
    // clocks change on is one bar of 23 or 25 hours, never two bars or none.
    let trend: Vec<(NaiveDate, i64, i64, i64)> = sqlx::query_as(
        r#"WITH "day" AS (
             SELECT generate_series(
               (now() AT TIME ZONE $2)::date - ($3 - 1), (now() AT TIME ZONE $2)::date, '1 day'
             )::date AS "day"
           )
           SELECT d."day",
             (SELECT COUNT(*) FROM "DataSecurityIssue" i
              WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                AND ($4 OR i."_id" = ANY($5))
                AND (i."firstDetectedAt" AT TIME ZONE $2)::date = d."day"),
             (SELECT COUNT(*) FROM "DataSecurityIssue" i
              WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                AND ($4 OR i."_id" = ANY($5))
                AND (i."resolvedAt" AT TIME ZONE $2)::date = d."day"),
             (SELECT COUNT(*) FROM "DataSecurityIssue" i
              WHERE i."projectId" = $1 AND i."deletedAt" IS NULL AND i."status" = 'Resolved'
                AND i."resolution" = 'ContainedAtIngest'
                AND ($4 OR i."_id" = ANY($5))
                AND (i."resolvedAt" AT TIME ZONE $2)::date = d."day")
           FROM "day" d ORDER BY d."day" ASC"#,
    )
    .bind(project_id)
    .bind(&timezone)
    .bind(TREND_DAYS)
    .bind(all_issues)
    .bind(issue_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    // How the ones resolved in those days and still resolved were: fixed where they start, or only
    // contained.
    let resolved: Vec<(Option<String>, i64)> = sqlx::query_as(
        r#"SELECT "resolution", COUNT(*) FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "status" = 'Resolved'
             AND ("resolvedAt" AT TIME ZONE $2)::date > (now() AT TIME ZONE $2)::date - $3::int4
             AND ($4 OR "_id" = ANY($5))
           GROUP BY 1"#,
    )
    .bind(project_id)
    .bind(&timezone)
    .bind(TREND_DAYS)
    .bind(all_issues)
    .bind(issue_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let count_resolved = |is_counted: fn(&str) -> bool| -> i64 {
        resolved
            .iter()
            .filter(|(how, _)| is_counted(how.as_deref().unwrap_or_default()))
            .map(|(_, count)| *count)
            .sum()
    };
    let findings: (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE f."isScrubbed" IS NOT TRUE)
           FROM "DataStoreFinding" f
           INNER JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND f."isSuppressed" = false AND f."matchCount" > 0
             AND f."deletedAt" IS NULL AND s."isArchived" = false AND s."deletedAt" IS NULL
             AND s."kind" = ANY($2)
             AND ($3 OR s."_id" = ANY($4))
             AND ($5 OR f."_id" = ANY($6))"#,
    )
    .bind(project_id)
    .bind(&telemetry)
    .bind(all_stores)
    .bind(store_ids)
    .bind(all_findings)
    .bind(finding_ids)
    .fetch_one(pool)
    .await
    .map_err(db)?;
    let connections: (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE "config"->>'dataSecurity' IS DISTINCT FROM 'content')
           FROM "CloudConnection" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(db)?;
    Ok(json!({
        "storeCount": stores.try_get::<i64, _>("stores").map_err(db)?,
        "evaluatedStoreCount": stores.try_get::<i64, _>("evaluated").map_err(db)?,
        "contentScannedStoreCount": stores.try_get::<i64, _>("scanned").map_err(db)?,
        "storesBySensitivity": by_value(&SENSITIVITIES, &by_sensitivity),
        "storesByCategory": CATEGORIES
            .iter()
            .filter_map(|category| {
                let (_, count) = by_category.iter().find(|(counted, _)| counted == category)?;
                Some(json!({ "category": category, "storeCount": count }))
            })
            .collect::<Vec<_>>(),
        "exposedSensitiveStoreCount": stores.try_get::<i64, _>("exposed").map_err(db)?,
        "openIssuesBySeverity": by_value(&SEVERITIES, &open_by_severity),
        "topIssues": top_issues,
        "issueTrend": trend
            .iter()
            .map(|(day, opened, resolved, contained)| json!({
                "day": day.to_string(), "opened": opened, "resolved": resolved,
                "contained": contained
            }))
            .collect::<Vec<_>>(),
        "resolutions": {
            "fixedAtSource": count_resolved(is_fixed_at_source),
            "verifiedFixes": count_resolved(|how| is_verified_fix(Some(how))),
            "contained": count_resolved(|how| how == resolution::CONTAINED_AT_INGEST),
            "other": count_resolved(|how| {
                !is_fixed_at_source(how) && how != resolution::CONTAINED_AT_INGEST
            }),
        },
        "telemetryFindingCount": findings.0,
        "unscrubbedTelemetryFindingCount": findings.1,
        "connectionsWithoutContentAccess": connections.1,
        "hasCloudConnection": connections.0 > 0,
    }))
}

/// `isFixedAtSource`: the fault itself is gone, not only hidden.
fn is_fixed_at_source(how: &str) -> bool {
    matches!(
        how,
        resolution::FIXED_IN_CODE
            | resolution::FIXED_IN_INFRASTRUCTURE_CODE
            | resolution::FIXED_FROM_HERE
            | resolution::CHECK_PASSED
    )
}
