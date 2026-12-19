//! A BI tool's dashboards, read and kept (Node's `Bi/DataBiSync.ts`, at `9d77202ce4e`).
//!
//! Every hour, and when someone asks, each enabled BI tool's dashboards are read with its own
//! credentials ([`super::connectors`]), the tables behind each are matched to watched tables
//! ([`super::matching`]), and the tool's dashboards are made to match what it says: new ones made,
//! changed ones updated, gone ones deleted. A read that fails keeps the dashboards of the last one
//! and says why on the tool, never with its credentials. The tool also keeps why its dashboards
//! are, or are not, on watched tables ([`super::summary`]); each dashboard keeps what its tool
//! says it is built on.
//!
//! Power BI is not read by this server yet ([`super::connectors::POWER_BI_NOT_READ`]): its read
//! fails saying so, and its dashboards, views, refreshes and read state stay as they were.

use crate::data_observability::bi::connectors::{
    read_bi_tool, BiDashboardRead, BiReadInput, MAX_BI_DASHBOARDS,
};
use crate::data_observability::bi::matching::{match_bi_tables, BiAsset, BiCatalog, BiStore};
use crate::data_observability::bi::summary::summarize_bi_lineage;
use crate::data_observability::bi_lineage::DashboardUpstream;
use crate::data_observability::database_agents::read_target;
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::read_scope::{db, iso, query, row, table};
use crate::data_observability::table_health::{connection_secrets, sanitize_error_message};
use chrono::{DateTime, Utc};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

/// How many tools the hourly read reads at once (`MAX_TOOLS_READ_AT_ONCE`).
pub const MAX_TOOLS_READ_AT_ONCE: usize = 4;
const MAX_ERROR_LENGTH: usize = 500;
const MAX_WARNING_LENGTH: usize = 1_000;
const MAX_STORES: i64 = 1_000;
const MAX_ASSETS: i64 = 50_000;
const MAX_CONNECTIONS: i64 = 1_000;
/// The tools OneUptime reads (`DataBiTool`).
const DATA_BI_TOOLS: [&str; 7] = [
    "Metabase",
    "Superset",
    "Tableau",
    "Looker",
    "Power BI",
    "Hightouch",
    "Census",
];

/// What a read of a tool did (`DataBiSyncResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiSyncResult {
    /// The dashboards kept.
    pub dashboard_count: usize,
    /// The watched tables they read.
    pub matched_table_count: usize,
    /// Why the read failed.
    pub error: Option<String>,
}

impl BiSyncResult {
    fn failed(message: String) -> Self {
        Self {
            dashboard_count: 0,
            matched_table_count: 0,
            error: Some(message),
        }
    }

    /// As the route answers it.
    pub fn to_json(&self) -> Value {
        json!({
            "dashboardCount": self.dashboard_count,
            "matchedTableCount": self.matched_table_count,
            "error": self.error,
        })
    }
}

/// The watched tables, and the stores whose target says where they are
/// (`OpenLineageIngest.readCatalog`): each Dataverse table with the entity set name its
/// collection kept.
pub async fn read_bi_catalog(pool: &PgPool, project_id: Uuid) -> Result<BiCatalog, DbError> {
    let stores: Vec<(Uuid, String, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "tableHealthTarget" FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false AND "kind" = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&DATA_OBSERVABILITY_KINDS[..])
    .bind(MAX_STORES)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let stores: Vec<BiStore> = stores
        .into_iter()
        .filter_map(|(id, kind, target)| {
            let target = read_target(target.as_ref())?;
            Some(BiStore {
                data_store_id: id,
                kind,
                database_name: target.database_name,
                server_address: target.host,
            })
        })
        .collect();
    if stores.is_empty() {
        return Ok(BiCatalog::new(Vec::new(), Vec::new()));
    }
    type Columns = (
        Uuid,
        Option<Uuid>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let assets: Vec<Columns> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "schemaName", "name", "entitySetName" FROM "DataAsset"
           WHERE "projectId" = $1 AND "isDropped" = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_ASSETS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let assets = assets
        .into_iter()
        .filter_map(|(id, store, schema, name, entity_set)| {
            let name = name.filter(|name| !name.is_empty())?;
            Some(BiAsset {
                data_asset_id: id,
                data_store_id: store?,
                schema_name: schema,
                name,
                entity_set_name: entity_set.filter(|name| !name.is_empty()),
            })
        })
        .collect();
    Ok(BiCatalog::new(stores, assets))
}

/// The secrets of a tool's credentials, to take out of what it says (`getConnectionSecrets`).
fn secrets_of(credentials: &str) -> Vec<String> {
    connection_secrets(if credentials.is_empty() {
        "{}"
    } else {
        credentials
    })
}

/// What a read could not read, each warning whole, and never the credentials (`getWarningText`).
pub fn warning_text(warnings: &[String], credentials: &str) -> String {
    let secrets = secrets_of(credentials);
    let joined = warnings
        .iter()
        .map(|warning| {
            secrets.iter().fold(warning.clone(), |text, secret| {
                text.replace(secret.as_str(), "****")
            })
        })
        .collect::<Vec<_>>()
        .join(" ");
    clamp_utf16(&joined, MAX_WARNING_LENGTH).into_owned()
}

/// What a dashboard is built on, as `DataDashboard.upstream` keeps it.
fn upstream_json(upstream: &DashboardUpstream) -> Value {
    json!({
        "datasets": upstream.datasets.iter().map(|dataset| json!({
            "id": dataset.id,
            "name": dataset.name,
            "workspace": dataset.workspace,
            "sources": dataset.sources.iter().map(|source| source.to_json()).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "sources": upstream.sources.iter().map(|source| source.to_json()).collect::<Vec<_>>(),
    })
}

/// The tool whose dashboards are kept.
#[derive(Debug, Clone, Copy)]
pub struct KeptTool<'a> {
    /// The tool's record.
    pub connection_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Which tool it is.
    pub tool: &'a str,
}

/// The tool's dashboards made to match what it says (`DataBiSync.keep`): new ones made, changed
/// ones updated (what the tool did not say left as it was), gone ones deleted.
pub async fn keep_dashboards(
    service: &PgService,
    kept: KeptTool<'_>,
    read: &[BiDashboardRead],
    catalog: &BiCatalog,
) -> Result<BiSyncResult, DbError> {
    let dashboards = table("DataDashboard")?;
    let limit = u32::try_from(MAX_BI_DASHBOARDS + 500).unwrap_or(u32::MAX);
    let existing: Vec<(String, Uuid)> = service
        .find_by(
            dashboards,
            query([("dataBiConnectionId", json!(kept.connection_id.to_string()))]),
            Some(&query([("_id", json!(true)), ("externalId", json!(true))])),
            None,
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows
        .iter()
        .filter_map(|found| {
            Some((
                row::text(found, "externalId")
                    .unwrap_or_default()
                    .to_string(),
                row::id(found, "_id")?,
            ))
        })
        .collect();
    // The last of the same id is the one updated, as a Map built from them keeps it.
    let by_external_id: HashMap<&str, Uuid> = existing
        .iter()
        .map(|(external_id, id)| (external_id.as_str(), *id))
        .collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut matched_tables: HashSet<Uuid> = HashSet::new();
    for dashboard in read {
        if dashboard.external_id.is_empty() || !seen.insert(dashboard.external_id.as_str()) {
            continue;
        }
        let tables = match_bi_tables(&dashboard.tables, catalog);
        matched_tables.extend(tables.iter().map(|asset| asset.data_asset_id));
        let mut fields = Map::new();
        fields.insert("name".to_string(), json!(dashboard.name));
        // What the tool did not say is not written: it stays as it was.
        let said = [
            ("url", dashboard.url.clone().map(Value::String)),
            ("folder", dashboard.folder.clone().map(Value::String)),
            ("owner", dashboard.owner.clone().map(Value::String)),
            ("changedAt", dashboard.changed_at.map(|at| json!(iso(at)))),
            ("upstream", dashboard.upstream.as_ref().map(upstream_json)),
        ];
        for (key, value) in said {
            if let Some(value) = value {
                fields.insert(key.to_string(), value);
            }
        }
        fields.insert("tableCount".to_string(), json!(tables.len()));
        fields.insert(
            "dataAssets".to_string(),
            Value::Array(
                tables
                    .iter()
                    .map(|asset| json!(asset.data_asset_id.to_string()))
                    .collect(),
            ),
        );
        if let Some(known) = by_external_id.get(dashboard.external_id.as_str()) {
            service
                .update_by(
                    dashboards,
                    UpdateBy::by_id(*known, fields, InteractionProps::root()),
                )
                .await?;
            continue;
        }
        fields.insert("projectId".to_string(), json!(kept.project_id.to_string()));
        fields.insert(
            "dataBiConnectionId".to_string(),
            json!(kept.connection_id.to_string()),
        );
        fields.insert("tool".to_string(), json!(kept.tool));
        fields.insert("externalId".to_string(), json!(dashboard.external_id));
        service
            .create_with(dashboards, CreateBy::new(fields, InteractionProps::root()))
            .await?;
    }
    // Every dashboard the tool no longer says, each of them.
    for (external_id, id) in &existing {
        if seen.contains(external_id.as_str()) {
            continue;
        }
        let mut delete_by = DeleteBy::new(
            query([("_id", json!(id.to_string()))]),
            InteractionProps::root(),
        );
        delete_by.limit = 1;
        service.delete_by(dashboards, delete_by).await?;
    }
    Ok(BiSyncResult {
        dashboard_count: seen.len(),
        matched_table_count: matched_tables.len(),
        error: None,
    })
}

/// The tool, as its read reads it.
#[derive(Debug, Clone)]
struct Connection {
    id: Uuid,
    project_id: Uuid,
    tool: Option<String>,
    base_url: String,
    credentials: String,
    /// What its reader kept so the next read reads less (`readBiReadState(...).powerBi`).
    power_bi_state: Option<Value>,
}

async fn read_connection(
    service: &PgService,
    connection_id: Uuid,
) -> Result<Option<Connection>, DbError> {
    let found = service
        .find_by(
            table("DataBiConnection")?,
            query([("_id", json!(connection_id.to_string()))]),
            Some(&query([
                ("_id", json!(true)),
                ("projectId", json!(true)),
                ("tool", json!(true)),
                ("baseUrl", json!(true)),
                ("credentials", json!(true)),
                ("readState", json!(true)),
            ])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    Ok(found.first().and_then(|found| {
        let power_bi_state = found
            .get("readState")
            .and_then(Value::as_object)
            .and_then(|state| state.get("powerBi"))
            .filter(|state| state.is_object())
            .cloned();
        Some(Connection {
            id: row::id(found, "_id")?,
            project_id: row::id(found, "projectId")?,
            tool: row::text(found, "tool").map(str::to_string),
            base_url: row::text(found, "baseUrl").unwrap_or_default().to_string(),
            credentials: row::text(found, "credentials")
                .unwrap_or_default()
                .to_string(),
            power_bi_state,
        })
    }))
}

/// The read itself, and all that is kept of it: why it failed, in words, where it did.
async fn read_and_keep(
    service: &PgService,
    pool: &PgPool,
    transport: &dyn ConnectorTransport,
    connection: &Connection,
    now: DateTime<Utc>,
) -> Result<BiSyncResult, String> {
    let tool = connection
        .tool
        .as_deref()
        .filter(|tool| DATA_BI_TOOLS.contains(tool))
        .ok_or_else(|| "This BI tool is not one OneUptime reads.".to_string())?;
    let credentials: Map<String, Value> = if connection.credentials.is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(&connection.credentials) {
            Ok(Value::Object(credentials)) => credentials,
            Ok(_) => Map::new(),
            Err(_) => return Err("The credentials are not JSON.".to_string()),
        }
    };
    let input = BiReadInput {
        base_url: &connection.base_url,
        credentials: &credentials,
        transport,
    };
    let dashboards: Vec<BiDashboardRead> = read_bi_tool(tool, &input)
        .await?
        .into_iter()
        .take(MAX_BI_DASHBOARDS)
        .collect();
    let failed = |error: DbError| error.to_string();
    let catalog = read_bi_catalog(pool, connection.project_id)
        .await
        .map_err(failed)?;
    let kept = KeptTool {
        connection_id: connection.id,
        project_id: connection.project_id,
        tool,
    };
    let result = keep_dashboards(service, kept, &dashboards, &catalog)
        .await
        .map_err(failed)?;
    // Why its dashboards are, or are not, on watched tables: what Tables Matched says next to it.
    let tables: Vec<_> = dashboards
        .iter()
        .map(|dashboard| dashboard.tables.clone())
        .collect();
    let summary = summarize_bi_lineage(&tables, &catalog, None, None);
    // What this read kept so the next one reads less: these tools keep nothing of their own.
    let read_state = connection
        .power_bi_state
        .clone()
        .map_or(Value::Null, |state| json!({ "powerBi": state }));
    let data = Map::from_iter([
        ("lastSyncedAt".to_string(), json!(iso(now))),
        ("lastSyncError".to_string(), json!("")),
        (
            "lastSyncWarning".to_string(),
            json!(warning_text(&[], &connection.credentials)),
        ),
        ("dashboardCount".to_string(), json!(result.dashboard_count)),
        (
            "matchedTableCount".to_string(),
            json!(result.matched_table_count),
        ),
        ("lineageSummary".to_string(), summary),
        ("readState".to_string(), read_state),
    ]);
    service
        .update_by(
            table("DataBiConnection").map_err(failed)?,
            UpdateBy::by_id(connection.id, data, InteractionProps::root()),
        )
        .await
        .map_err(failed)?;
    Ok(result)
}

/// Reads one tool and keeps what it says (`DataBiSync.syncConnection`): what the read did, or why
/// it failed, kept on the tool either way.
pub async fn sync_bi_connection(
    service: &PgService,
    pool: &PgPool,
    transport: &dyn ConnectorTransport,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<BiSyncResult, DbError> {
    let Some(connection) = read_connection(service, connection_id).await? else {
        return Ok(BiSyncResult::failed("No such BI tool.".to_string()));
    };
    match read_and_keep(service, pool, transport, &connection, now).await {
        Ok(result) => Ok(result),
        Err(error) => {
            let secrets = secrets_of(&connection.credentials);
            let message = clamp_utf16(&sanitize_error_message(&error, &secrets), MAX_ERROR_LENGTH)
                .into_owned();
            let data = Map::from_iter([
                ("lastSyncedAt".to_string(), json!(iso(now))),
                ("lastSyncError".to_string(), json!(message)),
            ]);
            service
                .update_by(
                    table("DataBiConnection")?,
                    UpdateBy::by_id(connection.id, data, InteractionProps::root()),
                )
                .await?;
            Ok(BiSyncResult::failed(message))
        }
    }
}

/// Every enabled tool, a few at a time (`DataBiSync.syncAll`): one that fails never stops the
/// others. How many were read, each whether or not its read failed.
pub async fn sync_all_bi_connections(
    service: &PgService,
    pool: &PgPool,
    transport: &dyn ConnectorTransport,
    now: DateTime<Utc>,
) -> Result<usize, DbError> {
    let connections: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataBiConnection"
           WHERE "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT $1"#,
    )
    .bind(MAX_CONNECTIONS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let next = AtomicUsize::new(0);
    let read_next = || async {
        let mut read = 0;
        while let Some(connection) = connections.get(next.fetch_add(1, Ordering::SeqCst)) {
            match sync_bi_connection(service, pool, transport, *connection, now).await {
                Ok(_) => read += 1,
                Err(error) => tracing::error!(
                    "Data Observability: reading BI tool {connection} failed: {error}"
                ),
            }
        }
        read
    };
    let readers = MAX_TOOLS_READ_AT_ONCE.min(connections.len());
    let counts = futures::future::join_all((0..readers).map(|_| read_next())).await;
    Ok(counts.into_iter().sum())
}
