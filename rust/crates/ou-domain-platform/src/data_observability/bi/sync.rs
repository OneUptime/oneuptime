//! A BI tool's dashboards, read and kept (Node's `Bi/DataBiSync.ts`, at `9d77202ce4e`).
//!
//! Every hour, and when someone asks, each enabled BI tool's dashboards are read with its own
//! credentials ([`super::connectors`]), the tables behind each are matched to watched tables
//! ([`super::matching`]), and the tool's dashboards are made to match what it says: new ones made,
//! changed ones updated, gone ones deleted. A read that fails keeps the dashboards of the last one
//! and says why on the tool, never with its credentials.
//!
//! Where the tool says (Power BI), each dashboard also keeps its views - the hours read now added
//! to its ledger ([`super::usage`]), the range of hours read kept on the tool after the dashboards
//! are - and the latest refreshes of its data. Views or refreshes that could not be read leave the
//! dashboards' as they were, and the tool says why as a warning, not an error: its dashboards were
//! read. The tool also keeps the datasets whose latest finished refresh failed, until a later one
//! completes (`DataBiRefreshAlert`), and what lets the next read read less (`readState`).

use crate::data_observability::bi::connectors::{
    read_bi_tool, BiDashboardRead, BiReadInput, MAX_BI_DASHBOARDS,
};
use crate::data_observability::bi::matching::{match_bi_tables, BiAsset, BiCatalog, BiStore};
use crate::data_observability::bi::power_bi_activity::PowerBiUsageCursor;
use crate::data_observability::bi::power_bi_scanner::PowerBiScanTiming;
use crate::data_observability::bi::request_error::BiToolReadError;
use crate::data_observability::bi::summary::summarize_bi_lineage;
use crate::data_observability::bi::usage::{
    group_bi_view_tallies, merge_bi_usage, read_bi_usage_ledger, summarize_bi_usage, BiUsageRead,
    BiViewTally,
};
use crate::data_observability::bi_lineage::DashboardUpstream;
use crate::data_observability::bi_refresh::{
    get_data_dashboard_refresh_time, get_next_failed_refreshes, read_data_bi_failed_refreshes,
    DataBiFailedRefresh, DataBiRefreshStatus, DataDashboardRefreshHistory,
};
use crate::data_observability::database_agents::read_target;
use crate::data_observability::js::{clamp_utf16, date_parse};
use crate::data_observability::read_scope::{db, iso, query, row, table};
use chrono::{DateTime, Utc};
use ou_data_source_reader::secrets::{connection_secrets, sanitize_error_message};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::trial_features::{TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_runtime::job_failures::one_failed;
use ou_security_connectors::ConnectorTransport;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

/// How many tools the hourly read reads at once (`MAX_TOOLS_READ_AT_ONCE`).
pub const MAX_TOOLS_READ_AT_ONCE: usize = 4;
const MAX_ERROR_LENGTH: usize = 500;
const MAX_WARNING_LENGTH: usize = 1_000;
const MAX_STORES: i64 = 1_000;
const MAX_ASSETS: i64 = 50_000;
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

/// A dashboard's views, as its columns keep them (`getUsageFields`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageFields {
    /// Merged view ledger JSON.
    pub usage_ledger: Value,
    /// Total views in the 28-day window.
    pub view_count: u64,
    /// Distinct viewers in the 28-day window.
    pub viewer_count: usize,
    /// Latest view timestamp in the 28-day window.
    pub last_viewed_at: Option<DateTime<Utc>>,
    /// Summary JSON (`daily` and `topViewers`).
    pub usage_summary: Value,
}

/// Computes a dashboard's usage columns (`getUsageFields`).
pub fn get_usage_fields(
    ledger: Option<&Value>,
    usage: &BiUsageRead,
    tallies: &[BiViewTally],
    now: DateTime<Utc>,
) -> UsageFields {
    let merged = merge_bi_usage(&read_bi_usage_ledger(ledger), usage, tallies, now);
    let summary = summarize_bi_usage(&merged, now);
    UsageFields {
        usage_ledger: merged.to_json(),
        view_count: summary.view_count,
        viewer_count: summary.viewer_count,
        last_viewed_at: summary.last_viewed_at,
        usage_summary: summary.summary.to_json(),
    }
}

/// A dashboard's refreshes, as its columns keep them (`getRefreshFields`): all `None` when it has
/// none.
#[derive(Debug, Clone, PartialEq)]
pub struct RefreshFields {
    /// Latest refresh status.
    pub last_refresh_status: Option<DataBiRefreshStatus>,
    /// Latest refresh time.
    pub last_refresh_at: Option<DateTime<Utc>>,
    /// Full refresh history JSON.
    pub refresh_history: Option<Value>,
}

/// Computes a dashboard's refresh columns (`getRefreshFields`).
pub fn get_refresh_fields(refresh: Option<&DataDashboardRefreshHistory>) -> RefreshFields {
    let last = refresh.and_then(|history| history.last.as_ref());
    let at = get_data_dashboard_refresh_time(last)
        .and_then(date_parse)
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    RefreshFields {
        last_refresh_status: last.map(|item| item.status),
        last_refresh_at: at,
        refresh_history: refresh.map(DataDashboardRefreshHistory::to_json),
    }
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
    usage: Option<&BiUsageRead>,
    now: DateTime<Utc>,
) -> Result<BiSyncResult, DbError> {
    let dashboards = table("DataDashboard")?;
    let limit = u32::try_from(MAX_BI_DASHBOARDS + 500).unwrap_or(u32::MAX);
    let mut select = query([("_id", json!(true)), ("externalId", json!(true))]);
    if usage.is_some() {
        select.insert("usageLedger".to_string(), json!(true));
    }
    let existing: Vec<(String, Uuid, Option<Value>)> = service
        .find_by(
            dashboards,
            query([("dataBiConnectionId", json!(kept.connection_id.to_string()))]),
            Some(&select),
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
                found.get("usageLedger").cloned(),
            ))
        })
        .collect();
    // The last of the same id is the one updated, as a Map built from them keeps it.
    let by_external_id: HashMap<&str, (Uuid, Option<&Value>)> = existing
        .iter()
        .map(|(external_id, id, ledger)| (external_id.as_str(), (*id, ledger.as_ref())))
        .collect();
    let tallies: HashMap<String, Vec<BiViewTally>> = usage
        .map(|u| group_bi_view_tallies(&u.tallies))
        .unwrap_or_default();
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
        let known = by_external_id.get(dashboard.external_id.as_str()).copied();
        // Views and refreshes are written only when they were read: else they stay as they were.
        let usage_fields = usage.map(|u| {
            let item_tallies = tallies
                .get(&dashboard.external_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            get_usage_fields(known.and_then(|(_, ledger)| ledger), u, item_tallies, now)
        });
        let refresh_fields = dashboard
            .refresh
            .as_ref()
            .map(|inner| get_refresh_fields(inner.as_ref()));

        if let Some((known_id, _)) = known {
            if let Some(uf) = usage_fields {
                fields.insert("usageLedger".to_string(), uf.usage_ledger);
                fields.insert("viewCount".to_string(), json!(uf.view_count));
                fields.insert("viewerCount".to_string(), json!(uf.viewer_count));
                fields.insert(
                    "lastViewedAt".to_string(),
                    uf.last_viewed_at.map_or(Value::Null, |at| json!(iso(at))),
                );
                fields.insert("usageSummary".to_string(), uf.usage_summary);
            }
            if let Some(rf) = refresh_fields {
                fields.insert(
                    "lastRefreshStatus".to_string(),
                    rf.last_refresh_status
                        .map_or(Value::Null, |status| json!(status.as_str())),
                );
                fields.insert(
                    "lastRefreshAt".to_string(),
                    rf.last_refresh_at.map_or(Value::Null, |at| json!(iso(at))),
                );
                fields.insert(
                    "refreshHistory".to_string(),
                    rf.refresh_history.unwrap_or(Value::Null),
                );
            }
            service
                .update_by(
                    dashboards,
                    UpdateBy::by_id(known_id, fields, InteractionProps::root()),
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
        if let Some(uf) = usage_fields {
            fields.insert("usageLedger".to_string(), uf.usage_ledger);
            fields.insert("viewCount".to_string(), json!(uf.view_count));
            fields.insert("viewerCount".to_string(), json!(uf.viewer_count));
            fields.insert("usageSummary".to_string(), uf.usage_summary);
            if let Some(at) = uf.last_viewed_at {
                fields.insert("lastViewedAt".to_string(), json!(iso(at)));
            }
        }
        if let Some(rf) = refresh_fields {
            if let Some(history) = rf.refresh_history {
                fields.insert("refreshHistory".to_string(), history);
                if let Some(status) = rf.last_refresh_status {
                    fields.insert("lastRefreshStatus".to_string(), json!(status.as_str()));
                }
                if let Some(at) = rf.last_refresh_at {
                    fields.insert("lastRefreshAt".to_string(), json!(iso(at)));
                }
            }
        }
        service
            .create_with(dashboards, CreateBy::new(fields, InteractionProps::root()))
            .await?;
    }
    // Every dashboard the tool no longer says, each of them.
    for (external_id, id, _) in &existing {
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
    usage_read_from: Option<DateTime<Utc>>,
    usage_read_until: Option<DateTime<Utc>>,
    failed_refreshes: Option<Value>,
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
                ("usageReadFrom", json!(true)),
                ("usageReadUntil", json!(true)),
                ("failedRefreshes", json!(true)),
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
            usage_read_from: row::time(found, "usageReadFrom"),
            usage_read_until: row::time(found, "usageReadUntil"),
            failed_refreshes: found.get("failedRefreshes").cloned(),
            power_bi_state,
        })
    }))
}

fn write_bi_read_state(power_bi: Option<Value>) -> Value {
    power_bi.map_or(Value::Null, |state| json!({ "powerBi": state }))
}

/// The read itself, and all that is kept of it: why it failed (and any state kept despite failure)
/// where it did.
async fn read_and_keep(
    service: &PgService,
    pool: &PgPool,
    transport: &dyn ConnectorTransport,
    connection: &Connection,
    now: DateTime<Utc>,
    is_scheduled: bool,
    timing: Option<&dyn PowerBiScanTiming>,
) -> Result<BiSyncResult, BiToolReadError> {
    let tool = connection
        .tool
        .as_deref()
        .filter(|tool| DATA_BI_TOOLS.contains(tool))
        .ok_or_else(|| {
            BiToolReadError::Message("This BI tool is not one OneUptime reads.".to_string())
        })?;
    let credentials: Map<String, Value> = if connection.credentials.is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(&connection.credentials) {
            Ok(Value::Object(credentials)) => credentials,
            Ok(_) => Map::new(),
            Err(_) => {
                return Err(BiToolReadError::Message(
                    "The credentials are not JSON.".to_string(),
                ));
            }
        }
    };
    let input = BiReadInput {
        base_url: &connection.base_url,
        credentials: &credentials,
        transport,
        usage_cursor: PowerBiUsageCursor {
            from: connection.usage_read_from,
            until: connection.usage_read_until,
        },
        read_state: connection.power_bi_state.as_ref(),
        is_scheduled,
        now,
        timing,
    };
    let read = read_bi_tool(tool, &input).await?;
    let dashboards: Vec<BiDashboardRead> = read
        .dashboards
        .into_iter()
        .take(MAX_BI_DASHBOARDS)
        .collect();
    let failed = |error: DbError| BiToolReadError::Message(error.to_string());
    let catalog = read_bi_catalog(pool, connection.project_id)
        .await
        .map_err(failed)?;
    let kept = KeptTool {
        connection_id: connection.id,
        project_id: connection.project_id,
        tool,
    };
    let result = keep_dashboards(
        service,
        kept,
        &dashboards,
        &catalog,
        read.usage.as_ref(),
        now,
    )
    .await
    .map_err(failed)?;
    // Why its dashboards are, or are not, on watched tables: what Tables Matched says next to it.
    let tables: Vec<_> = dashboards
        .iter()
        .map(|dashboard| dashboard.tables.clone())
        .collect();
    let summary = summarize_bi_lineage(&tables, &catalog, read.sources, read.dataset_facts);
    // Where the tool says (Power BI): the datasets failing now, by what was read.
    let failed_refreshes: Option<Vec<DataBiFailedRefresh>> =
        read.datasets.as_deref().map(|datasets| {
            let previous = read_data_bi_failed_refreshes(connection.failed_refreshes.as_ref());
            get_next_failed_refreshes(&previous, datasets, now)
        });
    // What this read kept so the next one reads less: kept only when it read.
    let next_power_bi_state = match read.read_state {
        Some(next) => next,
        None => connection.power_bi_state.clone(),
    };
    let mut data = Map::from_iter([
        ("lastSyncedAt".to_string(), json!(iso(now))),
        ("lastSyncError".to_string(), json!("")),
        (
            "lastSyncWarning".to_string(),
            json!(warning_text(&read.warnings, &connection.credentials)),
        ),
        ("dashboardCount".to_string(), json!(result.dashboard_count)),
        (
            "matchedTableCount".to_string(),
            json!(result.matched_table_count),
        ),
        ("lineageSummary".to_string(), summary),
        (
            "readState".to_string(),
            write_bi_read_state(next_power_bi_state),
        ),
    ]);
    // The hours of views read are kept once every dashboard holds them.
    if let Some(usage) = &read.usage {
        data.insert("usageReadFrom".to_string(), json!(usage.range.from));
        data.insert("usageReadUntil".to_string(), json!(usage.range.until));
    }
    if let Some(failed_list) = failed_refreshes {
        // None failing is kept as none, so the five-minute check skips the tool.
        let value = if failed_list.is_empty() {
            Value::Null
        } else {
            Value::Array(
                failed_list
                    .iter()
                    .map(DataBiFailedRefresh::to_json)
                    .collect(),
            )
        };
        data.insert("failedRefreshes".to_string(), value);
    }
    service
        .update_by(
            table("DataBiConnection").map_err(failed)?,
            UpdateBy::by_id(connection.id, data, InteractionProps::root()),
        )
        .await
        .map_err(failed)?;
    Ok(result)
}

/// What the tools are read with.
#[derive(Clone, Copy)]
pub struct BiReads<'a> {
    pub service: &'a PgService,
    pub pool: &'a PgPool,
    /// The way out to the tools.
    pub transport: &'a dyn ConnectorTransport,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`).
    pub trial_gate: &'a dyn TrialFeatureGate,
}

impl fmt::Debug for BiReads<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BiReads").finish_non_exhaustive()
    }
}

/// Reads one tool and keeps what it says (`DataBiSync.syncConnection`): what the read did, or why
/// it failed, kept on the tool either way.
pub async fn sync_bi_connection(
    reads: BiReads<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<BiSyncResult, DbError> {
    sync_bi_connection_with_options(reads, connection_id, now, false, None).await
}

/// Reads one tool with scheduling and scan-timing options (`DataBiSync.syncConnection`).
pub async fn sync_bi_connection_with_options(
    reads: BiReads<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
    is_scheduled: bool,
    timing: Option<&dyn PowerBiScanTiming>,
) -> Result<BiSyncResult, DbError> {
    let BiReads {
        service,
        pool,
        transport,
        trial_gate,
    } = reads;
    let Some(connection) = read_connection(service, connection_id).await? else {
        return Ok(BiSyncResult::failed("No such BI tool.".to_string()));
    };
    // A tool saved before a card was asked for is not read without one, and its page says why.
    let may_read = trial_gate
        .may_use(&connection.project_id.to_string())
        .await?;
    let read = if may_read {
        read_and_keep(
            service,
            pool,
            transport,
            &connection,
            now,
            is_scheduled,
            timing,
        )
        .await
    } else {
        let why = TrialHeldBackFeature::BiConnections.held_back_message();
        Err(BiToolReadError::Message(why))
    };
    match read {
        Ok(result) => Ok(result),
        Err(error) => {
            let (raw_message, kept_state) = match error {
                BiToolReadError::Message(message) => (message, None),
                BiToolReadError::KeptState {
                    message,
                    read_state,
                } => (message, Some(read_state)),
            };
            let secrets = secrets_of(&connection.credentials);
            let message = clamp_utf16(
                &sanitize_error_message(&raw_message, &secrets),
                MAX_ERROR_LENGTH,
            )
            .into_owned();
            let mut data = Map::from_iter([
                ("lastSyncedAt".to_string(), json!(iso(now))),
                ("lastSyncError".to_string(), json!(message)),
            ]);
            // A read with nothing to show yet, but scans the next read picks up (#9697): what it
            // kept, so the next read does not start over.
            if let Some(read_state) = kept_state {
                data.insert("readState".to_string(), write_bi_read_state(read_state));
            }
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
/// others. The one read longest ago comes first, so what a run has no time for is what the next
/// begins with. How many were read, each whether or not its read failed.
pub async fn sync_all_bi_connections(
    reads: BiReads<'_>,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<usize, DbError> {
    let connections: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataBiConnection"
           WHERE "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "lastSyncedAt" ASC NULLS FIRST, "createdAt" ASC, "_id" ASC"#,
    )
    .fetch_all(reads.pool)
    .await
    .map_err(db)?;
    let next = AtomicUsize::new(0);
    let read_next = || async {
        let mut read = 0;
        while !deadline.has_passed() {
            let Some(connection) = connections.get(next.fetch_add(1, Ordering::SeqCst)) else {
                break;
            };
            match sync_bi_connection_with_options(reads, *connection, now, true, None).await {
                Ok(_) => read += 1,
                Err(error) => {
                    tracing::error!(
                        "Data Observability: reading BI tool {connection} failed: {error}"
                    );
                    one_failed("BI tools", &error);
                }
            }
        }
        read
    };
    let readers = MAX_TOOLS_READ_AT_ONCE.min(connections.len());
    let counts = futures::future::join_all((0..readers).map(|_| read_next())).await;
    let left = connections
        .len()
        .saturating_sub(next.load(Ordering::SeqCst));
    if left > 0 {
        tracing::warn!(
            "DataObservability:SyncBiDashboards: {left} of {} BI tools are left for the next run",
            connections.len()
        );
    }
    Ok(counts.into_iter().sum())
}
