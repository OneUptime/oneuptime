//! The databases and buckets Data Observability reads, as its pages list them, and the ones it
//! could (the store lists of Node's `DataObservabilityAPI.ts` and `DataSourceSuggestions.ts`, at
//! `9d77202ce4e`).
//!
//! A store is Data Security's record, read here as OneUptime: what is handed back is a name, a
//! kind, who reads it and how the last collection went, never its findings or its connection
//! string. A caller whose reads are narrowed sees the stores they reach
//! ([`DatabaseReach`]), in each of these lists.

use crate::data_observability::attention::needs_someone::late_tables;
use crate::data_observability::collection::{BIGQUERY_DATASET_KIND, OBJECT_STORE_KINDS};
use crate::data_observability::database_agent_state::{
    agent_state_for_store, read_agents_by_server,
};
use crate::data_observability::read_scope::{
    any_of, db, iso, page_asked_for, query, table, DatabaseReach, ReadScope,
};
use crate::data_observability::skipped_tables::skipped_tables_for_page;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::{DbError, PgService};
use ou_model_hooks::data_alert_cause::DataAlertScope;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::HashMap;
use uuid::Uuid;

/// The most stores of each list read, databases and buckets together. Its query picks the ones the
/// list is of, so that no others count: few projects have a tenth of that.
const MAX_STORES: i64 = 10_000;
/// The most buckets one page of Storage Paths holds, and how many it holds when not asked.
const MAX_BUCKETS: usize = 500;
/// The most databases suggested at once.
const MAX_SUGGESTIONS: usize = 50;
/// The attribute a whole database's alert is scoped by.
const DATA_STORE_ID_ATTRIBUTE: &str = "oneuptime.data.store.id";

/// Who reads a database for Data Observability (`DataObservabilityCollector`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Collector {
    /// OneUptime's workers, with the connection string saved on the store.
    OneUptime,
    /// A probe in the customer's network, with the connection string in its environment.
    Probe,
    /// A Database Agent that already reaches the database, with its own logins.
    DatabaseAgent,
}

impl Collector {
    /// The collector on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneUptime => "OneUptime",
            Self::Probe => "Probe",
            Self::DatabaseAgent => "DatabaseAgent",
        }
    }

    /// `getDataObservabilityCollector`: a Database Agent when one is chosen, else the probe the
    /// store names, else OneUptime's workers.
    pub const fn of(database_server_id: Option<Uuid>, scan_probe_id: Option<Uuid>) -> Self {
        if database_server_id.is_some() {
            Self::DatabaseAgent
        } else if scan_probe_id.is_some() {
            Self::Probe
        } else {
            Self::OneUptime
        }
    }
}

/// How a store is reached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WayIn {
    /// Its kind.
    pub kind: String,
    /// Whether a connection string is saved on it.
    pub has_connection_string: bool,
    /// The probe that reads it.
    pub scan_probe_id: Option<Uuid>,
    /// The database server whose Database Agent reads it.
    pub database_server_id: Option<Uuid>,
}

impl WayIn {
    /// The columns [`Self::from_row`] reads, of the `DataStore` named `s`.
    const COLUMNS: &'static str = r#"s."kind", COALESCE(s."connectionString", '') <> '' AS "hasConnectionString",
        s."scanProbeId", s."tableHealthDatabaseServerId""#;

    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            kind: row
                .try_get::<Option<String>, _>("kind")?
                .unwrap_or_default(),
            has_connection_string: row.try_get("hasConnectionString")?,
            scan_probe_id: row.try_get("scanProbeId")?,
            database_server_id: row.try_get("tableHealthDatabaseServerId")?,
        })
    }

    /// Whether anything reads the `DataStore` named `s` (`isStoreConnected`): with a connection
    /// string, through a probe or a Database Agent, or through the cloud connection that found it -
    /// a BigQuery dataset's tables, a bucket's watched paths. A query asks it, so that the stores
    /// it leaves out take no place in a list.
    fn is_connected() -> String {
        let buckets = OBJECT_STORE_KINDS
            .map(|kind| format!("'{kind}'"))
            .join(", ");
        format!(
            r#"(COALESCE(s."connectionString", '') <> '' OR s."scanProbeId" IS NOT NULL
                OR s."tableHealthDatabaseServerId" IS NOT NULL
                OR (s."cloudConnectionId" IS NOT NULL AND (s."kind" = '{BIGQUERY_DATASET_KIND}'
                    OR (s."kind" IN ({buckets}) AND COALESCE(s."watchedPaths", '') <> ''))))"#
        )
    }

    /// Who reads it.
    pub const fn collector(&self) -> Collector {
        Collector::of(self.database_server_id, self.scan_probe_id)
    }
}

struct PageStore {
    id: Uuid,
    name: Option<String>,
    way_in: WayIn,
    is_watched: bool,
    probe_name: Option<String>,
    status: Option<String>,
    message: Option<String>,
    collected_at: Option<DateTime<Utc>>,
    attempted_at: Option<DateTime<Utc>>,
    asset_count: Option<i32>,
    skipped_tables: Option<Value>,
    database_name: Option<String>,
}

/// The databases that something reads, then the buckets, by name: those of the database server
/// `of_server` alone, if one is given, and with `only_failed` the watched ones whose last
/// collection failed. A store nothing reads is one of the suggestions, not a database waiting for
/// its first collection. Buckets count once someone named paths of them, and a project can have
/// thousands that don't.
async fn read_page_stores(
    pool: &PgPool,
    project_id: Uuid,
    of_server: Option<Uuid>,
    only_failed: bool,
) -> Result<Vec<PageStore>, sqlx::Error> {
    // Composed only of this file's constants: no value is spliced in.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT s."_id", s."name", {}, s."isTableHealthEnabled", p."name" AS "probeName",
                  s."tableHealthStatus", s."tableHealthMessage", s."tableHealthCollectedAt",
                  s."tableHealthAttemptedAt", s."tableHealthAssetCount",
                  s."tableHealthSkippedTables", s."tableHealthDatabaseName"
           FROM "DataStore" s
           LEFT JOIN "Probe" p ON p."_id" = s."scanProbeId" AND p."deletedAt" IS NULL
           WHERE s."projectId" = $1 AND s."deletedAt" IS NULL AND s."isArchived" = false
             AND (s."kind" = ANY($2) OR (s."kind" = ANY($3) AND s."watchedPaths" IS NOT NULL))
             AND s."tableHealthRemovedAt" IS NULL AND {}
             AND ($4::uuid IS NULL OR s."databaseServerId" = $4)
             AND ($5 = false OR (s."isTableHealthEnabled" AND s."tableHealthStatus" = 'Failed'))
           ORDER BY s."kind" = ANY($3), s."name" ASC, s."_id" ASC
           LIMIT $6"#,
        WayIn::COLUMNS,
        WayIn::is_connected()
    )))
    .bind(project_id)
    .bind(&DATA_OBSERVABILITY_KINDS[..])
    .bind(&OBJECT_STORE_KINDS[..])
    .bind(of_server)
    .bind(only_failed)
    .bind(MAX_STORES)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(PageStore {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                way_in: WayIn::from_row(row)?,
                is_watched: row
                    .try_get::<Option<bool>, _>("isTableHealthEnabled")?
                    .unwrap_or(true),
                probe_name: row.try_get("probeName")?,
                status: row.try_get("tableHealthStatus")?,
                message: row.try_get("tableHealthMessage")?,
                collected_at: row.try_get("tableHealthCollectedAt")?,
                attempted_at: row.try_get("tableHealthAttemptedAt")?,
                asset_count: row.try_get("tableHealthAssetCount")?,
                skipped_tables: row.try_get("tableHealthSkippedTables")?,
                database_name: row.try_get("tableHealthDatabaseName")?,
            })
        })
        .collect()
}

/// How many monitors, on, watch each whole database (`getAlertMonitorCountByStore`): its
/// recommended alerts, or its own. A read that fails counts none, and is logged: no page goes
/// without its databases for it.
pub async fn alert_monitor_count_by_store(pool: &PgPool, project_id: Uuid) -> HashMap<Uuid, u64> {
    match count_alert_monitors(pool, project_id).await {
        Ok(counts) => counts,
        Err(error) => {
            tracing::error!(%project_id, "Data Observability: could not read the monitors of databases: {error}");
            HashMap::new()
        }
    }
}

async fn count_alert_monitors(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<Uuid, u64>, sqlx::Error> {
    let mut monitors = sqlx::query_scalar::<_, Value>(
        r#"SELECT "monitorSteps"::jsonb FROM "Monitor"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "monitorType" = 'Metrics'
             AND "disableActiveMonitoring" = false AND "isArchived" = false
             AND POSITION($2 IN "monitorSteps"::text) > 0"#,
    )
    .bind(project_id)
    .bind(DATA_STORE_ID_ATTRIBUTE)
    .fetch(pool);
    let mut counts = HashMap::new();
    while let Some(steps) = monitors.try_next().await? {
        let of_a_store = DataAlertScope::of_steps(&steps).filter(DataAlertScope::is_of_a_store);
        if let Some(store) = of_a_store.and_then(|scope| scope.store_id) {
            *counts.entry(store).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

/// How many of the tables `conditions` names each store holds, of those the caller may read.
async fn count_tables_by_store(
    service: &PgService,
    scope: &ReadScope<'_>,
    stores: &[Uuid],
    conditions: Map<String, Value>,
) -> Result<HashMap<Uuid, u64>, DbError> {
    if stores.is_empty() {
        return Ok(HashMap::new());
    }
    let mut by_store = query([
        ("projectId", json!(scope.project_id.to_string())),
        ("dataStoreId", any_of(stores.iter().copied())),
    ]);
    by_store.extend(conditions);
    let counted = service
        .count_by_group(
            table("DataAsset")?,
            by_store,
            &["dataStoreId".to_string()],
            scope.table_props(),
            false,
        )
        .await?;
    Ok(counted
        .groups
        .iter()
        .filter_map(|group| {
            let store = group.values.get("dataStoreId").and_then(Value::as_str)?;
            Some((Uuid::parse_str(store).ok()?, group.count))
        })
        .collect())
}

/// A database or bucket, with how its last collection went (`DataObservabilityStoreSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoreSummary {
    /// The store.
    pub id: Uuid,
    /// Whether its tables are watched.
    pub is_watched: bool,
    /// The monitors on, scoped to the whole store.
    pub alert_monitor_count: u64,
    /// The store, as the pages read it.
    pub json: Value,
}

/// The databases and buckets Data Observability reads, with how their last collection went
/// (`getStoreSummaries`). For a caller whose reads are narrowed, the ones holding a table they
/// may read. `of_server` keeps only the databases Database Monitoring found on that server.
pub async fn store_summaries(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    of_server: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<StoreSummary>, DbError> {
    let project_id = scope.project_id;
    let stores = read_page_stores(pool, project_id, of_server, false)
        .await
        .map_err(db)?;
    let ids: Vec<Uuid> = stores.iter().map(|store| store.id).collect();
    let servers: Vec<Uuid> = stores
        .iter()
        .filter_map(|store| store.way_in.database_server_id)
        .collect();
    let databases = scope.databases(service);
    let agents = async {
        read_agents_by_server(pool, project_id, &servers, now)
            .await
            .map_err(db)
    };
    let alerts = async { Ok(alert_monitor_count_by_store(pool, project_id).await) };
    let (late_by_store, readable_stores, agents, alerts_by_store) = tokio::try_join!(
        count_tables_by_store(service, scope, &ids, late_tables(now)),
        databases.readable(&ids),
        agents,
        alerts,
    )?;
    Ok(stores
        .iter()
        .filter(|store| {
            readable_stores
                .as_ref()
                .is_none_or(|readable| readable.contains(&store.id))
        })
        .map(|store| {
            let collector = store.way_in.collector();
            let alert_monitor_count = alerts_by_store.get(&store.id).copied().unwrap_or(0);
            let mut summary = json!({
                "dataStoreId": store.id.to_string(),
                "name": store.name.as_deref().unwrap_or_default(),
                "kind": store.way_in.kind,
                "isTableHealthEnabled": store.is_watched,
                "collector": collector.as_str(),
                "probeName": text_or_none(store.probe_name.as_deref()),
                "status": text_or_none(store.status.as_deref()),
                "message": text_or_none(store.message.as_deref()),
                "collectedAt": store.collected_at.map(iso),
                "attemptedAt": store.attempted_at.map(iso),
                "assetCount": store.asset_count.unwrap_or(0),
                "lateAssetCount": late_by_store.get(&store.id).copied().unwrap_or(0),
                "alertMonitorCount": alert_monitor_count,
                "skippedTables": skipped_tables_for_page(store.skipped_tables.as_ref(), now),
            });
            if let (Collector::DatabaseAgent, Some(summary)) = (collector, summary.as_object_mut())
            {
                let agent = store
                    .way_in
                    .database_server_id
                    .and_then(|server| agents.get(&server));
                summary.insert(
                    "databaseServerName".to_string(),
                    json!(agent.and_then(|agent| text_or_none(Some(&agent.name)))),
                );
                summary.insert(
                    "agentState".to_string(),
                    json!(agent_state_for_store(
                        agent,
                        Some(&store.way_in.kind),
                        store.database_name.as_deref()
                    )
                    .as_str()),
                );
            }
            StoreSummary {
                id: store.id,
                is_watched: store.is_watched,
                alert_monitor_count,
                json: summary,
            }
        })
        .collect())
}

/// A database or bucket whose last collection failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedStore {
    /// The store.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// What that collection said.
    pub message: Option<String>,
    /// When it was last collected.
    pub collected_at: Option<DateTime<Utc>>,
}

/// The watched databases and buckets whose last collection failed, of those the caller reaches, by
/// name.
pub async fn failed_stores(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
) -> Result<Vec<FailedStore>, DbError> {
    let failed = read_page_stores(pool, scope.project_id, None, true)
        .await
        .map_err(db)?;
    let said = failed.into_iter().map(|store| {
        let failed = FailedStore {
            id: store.id,
            name: store.name.unwrap_or_default(),
            kind: store.way_in.kind,
            message: store.message.filter(|message| !message.is_empty()),
            collected_at: store.collected_at,
        };
        (failed.id, failed)
    });
    of_readable_stores(&scope.databases(service), said.collect()).await
}

/// `value || null` of a text.
pub(crate) fn text_or_none(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// Of what each store says, what the stores the caller reads say.
async fn of_readable_stores<T>(
    databases: &DatabaseReach<'_>,
    said: Vec<(Uuid, T)>,
) -> Result<Vec<T>, DbError> {
    let ids: Vec<Uuid> = said.iter().map(|(id, _)| *id).collect();
    let readable = databases.readable(&ids).await?;
    Ok(said
        .into_iter()
        .filter(|(id, _)| readable.as_ref().is_none_or(|ids| ids.contains(id)))
        .map(|(_, said)| said)
        .collect())
}

/// The buckets of the project the caller reads by name, those whose name holds the text `body`
/// asks for, with the paths of each that are watched (`storage-paths`): a page of them, and how
/// many there are.
pub async fn storage_paths(
    pool: &PgPool,
    project_id: Uuid,
    databases: &DatabaseReach<'_>,
    body: &Value,
) -> Result<Value, DbError> {
    let search = match body.get("search") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.trim()).filter(|text| !text.is_empty()),
        Some(_) => return Err(DbError::BadData("Give the search as a text.".to_string())),
    };
    let found = buckets_by_name(pool, project_id, search)
        .await
        .map_err(db)?;
    let found = found.into_iter().map(|id| (id, id)).collect();
    let readable = of_readable_stores(databases, found).await?;
    let (skip, limit) = page_asked_for(body, MAX_BUCKETS, MAX_BUCKETS);
    let page: Vec<Uuid> = readable.iter().skip(skip).take(limit).copied().collect();
    let stores = read_storage_paths(pool, &page).await.map_err(db)?;
    Ok(json!({ "stores": stores, "count": readable.len() }))
}

/// The project's buckets in the order of their names, those whose name holds `search`, if one is
/// given.
async fn buckets_by_name(
    pool: &PgPool,
    project_id: Uuid,
    search: Option<&str>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let kinds: Vec<String> = OBJECT_STORE_KINDS.iter().map(|k| k.to_string()).collect();
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataStore"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
             AND "kind" = ANY($2)
             AND ($3::text IS NULL OR strpos(lower("name"), lower($3)) > 0)
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&kinds)
    .bind(search)
    .fetch_all(pool)
    .await
}

/// These buckets by name, with the paths of each that are watched.
async fn read_storage_paths(pool: &PgPool, buckets: &[Uuid]) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "kind", "watchedPaths", "tableHealthStatus",
                  "tableHealthMessage", "tableHealthCollectedAt"
           FROM "DataStore"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .bind(buckets)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text = |column: &str| row.try_get::<Option<String>, _>(column);
            Ok(json!({
                "dataStoreId": row.try_get::<Uuid, _>("_id")?.to_string(),
                "name": text("name")?.unwrap_or_default(),
                "kind": text("kind")?.unwrap_or_default(),
                "watchedPaths": text("watchedPaths")?.unwrap_or_default(),
                "status": text_or_none(text("tableHealthStatus")?.as_deref()),
                "message": text_or_none(text("tableHealthMessage")?.as_deref()),
                "collectedAt": row
                    .try_get::<Option<DateTime<Utc>>, _>("tableHealthCollectedAt")?
                    .map(iso),
            }))
        })
        .collect()
}

// ---- Suggestions ------------------------------------------------------------

/// Where a discovery's stores are said to come from (`ORIGIN_OF_DISCOVERY`).
const ORIGIN_OF_DISCOVERY: [(&str, &str); 4] = [
    ("Service map", "Traces"),
    ("Database product", "Database Monitoring"),
    ("Cloud inventory", "Cloud Account"),
    ("Cloud read", "Cloud Account"),
];

/// The kinds a cloud gives its databases, each with the engine it runs, or none where nobody has
/// said which.
const ENGINE_OF_CLOUD_KIND: [(&str, Option<&str>); 7] = [
    ("AWS RDS Instance", None),
    ("AWS Aurora Cluster", None),
    ("Google Cloud SQL Instance", None),
    ("AWS DocumentDB Cluster", Some("MongoDB")),
    ("Azure SQL Database", Some("SQL Server")),
    ("Azure PostgreSQL Server", Some("PostgreSQL")),
    ("Azure MySQL Server", Some("MySQL")),
];

/// The kinds a database can be suggested of: those Data Observability reads, as they are or by
/// their engine.
fn suggested_kinds() -> impl Iterator<Item = &'static str> {
    let of_clouds = ENGINE_OF_CLOUD_KIND.into_iter().map(|(kind, _)| kind);
    DATA_OBSERVABILITY_KINDS.into_iter().chain(of_clouds)
}

/// The engine to preselect for a kind: none when Data Observability cannot read the kind at all,
/// and `Some(None)` for one whose engine nobody has said (`getSuggestedEngine`).
fn suggested_engine(kind: &str) -> Option<Option<&'static str>> {
    let mut as_they_are = DATA_OBSERVABILITY_KINDS.into_iter();
    let mut of_clouds = ENGINE_OF_CLOUD_KIND.into_iter();
    let as_it_is = as_they_are.find(|known| *known == kind).map(Some);
    as_it_is.or_else(|| {
        let of_cloud = of_clouds.find(|(known, _)| *known == kind);
        of_cloud.map(|(_, engine)| engine)
    })
}

/// A connection string to start from. It holds nothing secret: its user and password are
/// placeholders (`buildConnectionExample`).
pub(crate) fn connection_example(
    kind: Option<&str>,
    host: Option<&str>,
    port: Option<i32>,
    database_name: Option<&str>,
) -> Option<String> {
    let (scheme, default_port, suffix) = match kind? {
        "PostgreSQL" => ("postgres", 5432, "?sslmode=require"),
        "AWS Redshift Cluster" => ("postgres", 5439, "?sslmode=require"),
        "MySQL" => ("mysql", 3306, ""),
        "SQL Server" => ("mssql", 1433, ""),
        "Oracle" => ("oracle", 1521, ""),
        "MongoDB" => ("mongodb", 27017, ""),
        "ClickHouse" => ("clickhouse", 8443, ""),
        _ => return None,
    };
    let host = text_or_none(host)?;
    let port = port.filter(|port| *port != 0).unwrap_or(default_port);
    let database = text_or_none(database_name)
        .map(|name| format!("/{name}"))
        .unwrap_or_default();
    Some(format!(
        "{scheme}://USER:PASSWORD@{host}:{port}{database}{suffix}"
    ))
}

/// What a store seen only in traces says of itself, in the key discovery gave it: its host and
/// its database (`readTracedTarget`).
fn traced_target(store_key: &str) -> (Option<&str>, Option<&str>) {
    let parts: Vec<&str> = store_key.split(':').collect();
    if parts.first() != Some(&"traced") || parts.len() < 3 {
        return (None, None);
    }
    (
        text_or_none(parts.get(2).copied()),
        text_or_none(parts.get(3).copied()),
    )
}

/// Two names in the order `localeCompare` puts them in, near enough: their letters first, then
/// the lower case of them before the upper.
pub(crate) fn compare_names(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// The databases the project knows of that nobody has connected, and those someone removed from
/// Data Observability: Data Security keeps them, with their connection, and they are offered
/// again, wherever Data Security found them (`DataSourceSuggestions.read`). Those the caller reads.
pub async fn source_suggestions(
    pool: &PgPool,
    project_id: Uuid,
    databases: &DatabaseReach<'_>,
) -> Result<Vec<Value>, DbError> {
    let known = read_suggestions(pool, project_id).await.map_err(db)?;
    let mut suggestions = of_readable_stores(databases, known).await?;
    suggestions.sort_by(|(a, _), (b, _)| compare_names(a, b));
    suggestions.truncate(MAX_SUGGESTIONS);
    Ok(suggestions
        .into_iter()
        .map(|(_, suggestion)| suggestion)
        .collect())
}

/// Each database to suggest, with its name. What a cloud has besides, such as thousands of buckets,
/// takes no place of one.
async fn read_suggestions(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<(Uuid, (String, Value))>, sqlx::Error> {
    let discoveries: Vec<String> = ORIGIN_OF_DISCOVERY
        .iter()
        .map(|(discovery, _)| (*discovery).to_string())
        .collect();
    let kinds: Vec<String> = suggested_kinds().map(str::to_string).collect();
    let select = |condition: &str| {
        format!(
            r#"(SELECT s."_id", s."name", {}, s."storeKey", s."discoveredFrom", s."databaseServerId",
                      s."tableHealthRemovedAt" IS NOT NULL AS "isRemoved",
                      d."serverAddress", d."serverPort", d."databaseIdentifier"
               FROM "DataStore" s
               LEFT JOIN "DatabaseServer" d
                 ON d."_id" = s."databaseServerId" AND d."projectId" = s."projectId"
                    AND d."deletedAt" IS NULL
               WHERE s."projectId" = $1 AND s."deletedAt" IS NULL AND s."isArchived" = false
                 AND {condition}
               ORDER BY s."name" ASC, s."_id" ASC
               LIMIT $4)"#,
            WayIn::COLUMNS
        )
    };
    // Composed only of this file's constants: no value is spliced in.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{} UNION ALL {}",
        select(&format!(
            r#"s."discoveredFrom" = ANY($2) AND s."kind" = ANY($3)
               AND (s."tableHealthRemovedAt" IS NOT NULL OR NOT {})"#,
            WayIn::is_connected()
        )),
        select(
            r#"s."kind" = ANY($3) AND s."tableHealthRemovedAt" IS NOT NULL
               AND (s."discoveredFrom" IS NULL OR NOT (s."discoveredFrom" = ANY($2)))"#
        ),
    )))
    .bind(project_id)
    .bind(&discoveries)
    .bind(&kinds)
    .bind(MAX_STORES)
    .fetch_all(pool)
    .await?;
    let mut suggestions: Vec<(Uuid, (String, Value))> = Vec::new();
    for row in &rows {
        let way_in = WayIn::from_row(row)?;
        let is_removed: bool = row.try_get("isRemoved")?;
        let Some(engine) = suggested_engine(&way_in.kind) else {
            continue;
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column);
        let store: Uuid = row.try_get("_id")?;
        let id = store.to_string();
        let name = text("name")?.unwrap_or_default();
        let store_key = text("storeKey")?.unwrap_or_default();
        let discovered_from = text("discoveredFrom")?.unwrap_or_default();
        let (traced_host, traced_database) = traced_target(&store_key);
        let server_address = text("serverAddress")?;
        let server_database = text("databaseIdentifier")?;
        let origin = if is_removed {
            "Removed"
        } else {
            ORIGIN_OF_DISCOVERY
                .iter()
                .find(|(discovery, _)| *discovery == discovered_from)
                .map_or("Cloud Account", |(_, origin)| origin)
        };
        // A kind we read as it is takes the connection; an RDS instance gets a store of its
        // engine.
        let takes_the_connection = DATA_OBSERVABILITY_KINDS.contains(&way_in.kind.as_str());
        let suggestion = json!({
            "id": id,
            "dataStoreId": takes_the_connection.then_some(&id),
            "name": name,
            "kind": engine,
            "origin": origin,
            // Connecting it again may keep the connection string Data Security kept.
            "hasSavedConnection": way_in.has_connection_string,
            // The server Database Monitoring found it on: its Database Agent may read it.
            "databaseServerId": row
                .try_get::<Option<Uuid>, _>("databaseServerId")?
                .map(|id| id.to_string()),
            "connectionExample": connection_example(
                engine,
                text_or_none(server_address.as_deref()).or(traced_host),
                row.try_get("serverPort")?,
                text_or_none(server_database.as_deref()).or(traced_database),
            ),
        });
        suggestions.push((store, (name, suggestion)));
    }
    Ok(suggestions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_example_holds_placeholders_alone() {
        assert_eq!(
            connection_example(Some("PostgreSQL"), Some("db.internal"), None, Some("app"))
                .as_deref(),
            Some("postgres://USER:PASSWORD@db.internal:5432/app?sslmode=require")
        );
        assert_eq!(
            connection_example(Some("MySQL"), Some("db"), Some(3307), None).as_deref(),
            Some("mysql://USER:PASSWORD@db:3307")
        );
        assert_eq!(
            connection_example(Some("Snowflake"), Some("db"), None, None),
            None
        );
        assert_eq!(
            connection_example(Some("MySQL"), Some(""), None, None),
            None
        );
        assert_eq!(connection_example(None, Some("db"), None, None), None);
    }

    #[test]
    fn a_traced_database_says_its_host_and_name() {
        assert_eq!(
            traced_target("traced:postgresql:db.internal:app"),
            (Some("db.internal"), Some("app"))
        );
        assert_eq!(
            traced_target("traced:postgresql:db.internal"),
            (Some("db.internal"), None)
        );
        assert_eq!(traced_target("cloud:aws:orders"), (None, None));
    }

    #[test]
    fn names_are_ordered_whatever_their_case() {
        let mut names = vec!["orders", "Billing", "billing", "analytics"];
        names.sort_by(|a, b| compare_names(a, b));
        assert_eq!(names, vec!["analytics", "billing", "Billing", "orders"]);
    }
}
