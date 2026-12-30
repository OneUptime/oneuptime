//! What a table's page reads beside the table itself: what its columns hold, the errors of the
//! services that write it and the dashboards built on it; the late tables an AI app reads; and
//! what the project's warehouse spends (Node's `DataTableSensitivity.ts`, `DataTableErrors.ts`,
//! `Bi/DataTableDashboards.ts`, `DataAiAppTables.ts` and `DataWarehouseSpendSummary.ts`, at
//! `9d77202ce4e`).

use crate::data_observability::asset_facts::read_data_asset_columns;
use crate::data_observability::attention::late_by_seconds;
use crate::data_observability::js::{clamp_utf16, js_trim, json_number};
use crate::data_observability::personal_data_columns::data_type_of_column_name;
use crate::data_observability::read_scope::{
    any_of, db, iso, query, readable_ids, row, table, ReadScope,
};
use crate::data_observability::stores::text_or_none;
use crate::telemetry_reads::readable_services;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most findings read for one table: a table has far fewer columns than this.
const MAX_FINDINGS_PER_TABLE: i64 = 1_000;
/// The most services whose errors are read.
const MAX_WRITERS: i64 = 10;
const MAX_EXCEPTIONS: u32 = 10;
const MAX_LOGS: i64 = 20;
const MAX_MESSAGE_LENGTH: usize = 400;
const LOG_WINDOW_IN_HOURS: i64 = 24;
/// A shorter table name is too common a word to look for in errors.
const MIN_NAME_LENGTH: usize = 4;
/// What OpenTelemetry calls ERROR and above.
const ERROR_SEVERITY_NUMBER: i64 = 17;
/// How far down a table's lineage its dashboards are looked for.
const LINEAGE_DEPTH: usize = 2;
const MAX_DOWNSTREAM_TABLES: usize = 100;
const MAX_TABLE_DASHBOARDS: i64 = 50;
/// The most uses of tables by AI apps read, and late ones listed.
const MAX_USAGES_READ: i64 = 500;
const MAX_AI_APP_TABLES: usize = 20;
const MAX_JOBS_READ: i64 = 10_000;
const MAX_SPEND_TABLES: usize = 20;
/// The tables with a cost read at once, for a reader who may not read every one.
const SPEND_TABLES_PER_READ: i64 = 1_000;
const MAX_SPEND_TEAMS: usize = 10;
/// The days without a read after which a table is unused.
const UNUSED_AFTER_DAYS: i64 = 90;

/// `LIKE`'s pattern of a text that holds `text` as it is.
fn holding(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

// ---- What the columns hold --------------------------------------------------

fn sensitivity_rank(sensitivity: Option<&str>) -> i32 {
    match sensitivity {
        Some("Public") => 0,
        Some("Internal") => 1,
        Some("Confidential") => 2,
        Some("Restricted") => 3,
        _ => -1,
    }
}

/// What a scan found in a column.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ColumnFinding {
    location: String,
    data_type_id: String,
    data_type_name: Option<String>,
    sensitivity: Option<String>,
}

/// The column a finding's location names in this table, in lower case (`getFindingColumn`): a
/// scan of a database names it `schema.table.column`, or `table.column`, and a field within it
/// after another dot.
fn finding_column(location: &str, schema: Option<&str>, table: &str) -> Option<String> {
    let location = location.to_lowercase();
    let prefixes = [
        schema
            .filter(|schema| !schema.is_empty())
            .map(|schema| format!("{schema}.{table}.")),
        Some(format!("{table}.")),
    ];
    prefixes
        .into_iter()
        .flatten()
        .find_map(|prefix| {
            location
                .strip_prefix(&prefix.to_lowercase())
                .map(|rest| rest.split('.').next().unwrap_or_default().to_string())
        })
        .filter(|column| !column.is_empty())
}

/// What each column holds (`readColumnSensitivities`): as Data Security's scans found it, the most
/// sensitive first, else as the column's name says.
fn column_sensitivities(
    schema: Option<&str>,
    table: &str,
    columns: &[String],
    findings: &[ColumnFinding],
) -> Vec<Value> {
    let mut from_scans: HashMap<String, &ColumnFinding> = HashMap::new();
    for finding in findings {
        let Some(column) = finding_column(&finding.location, schema, table) else {
            continue;
        };
        let rank = |finding: &ColumnFinding| sensitivity_rank(finding.sensitivity.as_deref());
        let is_worse = from_scans
            .get(&column)
            .is_none_or(|known| rank(finding) > rank(known));
        if is_worse {
            from_scans.insert(column, finding);
        }
    }
    columns
        .iter()
        .filter_map(|column| {
            if let Some(found) = from_scans.get(&column.to_lowercase()) {
                let name = text_or_none(found.data_type_name.as_deref());
                return Some(json!({
                    "column": column,
                    "dataTypeId": found.data_type_id,
                    "dataTypeName": name.unwrap_or(&found.data_type_id),
                    "sensitivity": found
                        .sensitivity
                        .as_deref()
                        .filter(|sensitivity| sensitivity_rank(Some(sensitivity)) >= 0),
                    "isFromName": false,
                }));
            }
            let hinted = data_type_of_column_name(column)?;
            Some(json!({
                "column": column,
                "dataTypeId": hinted.id,
                "dataTypeName": hinted.name,
                "sensitivity": hinted.sensitivity,
                "isFromName": true,
            }))
        })
        .collect()
}

/// What the columns of a table hold, for its page (`DataTableSensitivity.read`): the findings of
/// Data Security's scans that count, read as OneUptime - a type and how sensitive it is, never a
/// value - and for a column no scan has read, what its name says.
pub async fn table_sensitivity(
    pool: &PgPool,
    project_id: Uuid,
    asset_id: Uuid,
) -> Result<Vec<Value>, sqlx::Error> {
    let asset = sqlx::query(
        r#"SELECT "name", "schemaName", "dataStoreId", "columns" FROM "DataAsset"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(asset) = asset else {
        return Ok(Vec::new());
    };
    let name: String = asset.try_get("name")?;
    let schema: Option<String> = asset.try_get("schemaName")?;
    let store: Uuid = asset.try_get("dataStoreId")?;
    if name.is_empty() {
        return Ok(Vec::new());
    }
    let findings = sqlx::query(
        r#"SELECT "location", "dataTypeId", "dataTypeName", "sensitivity" FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL
             AND "location" ILIKE $3 AND "isSuppressed" IS NOT TRUE
             AND ("isConfirmed" IS TRUE OR ("isAiSuggested" IS NOT TRUE AND "matchCount" > 0))
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(store)
    .bind(holding(&format!("{name}.")))
    .bind(MAX_FINDINGS_PER_TABLE)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        Ok(ColumnFinding {
            location: row
                .try_get::<Option<String>, _>("location")?
                .unwrap_or_default(),
            data_type_id: row
                .try_get::<Option<String>, _>("dataTypeId")?
                .unwrap_or_default(),
            data_type_name: row.try_get("dataTypeName")?,
            sensitivity: row.try_get("sensitivity")?,
        })
    })
    .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let columns: Option<Value> = asset.try_get("columns")?;
    let columns: Vec<String> = read_data_asset_columns(columns.as_ref())
        .into_iter()
        .map(|column| column.name)
        .collect();
    Ok(column_sensitivities(
        schema.as_deref(),
        &name,
        &columns,
        &findings,
    ))
}

// ---- The writers' errors ----------------------------------------------------

/// The errors of the last day, in the logs of the services that write a table, that name it
/// (`buildTableErrorLogsStatement`).
fn error_logs_statement(
    database: &str,
    project_id: Uuid,
    services: &[Uuid],
    table: &str,
    since: DateTime<Utc>,
) -> Statement {
    let mut statement =
        Statement::from_sql("SELECT time, severityText, body, primaryEntityId FROM ");
    statement.push_identifier(database);
    statement.push_sql(".LogItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND severityNumber >= ");
    statement.push_param(ChParamType::Int64, ERROR_SEVERITY_NUMBER.to_string());
    statement.push_sql(" AND positionCaseInsensitive(body, ");
    statement.push_param(ChParamType::String, table.to_string());
    statement.push_sql(") > 0 AND (");
    for (index, service) in services.iter().enumerate() {
        if index > 0 {
            statement.push_sql(" OR ");
        }
        statement.push_sql("primaryEntityId = ");
        statement.push_param(ChParamType::String, service.to_string());
    }
    statement.push_sql(") ORDER BY time DESC LIMIT ");
    statement.push_param(ChParamType::Int64, MAX_LOGS.to_string());
    statement
}

/// The open exceptions and the last day's error logs, of the services that write a table, that
/// name it (`DataTableErrors.read`): those of the services whose telemetry the caller may read,
/// with how many services are left out as they may not.
pub async fn table_errors(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    (project_id, asset_id): (Uuid, Uuid),
    reader: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "DataAsset"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let name = name.unwrap_or_default();
    let writers: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "serviceId", "serviceName" FROM "DataAssetUsage"
           WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "accessKind" = 'Write'
             AND "deletedAt" IS NULL
           ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(asset_id)
    .bind(MAX_WRITERS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let service_names: BTreeMap<Uuid, String> = writers.into_iter().collect();
    let services: Vec<Uuid> = service_names.keys().copied().collect();
    let name_of = |id: Uuid| service_names.get(&id).cloned().unwrap_or_default();
    let named: Vec<&String> = service_names.values().collect();
    if services.is_empty() || name.encode_utf16().count() < MIN_NAME_LENGTH {
        return Ok(json!({
            "services": named, "servicesLeftOut": 0, "exceptions": [], "logs": [],
        }));
    }
    let (of_exceptions, of_logs) = tokio::try_join!(
        readable_services(pool, reader, "ExceptionItemV3", &services),
        readable_services(pool, reader, "LogItemV3", &services),
    )?;
    let left_out = services
        .iter()
        .filter(|id| !of_exceptions.contains(id) || !of_logs.contains(id))
        .count();
    let exceptions: Vec<Value> = exceptions_naming(
        service,
        project_id,
        &services_kept(&services, &of_exceptions),
        &name,
        reader,
    )
    .await?
    .iter()
    .map(|exception| {
        let text = |column: &str| row::text(exception, column).unwrap_or_default();
        json!({
            "id": text("_id"),
            "type": text("exceptionType"),
            "message": clamp_utf16(text("message"), MAX_MESSAGE_LENGTH),
            "serviceName": row::id(exception, "primaryEntityId").map(name_of).unwrap_or_default(),
            "count": row::int(exception, "occuranceCount").unwrap_or(0),
            "lastSeenAt": row::time(exception, "lastSeenAt").map(iso),
        })
    })
    .collect();
    let services = services_kept(&services, &of_logs);
    if services.is_empty() {
        return Ok(json!({
            "services": named, "servicesLeftOut": left_out, "exceptions": exceptions, "logs": [],
        }));
    }
    let Some(clickhouse) = clickhouse else {
        return Err(DbError::Database(
            "ClickHouse is not connected.".to_string(),
        ));
    };
    let statement = error_logs_statement(
        clickhouse.database(),
        project_id,
        &services,
        &name,
        now - Duration::hours(LOG_WINDOW_IN_HOURS),
    );
    let logs: Vec<Value> = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::interactive())
        .await
        .map_err(|error| DbError::Database(error.to_string()))?
        .iter()
        .filter_map(|log| {
            let text = |column: &str| log.get(column).and_then(Value::as_str).unwrap_or_default();
            let at = ou_db_ch::parse_datetime_value(log.get("time")?).ok()?;
            let service = Uuid::parse_str(text("primaryEntityId")).ok();
            Some(json!({
                "time": iso(at),
                "severity": text("severityText"),
                "body": clamp_utf16(text("body"), MAX_MESSAGE_LENGTH),
                "serviceName": service.map(name_of).unwrap_or_default(),
            }))
        })
        .collect();
    Ok(json!({
        "services": named, "servicesLeftOut": left_out, "exceptions": exceptions, "logs": logs,
    }))
}

/// Of `services`, the ones in `kept`, in their order.
fn services_kept(services: &[Uuid], kept: &HashSet<Uuid>) -> Vec<Uuid> {
    let kept = services.iter().filter(|id| kept.contains(id));
    kept.copied().collect()
}

/// The open exceptions of these services whose message holds `name`, the latest first, of those
/// the reader may read.
async fn exceptions_naming(
    service: &PgService,
    project_id: Uuid,
    services: &[Uuid],
    name: &str,
    reader: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    if services.is_empty() {
        return Ok(Vec::new());
    }
    let select: Map<String, Value> = [
        "_id",
        "exceptionType",
        "message",
        "occuranceCount",
        "lastSeenAt",
        "primaryEntityId",
    ]
    .into_iter()
    .map(|column| (column.to_string(), json!(true)))
    .collect();
    let found = service
        .find_by(
            table("TelemetryException")?,
            query([
                ("projectId", json!(project_id.to_string())),
                ("primaryEntityId", any_of(services.iter().copied())),
                ("message", json!({ "_type": "Search", "value": name })),
                ("isResolved", json!(false)),
                ("isArchived", json!(false)),
                (
                    "mergedIntoTelemetryExceptionId",
                    json!({ "_type": "IsNull" }),
                ),
            ]),
            Some(&select),
            Some(&query([("lastSeenAt", json!("DESC"))])),
            0,
            MAX_EXCEPTIONS,
            reader,
            false,
        )
        .await?;
    Ok(found.rows)
}

// ---- The dashboards built on it ---------------------------------------------

/// A failed refresh's error, of the last refresh a dashboard keeps.
fn last_refresh_error(history: Option<&Value>) -> Option<String> {
    let last = history?.get("last")?;
    let is_known = matches!(
        last.get("status").and_then(Value::as_str),
        Some("Completed" | "Failed" | "Cancelled" | "Disabled" | "In Progress" | "Unknown")
    );
    last.get("error")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|error| is_known && !error.is_empty())
        .map(|error| clamp_utf16(error, 500).into_owned())
}

/// The dashboards that read a table, or a table built from it within two steps
/// (`DataTableDashboards.find`): reached only through the tables the reader may read.
pub async fn table_dashboards(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    asset_id: Uuid,
) -> Result<Vec<Value>, DbError> {
    dashboards_of(pool, scope.project_id, asset_id, Some((service, scope))).await
}

/// The same dashboards, read as OneUptime (`DataTableDashboards.find` with no reader): for a
/// production review, whose reader is decided where the review is read.
pub async fn table_dashboards_as_oneuptime(
    pool: &PgPool,
    project_id: Uuid,
    asset_id: Uuid,
) -> Result<Vec<Value>, DbError> {
    dashboards_of(pool, project_id, asset_id, None).await
}

async fn dashboards_of(
    pool: &PgPool,
    project_id: Uuid,
    asset_id: Uuid,
    reader: Option<(&PgService, &ReadScope<'_>)>,
) -> Result<Vec<Value>, DbError> {
    // Each table down the lineage, with the nearest name it was reached by.
    let mut via: HashMap<Uuid, Option<String>> = HashMap::from([(asset_id, None)]);
    let mut frontier = vec![asset_id];
    for _ in 0..LINEAGE_DEPTH {
        if frontier.is_empty() {
            break;
        }
        let edges: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT l."downstreamDataAssetId", a."assetKey", a."name"
               FROM "DataAssetLineage" l
               LEFT JOIN "DataAsset" a ON a."_id" = l."downstreamDataAssetId" AND a."deletedAt" IS NULL
               WHERE l."projectId" = $1 AND l."upstreamDataAssetId" = ANY($2)
                 AND l."downstreamDataAssetId" IS NOT NULL AND l."deletedAt" IS NULL
               ORDER BY l."lastSeenAt" DESC, l."_id" ASC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&frontier)
        .bind(MAX_DOWNSTREAM_TABLES as i64)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        let reached: Vec<Uuid> = edges
            .iter()
            .map(|(id, ..)| *id)
            .filter(|id| !via.contains_key(id))
            .collect();
        // Of the tables reached, the ones the reader may read: the walk goes on through those
        // alone.
        let readable = match reader {
            Some((service, scope)) if !scope.is_whole_project() => {
                Some(scope.readable_tables(service, &reached).await?)
            }
            _ => None,
        };
        let mut next = Vec::new();
        for (id, key, name) in edges {
            let is_left_out = via.contains_key(&id)
                || via.len() >= MAX_DOWNSTREAM_TABLES
                || readable
                    .as_ref()
                    .is_some_and(|readable| !readable.contains(&id));
            if is_left_out {
                continue;
            }
            let table = text_or_none(key.as_deref())
                .or(text_or_none(name.as_deref()))
                .map_or_else(|| id.to_string(), str::to_string);
            via.insert(id, Some(table));
            next.push(id);
        }
        frontier = next;
    }
    let tables: Vec<Uuid> = via.keys().copied().collect();
    let dashboards = sqlx::query(
        r#"SELECT d."_id", d."name", d."url", d."tool", d."folder", d."owner", d."viewCount",
                  d."viewerCount", d."lastViewedAt", d."lastRefreshStatus", d."lastRefreshAt",
                  d."refreshHistory", ARRAY(
                    SELECT r."dataAssetId" FROM "DataDashboardDataAsset" r
                    WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($2)
                  ) AS "reads"
           FROM "DataDashboard" d
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND EXISTS (
             SELECT 1 FROM "DataDashboardDataAsset" r
             WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($2)
           )
           ORDER BY d."name" ASC, d."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&tables)
    .bind(MAX_TABLE_DASHBOARDS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    dashboards
        .iter()
        .map(|dashboard| {
            let text = |column: &str| dashboard.try_get::<Option<String>, _>(column);
            let reads: Vec<Uuid> = dashboard.try_get("reads")?;
            // Reading the table itself wins over reading one built from it.
            let nearest = if reads.contains(&asset_id) {
                None
            } else {
                reads.iter().find_map(|id| {
                    via.get(id)
                        .and_then(Option::as_ref)
                        .map(|table| json!({ "dataAssetId": id.to_string(), "table": table }))
                })
            };
            let history: Option<Value> = dashboard.try_get("refreshHistory")?;
            Ok(json!({
                "dataDashboardId": dashboard.try_get::<Uuid, _>("_id")?.to_string(),
                "name": text("name")?.unwrap_or_default(),
                "url": text_or_none(text("url")?.as_deref()),
                "tool": text("tool")?.unwrap_or_default(),
                "folder": text_or_none(text("folder")?.as_deref()),
                "owner": text_or_none(text("owner")?.as_deref()),
                "via": nearest,
                "viewCount": dashboard.try_get::<Option<i32>, _>("viewCount")?,
                "viewerCount": dashboard.try_get::<Option<i32>, _>("viewerCount")?,
                "lastViewedAt": dashboard
                    .try_get::<Option<DateTime<Utc>>, _>("lastViewedAt")?
                    .map(iso),
                "lastRefreshStatus": text_or_none(text("lastRefreshStatus")?.as_deref()),
                "lastRefreshAt": dashboard
                    .try_get::<Option<DateTime<Utc>>, _>("lastRefreshAt")?
                    .map(iso),
                "lastRefreshError": last_refresh_error(history.as_ref()),
            }))
        })
        .collect::<Result<Vec<Value>, sqlx::Error>>()
        .map_err(db)
}

// ---- AI apps ----------------------------------------------------------------

/// The late tables an AI app reads (`DataAiAppTables.readLate`), of those the reader may read: its
/// answers are as old as they are.
pub async fn late_tables_of_ai_apps(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<Value>, DbError> {
    let usages = sqlx::query(
        r#"SELECT u."serviceName", a."_id", a."name", a."schemaName", a."assetKind",
                  a."lastChangedAt", a."updateIntervalInSeconds"
           FROM "DataAssetUsage" u
           INNER JOIN "DataAsset" a ON a."_id" = u."dataAssetId" AND a."deletedAt" IS NULL
           WHERE u."projectId" = $1 AND u."isAiApp" = true AND u."accessKind" = 'Read'
             AND u."deletedAt" IS NULL AND a."isDropped" = false
             AND a."lastCollectedAt" IS NOT NULL
           ORDER BY u."createdAt" DESC, u."_id" ASC
           LIMIT $2"#,
    )
    .bind(scope.project_id)
    .bind(MAX_USAGES_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut late: Vec<(Uuid, Value)> = Vec::new();
    for usage in &usages {
        let text = |column: &str| usage.try_get::<Option<String>, _>(column).map_err(db);
        let changed_at: Option<DateTime<Utc>> = usage.try_get("lastChangedAt").map_err(db)?;
        let interval: Option<i32> = usage.try_get("updateIntervalInSeconds").map_err(db)?;
        let kind = text("assetKind")?;
        if late_by_seconds(kind.as_deref(), changed_at, interval.map(i64::from), now).is_none() {
            continue;
        }
        let id: Uuid = usage.try_get("_id").map_err(db)?;
        let name = text("name")?.unwrap_or_default();
        let table = match text("schemaName")?.filter(|schema| !schema.is_empty()) {
            Some(schema) => format!("{schema}.{name}"),
            None => name,
        };
        late.push((
            id,
            json!({
                "dataAssetId": id.to_string(),
                "table": table,
                "serviceName": text("serviceName")?.unwrap_or_default(),
                "lastChangedAt": changed_at.map(iso),
            }),
        ));
        if late.len() >= MAX_AI_APP_TABLES {
            break;
        }
    }
    if !scope.is_whole_project() {
        let ids: Vec<Uuid> = late.iter().map(|(id, _)| *id).collect();
        let readable = scope.readable_tables(service, &ids).await?;
        late.retain(|(id, _)| readable.contains(id));
    }
    Ok(late.into_iter().map(|(_, table)| table).collect())
}

// ---- What the warehouse spends ----------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
struct Spend {
    credits: f64,
    bytes_billed: f64,
    job_count: usize,
}

impl Spend {
    fn add(&mut self, credits: f64, bytes_billed: f64) {
        self.credits += credits;
        self.bytes_billed += bytes_billed;
        self.job_count += 1;
    }
}

fn most_spent_first(a: (f64, f64), b: (f64, f64)) -> std::cmp::Ordering {
    b.0.total_cmp(&a.0).then_with(|| b.1.total_cmp(&a.1))
}

/// What the project's warehouse jobs spend, by team, the tables that cost most to write, and what
/// is spent writing tables nobody reads (`DataWarehouseSpendSummary.read`). With a `reader`, the
/// tables are the ones they may read.
pub async fn spend_summary(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    reader: Option<&InteractionProps>,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let mut summary = spend_of_jobs(pool, project_id).await.map_err(db)?;
    let tables = dearest_tables(service, pool, project_id, reader, now).await?;
    summary.insert("topTables".to_string(), json!(tables));
    Ok(Value::Object(summary))
}

/// What the project's warehouse jobs spend: in all, by team, and writing tables nobody reads.
async fn spend_of_jobs(pool: &PgPool, project_id: Uuid) -> Result<Map<String, Value>, sqlx::Error> {
    let jobs = sqlx::query(
        r#"SELECT "team", "userName", "credits"::float8 AS "credits",
                  "bytesBilled"::float8 AS "bytesBilled", "failedRunCount", "writesOnlyUnusedTables"
           FROM "DataWarehouseJob"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_JOBS_READ)
    .fetch_all(pool)
    .await?;
    let mut total = Spend::default();
    let mut unused = Spend::default();
    let mut failing = 0usize;
    let mut teams: Vec<(String, Spend)> = Vec::new();
    for job in &jobs {
        let text = |column: &str| {
            job.try_get::<Option<String>, _>(column)
                .map(|text| text.filter(|text| !text.is_empty()))
        };
        let amount = |column: &str| {
            job.try_get::<Option<f64>, _>(column)
                .map(|amount| amount.filter(|amount| amount.is_finite()).unwrap_or(0.0))
        };
        let (credits, bytes_billed) = (amount("credits")?, amount("bytesBilled")?);
        total.add(credits, bytes_billed);
        if job
            .try_get::<Option<i32>, _>("failedRunCount")?
            .unwrap_or(0)
            > 0
        {
            failing += 1;
        }
        if job.try_get::<Option<bool>, _>("writesOnlyUnusedTables")? == Some(true) {
            unused.add(credits, bytes_billed);
        }
        let team = text("team")?
            .or(text("userName")?)
            .unwrap_or_else(|| "Unassigned".to_string());
        match teams.iter_mut().find(|(name, _)| *name == team) {
            Some((_, spend)) => spend.add(credits, bytes_billed),
            None => {
                let mut spend = Spend::default();
                spend.add(credits, bytes_billed);
                teams.push((team, spend));
            }
        }
    }
    teams.sort_by(|(_, a), (_, b)| {
        most_spent_first((a.credits, a.bytes_billed), (b.credits, b.bytes_billed))
    });
    teams.truncate(MAX_SPEND_TEAMS);
    let by_team: Vec<Value> = teams
        .iter()
        .map(|(team, spend)| {
            json!({
                "team": team,
                "credits": json_number(spend.credits),
                "bytesBilled": json_number(spend.bytes_billed),
                "jobCount": spend.job_count,
            })
        })
        .collect();
    Ok(query([
        ("credits", json!(json_number(total.credits))),
        ("bytesBilled", json!(json_number(total.bytes_billed))),
        ("jobCount", json!(total.job_count)),
        ("failingJobCount", json!(failing)),
        ("unusedJobCount", json!(unused.job_count)),
        ("unusedCredits", json!(json_number(unused.credits))),
        ("unusedBytesBilled", json!(json_number(unused.bytes_billed))),
        ("byTeam", json!(by_team)),
    ]))
}

/// The tables that cost most to write, the dearest first, of those the `reader` may read when
/// there is one.
async fn dearest_tables(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    reader: Option<&InteractionProps>,
    now: DateTime<Utc>,
) -> Result<Vec<Value>, DbError> {
    let cutoff = now - Duration::days(UNUSED_AFTER_DAYS);
    let page = match reader {
        Some(_) => SPEND_TABLES_PER_READ,
        None => MAX_SPEND_TABLES as i64,
    };
    let mut dearest = Vec::new();
    let mut offset: i64 = 0;
    loop {
        let tables = sqlx::query(
            r#"SELECT "_id", "assetKey", "name", "dataStoreName", "writeCredits"::float8 AS "credits",
                      "writeBytesBilled"::float8 AS "bytesBilled", "unreadSince" <= $2 AS "isUnused"
               FROM "DataAsset"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("writeCredits" IS NOT NULL OR "writeBytesBilled" IS NOT NULL)
               ORDER BY COALESCE("writeCredits", 0) DESC, COALESCE("writeBytesBilled", 0) DESC,
                        "_id" ASC
               LIMIT $3 OFFSET $4"#,
        )
        .bind(project_id)
        .bind(cutoff)
        .bind(page)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        offset += page;
        let ids = tables
            .iter()
            .map(|table| table.try_get("_id"))
            .collect::<Result<Vec<Uuid>, _>>()
            .map_err(db)?;
        let readable = match reader {
            Some(reader) => {
                Some(readable_ids(service, "DataAsset", project_id, &ids, reader).await?)
            }
            None => None,
        };
        for (id, table) in ids.iter().zip(&tables) {
            let is_readable = readable.as_ref().is_none_or(|ids| ids.contains(id));
            if is_readable && dearest.len() < MAX_SPEND_TABLES {
                dearest.push(dear_table(*id, table).map_err(db)?);
            }
        }
        if dearest.len() >= MAX_SPEND_TABLES || (tables.len() as i64) < page {
            break;
        }
    }
    Ok(dearest)
}

fn dear_table(id: Uuid, table: &sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let text = |column: &str| table.try_get::<Option<String>, _>(column);
    let amount = |column: &str| {
        table
            .try_get::<Option<f64>, _>(column)
            .map(|amount| amount.map(json_number))
    };
    let key = text("assetKey")?.filter(|key| !key.is_empty());
    Ok(json!({
        "dataAssetId": id.to_string(),
        "table": key.or(text("name")?).unwrap_or_default(),
        "database": text("dataStoreName")?.unwrap_or_default(),
        "credits": amount("credits")?,
        "bytesBilled": amount("bytesBilled")?,
        "isUnused": table.try_get::<Option<bool>, _>("isUnused")?.unwrap_or(false),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_holds_what_a_scan_found_else_what_its_name_says() {
        let finding = |location: &str, id: &str, sensitivity: &str| ColumnFinding {
            location: location.to_string(),
            data_type_id: id.to_string(),
            data_type_name: None,
            sensitivity: Some(sensitivity.to_string()),
        };
        let columns: Vec<String> = ["id", "Contact", "email", "notes"]
            .iter()
            .map(|column| (*column).to_string())
            .collect();
        let told = column_sensitivities(
            Some("public"),
            "orders",
            &columns,
            &[
                finding("Public.Orders.contact", "phone-number", "Confidential"),
                finding("orders.contact.value", "credit-card-number", "Restricted"),
                finding("public.old_orders.notes", "us-ssn", "Restricted"),
            ],
        );
        assert_eq!(
            told,
            vec![
                json!({ "column": "Contact", "dataTypeId": "credit-card-number",
                        "dataTypeName": "credit-card-number", "sensitivity": "Restricted",
                        "isFromName": false }),
                json!({ "column": "email", "dataTypeId": "email-address",
                        "dataTypeName": "Email address", "sensitivity": "Confidential",
                        "isFromName": true }),
            ]
        );
    }

    #[test]
    fn a_name_is_looked_for_as_it_is() {
        assert_eq!(holding("user_100%."), "%user\\_100\\%.%");
    }

    #[test]
    fn the_last_refreshs_error_is_the_tools_own() {
        let history = json!({ "last": { "status": "Failed", "error": " Login failed " } });
        assert_eq!(
            last_refresh_error(Some(&history)).as_deref(),
            Some("Login failed")
        );
        assert_eq!(
            last_refresh_error(Some(&json!({ "last": { "error": "x" } }))),
            None
        );
        assert_eq!(last_refresh_error(None), None);
    }

    #[test]
    fn the_writers_error_logs_are_read_of_one_project() {
        let statement = error_logs_statement(
            "oneuptime",
            Uuid::nil(),
            &[Uuid::nil(), Uuid::from_u128(1)],
            "orders",
            DateTime::default(),
        );
        let sql = &statement.sql;
        assert!(sql.contains("WHERE projectId = "), "{sql}");
        assert!(sql.contains("primaryEntityId = "), "{sql}");
        assert!(sql.contains(" OR "), "{sql}");
        assert!(!sql.contains("orders"), "{sql}");
    }
}
