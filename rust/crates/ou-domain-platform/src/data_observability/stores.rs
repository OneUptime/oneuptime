//! The databases and buckets Data Observability reads, as its pages list them, and the ones it
//! could (the store lists of Node's `DataObservabilityAPI.ts` and `DataSourceSuggestions.ts`, at
//! `9d77202ce4e`).
//!
//! A store is Data Security's record, read here as OneUptime: what is handed back is a name, a
//! kind, who reads it and how the last collection went, never its findings or its connection
//! string. A caller whose reads are narrowed sees the stores holding a table they may read.

use crate::data_observability::collection::{BIGQUERY_DATASET_KIND, OBJECT_STORE_KINDS};
use crate::data_observability::database_agent_state::{
    agent_state_for_store, read_agents_by_server,
};
use crate::data_observability::read_scope::{any_of, db, iso, query, table, ReadScope};
use crate::data_observability::skipped_tables::skipped_tables_for_page;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::{DbError, PgService};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most stores of each list read.
const MAX_STORES: i64 = 500;
/// The most stores read for the suggestions.
const MAX_STORES_READ: i64 = 1_000;
/// The most databases suggested at once.
const MAX_SUGGESTIONS: usize = 50;
/// The most monitors read to count each store's.
const MAX_MONITORS_READ: i64 = 5_000;
/// The attribute a whole database's alert is scoped by.
const DATA_STORE_ID_ATTRIBUTE: &str = "oneuptime.data.store.id";
/// The attribute a pipeline's alert is scoped by.
const DATA_PIPELINE_ID_ATTRIBUTE: &str = "oneuptime.data.pipeline.id";
/// The attribute a check's alert is scoped by.
const DATA_CHECK_ID_ATTRIBUTE: &str = "oneuptime.data.check.id";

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

/// Whether a store's kind is a bucket's (`isObjectStoreKind`).
pub fn is_object_store_kind(kind: &str) -> bool {
    OBJECT_STORE_KINDS.contains(&kind)
}

/// How a store is reached: what tells whether anything reads it.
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
    /// The cloud connection that found it.
    pub cloud_connection_id: Option<Uuid>,
    /// Whether paths of it are watched.
    pub has_watched_paths: bool,
}

impl WayIn {
    /// The columns [`Self::from_row`] reads, of the `DataStore` named `s`.
    const COLUMNS: &'static str = r#"s."kind", COALESCE(s."connectionString", '') <> '' AS "hasConnectionString",
        s."scanProbeId", s."tableHealthDatabaseServerId", s."cloudConnectionId",
        COALESCE(s."watchedPaths", '') <> '' AS "hasWatchedPaths""#;

    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            kind: row
                .try_get::<Option<String>, _>("kind")?
                .unwrap_or_default(),
            has_connection_string: row.try_get("hasConnectionString")?,
            scan_probe_id: row.try_get("scanProbeId")?,
            database_server_id: row.try_get("tableHealthDatabaseServerId")?,
            cloud_connection_id: row.try_get("cloudConnectionId")?,
            has_watched_paths: row.try_get("hasWatchedPaths")?,
        })
    }

    /// Whether anything reads the store (`isStoreConnected`): with a connection string, through a
    /// probe or a Database Agent, or through the cloud connection that found it - a BigQuery
    /// dataset's tables, a bucket's watched paths.
    pub fn is_connected(&self) -> bool {
        self.has_connection_string
            || self.scan_probe_id.is_some()
            || self.database_server_id.is_some()
            || (self.kind == BIGQUERY_DATASET_KIND && self.cloud_connection_id.is_some())
            || (is_object_store_kind(&self.kind)
                && self.cloud_connection_id.is_some()
                && self.has_watched_paths)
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

async fn read_page_stores(
    pool: &PgPool,
    project_id: Uuid,
    kinds: &[&str],
    with_paths_only: bool,
) -> Result<Vec<PageStore>, sqlx::Error> {
    let kinds: Vec<String> = kinds.iter().map(|kind| (*kind).to_string()).collect();
    // Composed only of this file's constants: no value is spliced in.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT s."_id", s."name", {}, s."isTableHealthEnabled", p."name" AS "probeName",
                  s."tableHealthStatus", s."tableHealthMessage", s."tableHealthCollectedAt",
                  s."tableHealthAttemptedAt", s."tableHealthAssetCount",
                  s."tableHealthSkippedTables", s."tableHealthDatabaseName"
           FROM "DataStore" s
           LEFT JOIN "Probe" p ON p."_id" = s."scanProbeId" AND p."deletedAt" IS NULL
           WHERE s."projectId" = $1 AND s."deletedAt" IS NULL AND s."isArchived" = false
             AND s."kind" = ANY($2) AND s."tableHealthRemovedAt" IS NULL
             AND ($3 = false OR s."watchedPaths" IS NOT NULL)
           ORDER BY s."name" ASC, s."_id" ASC
           LIMIT $4"#,
        WayIn::COLUMNS
    )))
    .bind(project_id)
    .bind(&kinds)
    .bind(with_paths_only)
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

/// What a data monitor's metric queries are scoped to (`getDataAlertScope`): the first of its
/// queries that names a database, a pipeline or a check.
fn data_alert_scope(monitor_steps: &Value) -> Option<(Option<&str>, bool)> {
    /// What a typed value (`{ _type, value }`) holds.
    fn unwrapped(value: &Value) -> &Value {
        value
            .get("value")
            .filter(|inner| inner.is_object())
            .unwrap_or(value)
    }
    let steps = unwrapped(monitor_steps)
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)?;
    for step in steps {
        let queries = unwrapped(step)
            .pointer("/metricMonitor/metricViewConfig/queryConfigs")
            .and_then(Value::as_array);
        for attributes in queries
            .into_iter()
            .flatten()
            .filter_map(|query| query.pointer("/metricQueryData/filterData/attributes"))
        {
            let id = |name: &str| {
                attributes
                    .get(name)
                    .and_then(Value::as_str)
                    .filter(|id| is_js_uuid(id))
            };
            let store = id(DATA_STORE_ID_ATTRIBUTE);
            let is_of_a_part =
                id(DATA_PIPELINE_ID_ATTRIBUTE).is_some() || id(DATA_CHECK_ID_ATTRIBUTE).is_some();
            if store.is_some() || is_of_a_part {
                return Some((store, is_of_a_part));
            }
        }
    }
    None
}

/// How many monitors, on, watch each whole database (`getAlertMonitorCountByStore`): its
/// recommended alerts, or its own. A read that fails counts none, and is logged: no page goes
/// without its databases for it.
pub async fn alert_monitor_count_by_store(pool: &PgPool, project_id: Uuid) -> HashMap<Uuid, u64> {
    let found: Result<Vec<Option<Value>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "monitorSteps"::jsonb FROM "Monitor"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "monitorType" = 'Metrics'
             AND "disableActiveMonitoring" = false
             AND POSITION($2 IN "monitorSteps"::text) > 0
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(DATA_STORE_ID_ATTRIBUTE)
    .bind(MAX_MONITORS_READ)
    .fetch_all(pool)
    .await;
    let mut counts = HashMap::new();
    match found {
        Ok(monitors) => {
            for steps in monitors.iter().flatten() {
                if let Some((Some(store), false)) = data_alert_scope(steps) {
                    if let Ok(store) = Uuid::parse_str(store) {
                        *counts.entry(store).or_insert(0) += 1;
                    }
                }
            }
        }
        Err(error) => {
            tracing::error!(%project_id, "Data Observability: could not read the monitors of databases: {error}")
        }
    }
    counts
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
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// Whether its tables are watched.
    pub is_watched: bool,
    /// How its last collection ended: `Collected`, `Failed`, or none before the first.
    pub status: Option<String>,
    /// What that collection said.
    pub message: Option<String>,
    /// When it was last collected.
    pub collected_at: Option<DateTime<Utc>>,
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
    let (databases, buckets) = tokio::try_join!(
        read_page_stores(pool, project_id, &DATA_OBSERVABILITY_KINDS, false),
        // Buckets count once someone named paths of them, and a project can have thousands that
        // don't.
        read_page_stores(pool, project_id, &OBJECT_STORE_KINDS, true),
    )
    .map_err(db)?;
    let linked: Option<HashSet<Uuid>> = match of_server {
        Some(server) => Some(
            sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id" FROM "DataStore"
                   WHERE "projectId" = $1 AND "databaseServerId" = $2 AND "isArchived" = false
                     AND "deletedAt" IS NULL
                   LIMIT $3"#,
            )
            .bind(project_id)
            .bind(server)
            .bind(MAX_STORES)
            .fetch_all(pool)
            .await
            .map_err(db)?
            .into_iter()
            .collect(),
        ),
        None => None,
    };
    // A store with no way in is watched by nobody: it is one of the suggestions, not a database
    // waiting for its first collection.
    let stores: Vec<PageStore> = databases
        .into_iter()
        .chain(buckets)
        .filter(|store| store.way_in.is_connected())
        .filter(|store| {
            linked
                .as_ref()
                .is_none_or(|linked| linked.contains(&store.id))
        })
        .collect();
    let ids: Vec<Uuid> = stores.iter().map(|store| store.id).collect();
    let servers: Vec<Uuid> = stores
        .iter()
        .filter_map(|store| store.way_in.database_server_id)
        .collect();
    let late = query([
        ("isDropped", json!(false)),
        (
            "lateAt",
            json!({ "_type": "LessThanOrEqual", "value": iso(now - Duration::seconds(1)) }),
        ),
    ]);
    let holding = async {
        if scope.is_whole_project() {
            return Ok(None);
        }
        count_tables_by_store(service, scope, &ids, Map::new())
            .await
            .map(Some)
    };
    let agents = async {
        read_agents_by_server(pool, project_id, &servers, now)
            .await
            .map_err(db)
    };
    let alerts = async { Ok(alert_monitor_count_by_store(pool, project_id).await) };
    let (late_by_store, readable_stores, agents, alerts_by_store) = tokio::try_join!(
        count_tables_by_store(service, scope, &ids, late),
        holding,
        agents,
        alerts,
    )?;
    Ok(stores
        .iter()
        .filter(|store| {
            readable_stores
                .as_ref()
                .is_none_or(|readable| readable.contains_key(&store.id))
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
                name: store.name.clone().unwrap_or_default(),
                kind: store.way_in.kind.clone(),
                is_watched: store.is_watched,
                status: text_or_none(store.status.as_deref()).map(str::to_string),
                message: text_or_none(store.message.as_deref()).map(str::to_string),
                collected_at: store.collected_at,
                alert_monitor_count,
                json: summary,
            }
        })
        .collect())
}

/// `value || null` of a text.
pub(crate) fn text_or_none(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// The buckets of the project, with the paths of each that are watched (`storage-paths`).
pub async fn storage_paths(pool: &PgPool, project_id: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    let kinds: Vec<String> = OBJECT_STORE_KINDS.iter().map(|k| k.to_string()).collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "kind", "watchedPaths", "tableHealthStatus",
                  "tableHealthMessage", "tableHealthCollectedAt"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
             AND "kind" = ANY($2)
           ORDER BY "name" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&kinds)
    .bind(MAX_STORES)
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

/// The engine to preselect for a kind: none when Data Observability cannot read the kind at all,
/// and `Some(None)` for one whose engine nobody has said (`getSuggestedEngine`).
fn suggested_engine(kind: &str) -> Option<Option<&'static str>> {
    if let Some(known) = DATA_OBSERVABILITY_KINDS
        .iter()
        .find(|known| **known == kind)
    {
        return Some(Some(known));
    }
    match kind {
        "AWS RDS Instance" | "AWS Aurora Cluster" | "Google Cloud SQL Instance" => Some(None),
        "AWS DocumentDB Cluster" => Some(Some("MongoDB")),
        "Azure SQL Database" => Some(Some("SQL Server")),
        "Azure PostgreSQL Server" => Some(Some("PostgreSQL")),
        "Azure MySQL Server" => Some(Some("MySQL")),
        _ => None,
    }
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
/// again, wherever Data Security found them (`DataSourceSuggestions.read`).
pub async fn source_suggestions(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Value>, sqlx::Error> {
    let discoveries: Vec<String> = ORIGIN_OF_DISCOVERY
        .iter()
        .map(|(discovery, _)| (*discovery).to_string())
        .collect();
    let kinds: Vec<String> = DATA_OBSERVABILITY_KINDS
        .iter()
        .map(|kind| (*kind).to_string())
        .collect();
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
               LIMIT $4)"#,
            WayIn::COLUMNS
        )
    };
    // Composed only of this file's constants: no value is spliced in.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{} UNION ALL {}",
        select(r#"s."discoveredFrom" = ANY($2)"#),
        select(
            r#"s."kind" = ANY($3) AND s."tableHealthRemovedAt" IS NOT NULL
               AND (s."discoveredFrom" IS NULL OR NOT (s."discoveredFrom" = ANY($2)))"#
        ),
    )))
    .bind(project_id)
    .bind(&discoveries)
    .bind(&kinds)
    .bind(MAX_STORES_READ)
    .fetch_all(pool)
    .await?;
    let mut suggestions: Vec<(String, Value)> = Vec::new();
    for row in &rows {
        let way_in = WayIn::from_row(row)?;
        let is_removed: bool = row.try_get("isRemoved")?;
        let Some(engine) = suggested_engine(&way_in.kind) else {
            continue;
        };
        if !is_removed && way_in.is_connected() {
            continue;
        }
        let text = |column: &str| row.try_get::<Option<String>, _>(column);
        let id = row.try_get::<Uuid, _>("_id")?.to_string();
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
        suggestions.push((name, suggestion));
    }
    suggestions.sort_by(|(a, _), (b, _)| compare_names(a, b));
    suggestions.truncate(MAX_SUGGESTIONS);
    Ok(suggestions
        .into_iter()
        .map(|(_, suggestion)| suggestion)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(attributes: &[Value]) -> Value {
        let queries: Vec<Value> = attributes
            .iter()
            .map(|attributes| {
                json!({ "metricQueryData": { "filterData": { "metricName": "m", "attributes": attributes } } })
            })
            .collect();
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": {
                "metricMonitor": { "metricViewConfig": { "queryConfigs": queries } } } }
        ] } })
    }

    #[test]
    fn a_monitor_is_a_databases_unless_it_is_a_part_of_ones() {
        const STORE: &str = "1c7c5ae4-5e4a-4a3f-8a54-7b2f3a4c5d6e";
        const CHECK: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";
        let of_store = steps(&[json!({}), json!({ "oneuptime.data.store.id": STORE })]);
        assert_eq!(data_alert_scope(&of_store), Some((Some(STORE), false)));
        let of_check =
            steps(&[json!({ "oneuptime.data.store.id": STORE, "oneuptime.data.check.id": CHECK })]);
        assert_eq!(data_alert_scope(&of_check), Some((Some(STORE), true)));
        let of_nothing = steps(&[json!({ "oneuptime.data.store.id": "orders" })]);
        assert_eq!(data_alert_scope(&of_nothing), None);
        assert_eq!(data_alert_scope(&Value::Null), None);
    }

    #[test]
    fn a_store_is_connected_once_something_reads_it() {
        let id = Some(Uuid::nil());
        let of = |kind: &str| WayIn {
            kind: kind.to_string(),
            ..WayIn::default()
        };
        assert!(!of("PostgreSQL").is_connected());
        assert!(WayIn {
            has_connection_string: true,
            ..of("PostgreSQL")
        }
        .is_connected());
        assert!(WayIn {
            scan_probe_id: id,
            ..of("PostgreSQL")
        }
        .is_connected());
        assert!(WayIn {
            database_server_id: id,
            ..of("MySQL")
        }
        .is_connected());
        // A cloud connection reads a BigQuery dataset, and the watched paths of a bucket.
        assert!(!WayIn {
            cloud_connection_id: id,
            ..of("PostgreSQL")
        }
        .is_connected());
        assert!(WayIn {
            cloud_connection_id: id,
            ..of("Google BigQuery Dataset")
        }
        .is_connected());
        let bucket = WayIn {
            cloud_connection_id: id,
            ..of("AWS S3 Bucket")
        };
        assert!(!bucket.is_connected());
        assert!(WayIn {
            has_watched_paths: true,
            ..bucket
        }
        .is_connected());
    }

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
