//! Each BI tool's dashboards, and the tables behind them (Node's `Bi/BiConnectors.ts`, at
//! `9d77202ce4e`): one reader per tool, over its own API, with credentials that may read its
//! dashboards and what they query.
//!
//! - Metabase: an API key (or a user and password). Every table it knows, every dashboard, and
//!   each card's table, or the tables its native SQL names.
//! - Superset: a user and password. Every dashboard, and the datasets each one charts: a table,
//!   or a virtual dataset's SQL.
//! - Tableau: a personal access token. The Metadata API names each dashboard's upstream tables.
//! - Looker: an API client ID and secret. Each dashboard's tiles query an explore, whose base
//!   view's `sql_table_name` is the table.
//! - Power BI: a service principal allowed to use the admin APIs. A scan of the workspaces says
//!   each dataset's tables, from their Power Query sources; a report charts its dataset, and a
//!   dashboard its tiles'. Each also says how often it is viewed, from the activity log, and how
//!   fresh its datasets are, from their refreshes.
//! - Hightouch: an API key. Each sync's model is a table, or SQL naming them.
//! - Census: a workspace API key. Each sync's source is a table.
//!
//! A reverse ETL tool's sync is read as one more thing that depends on a table: its name says
//! where the rows go. Only names and links are read, never a row.

use crate::data_observability::bi::matching::{
    build_bi_dashboard_upstream, collect_bi_sources, named_bi_table_source, BiSourceRead,
};
use crate::data_observability::bi::power_bi_activity::{
    read_power_bi_usage, PowerBiGetter, PowerBiUsageCursor,
};
use crate::data_observability::bi::power_bi_dataflows::{
    read_power_bi_dataflows, DataflowExporter, DataflowsToRead, PowerBiDataflowDefinition,
};
use crate::data_observability::bi::power_bi_read_state::{
    get_power_bi_pick_ups, get_power_bi_workspaces_to_scan, merge_power_bi_workspaces,
    plan_power_bi_scan, read_power_bi_read_state, write_power_bi_read_state, PowerBiReadState,
    PowerBiScanMerge, WorkspacesToScanInput, POWER_BI_READ_STATE_VERSION,
};
use crate::data_observability::bi::power_bi_refreshes::{
    combine_refresh_histories, read_power_bi_refreshes, PowerBiRefreshTarget,
};
use crate::data_observability::bi::power_bi_scan::{
    compose_power_bi_scan, get_charted_dataflow_entities, get_power_bi_dataset_facts,
    get_power_bi_tables, get_power_bi_upstream, index_workspace_dataflows,
    read_power_bi_workspaces, PowerBiDataset, PowerBiScanRead, PowerBiWorkspaceRead,
};
use crate::data_observability::bi::power_bi_scanner::{
    describe_running_scans, describe_unscanned_workspaces, list_power_bi_workspaces,
    run_power_bi_scans, settle_power_bi_scans, PowerBiScanOutcome, PowerBiScanTiming,
    PowerBiScannerApi, RealScanTiming, POWER_BI_ASKED_SCAN_WAIT_IN_MS,
    POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
};
use crate::data_observability::bi::request_error::{
    parse_retry_after_ms, BiRequestError, BiToolReadError,
};
use crate::data_observability::bi::tables::{
    read_qualified_name, read_sql_tables, unique_tables, BiTableDefaults, BiTableRef,
    MAX_BI_NAME_LENGTH,
};
use crate::data_observability::bi::usage::BiUsageRead;
use crate::data_observability::bi_lineage::{BiSource, DashboardDataset, DashboardUpstream};
use crate::data_observability::bi_refresh::{DataBiDatasetRead, DataDashboardRefreshHistory};
use crate::data_observability::js::{clamp_utf16, date_parse, is_falsy, js_trim};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use http::Method;
use ou_sandbox::js::value::number_to_js_string;
use ou_security_connectors::{ConnectorTransport, HttpBody, HttpRequest};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// The most dashboards read from one tool.
pub const MAX_BI_DASHBOARDS: usize = 2_000;
/// How long one request to a tool may take (`REQUEST_TIMEOUT_IN_MS`).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POWER_BI_API: &str = "https://api.powerbi.com/v1.0/myorg";
const HIGHTOUCH_API: &str = "https://api.hightouch.com/api/v1";
const HIGHTOUCH_PAGE_SIZE: usize = 100;
const CENSUS_API: &str = "https://app.getcensus.com/api/v1";
const CENSUS_EU_API: &str = "https://app-eu.getcensus.com/api/v1";
const CENSUS_PAGE_SIZE: usize = 100;
const REVERSE_ETL_FOLDER: &str = "Reverse ETL";
const TABLEAU_API_VERSION: &str = "3.19";
const TABLEAU_DASHBOARDS_QUERY: &str = "query OneUptimeDashboards($after: String) {
  dashboardsConnection(first: 100, after: $after) {
    nodes {
      luid
      name
      path
      updatedAt
      workbook { name projectName owner { name } }
      upstreamTables { name schema fullName database { name connectionType } }
    }
    pageInfo { hasNextPage endCursor }
  }
}";

/// `encodeURIComponent`'s set: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

fn encode(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// One dashboard as its tool says it (`BiDashboardRead`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BiDashboardRead {
    /// Its id in the tool.
    pub external_id: String,
    /// Its name.
    pub name: String,
    /// Where it is.
    pub url: Option<String>,
    /// Its folder.
    pub folder: Option<String>,
    /// Its owner.
    pub owner: Option<String>,
    /// When it last changed.
    pub changed_at: Option<DateTime<Utc>>,
    /// The tables it reads.
    pub tables: Vec<BiTableRef>,
    /// The refreshes of the data it charts, where its tool says (Power BI): `None` when not read
    /// (keep what was read before), `Some(None)` when it has none, `Some(Some(h))` when read.
    pub refresh: Option<Option<DataDashboardRefreshHistory>>,
    /// What it is built on, where its tool says.
    pub upstream: Option<DashboardUpstream>,
}

/// What a tool says (`BiToolRead`): its dashboards, the views read with them, what could not be
/// read, its datasets and sources, and what its reader keeps so the next read reads less.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BiToolRead {
    /// The dashboards read.
    pub dashboards: Vec<BiDashboardRead>,
    /// The views read this time, where the tool says (Power BI); `None` otherwise.
    pub usage: Option<BiUsageRead>,
    /// What was not read while the dashboards were: views, refreshes or scans.
    pub warnings: Vec<String>,
    /// The datasets behind its dashboards, each with its refreshes (Power BI).
    pub datasets: Option<Vec<DataBiDatasetRead>>,
    /// What the tool said of those datasets' tables (Power BI).
    pub dataset_facts: Option<Value>,
    /// Where those datasets' data comes from (Power BI).
    pub sources: Option<Vec<BiSourceRead>>,
    /// What the reader keeps so its next read reads less (Power BI): `None` for tools that keep
    /// nothing, `Some(None)` to clear kept state, `Some(Some(v))` to keep `v`.
    pub read_state: Option<Option<Value>>,
}

impl BiToolRead {
    /// Wraps dashboards from a tool that reports no usage, warnings, datasets or read state.
    pub fn dashboards_only(dashboards: Vec<BiDashboardRead>) -> Self {
        Self {
            dashboards,
            ..Self::default()
        }
    }
}

/// What a tool's reader is handed (`BiReadInput`).
pub struct BiReadInput<'a> {
    /// The tool's own address; none for those read from their makers' APIs.
    pub base_url: &'a str,
    /// Its credentials.
    pub credentials: &'a Map<String, Value>,
    /// How its requests go: over the egress guard (`DataSourceHttpFetch`), or a test's fake tool.
    pub transport: &'a dyn ConnectorTransport,
    /// The hours of views read already (Power BI): the read goes on from them.
    pub usage_cursor: PowerBiUsageCursor,
    /// What the last read kept (Power BI's workspaces and dataflows): this one reads less for it.
    pub read_state: Option<&'a Value>,
    /// The hourly read, not one someone asked for (Read Now).
    pub is_scheduled: bool,
    /// The time of this read.
    pub now: DateTime<Utc>,
    /// How the Power BI scanner waits and reads the clock; real wall clock when `None`.
    pub timing: Option<&'a dyn PowerBiScanTiming>,
}

#[cfg(test)]
impl<'a> BiReadInput<'a> {
    /// Minimal input for a tool read without Power BI cursor, state or custom timing.
    pub fn basic(
        base_url: &'a str,
        credentials: &'a Map<String, Value>,
        transport: &'a dyn ConnectorTransport,
    ) -> Self {
        Self {
            base_url,
            credentials,
            transport,
            usage_cursor: PowerBiUsageCursor::default(),
            read_state: None,
            is_scheduled: false,
            now: Utc::now(),
            timing: None,
        }
    }
}

impl std::fmt::Debug for BiReadInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BiReadInput")
            .field("base_url", &self.base_url)
            .field("is_scheduled", &self.is_scheduled)
            .finish_non_exhaustive()
    }
}

/// `readText`: a string or a number, trimmed and cut; empty for anything else.
fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => return String::new(),
    };
    clamp_utf16(js_trim(&text), max_length).into_owned()
}

fn text(value: Option<&Value>) -> String {
    read_text(value, MAX_BI_NAME_LENGTH)
}

fn some(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn array(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `readDate`: a time a string or a number names.
fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let millis = match value? {
        Value::String(text) => date_parse(text)?,
        // `new Date(ms)`: none past JavaScript's range of times.
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| ms.is_finite() && ms.abs() <= 8.64e15)?
            .trunc() as i64,
        _ => return None,
    };
    DateTime::<Utc>::from_timestamp_millis(millis)
}

fn require_text(credentials: &Map<String, Value>, key: &str, tool: &str) -> Result<String, String> {
    let value = read_text(credentials.get(key), 4_096);
    if value.is_empty() {
        return Err(format!("The {tool} credentials need \"{key}\"."));
    }
    Ok(value)
}

/// What a request carries: text, or a form.
enum Body {
    Text(String),
    Form(Vec<(String, String)>),
}

/// One JSON request to a tool (`requestJson`): its body, or a [`BiRequestError`] naming the tool,
/// status, and `Retry-After` wait where it named one.
async fn request_json_bi(
    transport: &dyn ConnectorTransport,
    tool: &str,
    method: Method,
    url: String,
    headers: &[(&str, String)],
    body: Option<Body>,
    now_ms: i64,
) -> Result<Value, BiRequestError> {
    let mut request =
        HttpRequest::new(method, url, REQUEST_TIMEOUT).header("Accept", "application/json");
    for (name, value) in headers {
        request = request.header(name, value.clone());
    }
    request.body = body.map(|body| match body {
        Body::Text(text) => HttpBody::Text(text),
        Body::Form(fields) => HttpBody::Form(fields),
    });
    let response = transport
        .send(request)
        .await
        .map_err(|error| BiRequestError::unanswered(error.message))?;
    let parsed: Option<Value> = serde_json::from_str(&response.body_text).ok();
    if response.status >= 400 {
        let body = object(parsed.as_ref());
        let message = [
            read_text(body.get("message"), 300),
            read_text(body.get("error_description"), 300),
            read_text(object(body.get("error")).get("message"), 300),
            read_text(body.get("error"), 300),
        ]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| clamp_utf16(&response.body_text, 200).into_owned());
        let retry_after_ms = response
            .header("retry-after")
            .and_then(|header| parse_retry_after_ms(header, now_ms));
        return Err(BiRequestError::answered(
            format!("{tool} answered {}: {message}", response.status),
            response.status,
            retry_after_ms,
        ));
    }
    // A file's JSON can start with a byte order mark.
    if parsed.is_none() {
        if let Some(rest) = response.body_text.strip_prefix('\u{FEFF}') {
            return Ok(serde_json::from_str(rest).unwrap_or(Value::Null));
        }
    }
    Ok(parsed.unwrap_or(Value::Null))
}

/// One JSON request to a tool (`requestJson`): its body, or an error naming the tool and status.
/// Whatever its status, the answer is read; one of 400 or more is the tool's refusal.
async fn request_json(
    transport: &dyn ConnectorTransport,
    tool: &str,
    method: Method,
    url: String,
    headers: &[(&str, String)],
    body: Option<Body>,
) -> Result<Value, String> {
    request_json_bi(
        transport,
        tool,
        method,
        url,
        headers,
        body,
        Utc::now().timestamp_millis(),
    )
    .await
    .map_err(|error| error.message)
}

/// Newer versions wrap lists in `{ data }`.
fn list_of(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        _ => array(value.get("data")),
    }
}

/// The database a Metabase database's details name: its dbname, db, catalog or project.
fn metabase_database(database: &Map<String, Value>) -> Option<String> {
    let details = object(database.get("details"));
    ["dbname", "db", "catalog", "project-id"]
        .iter()
        .map(|key| text(details.get(*key)))
        .chain(std::iter::once(text(database.get("name"))))
        .find(|name| !name.is_empty())
}

/// A database Metabase knows.
#[derive(Debug, Clone, Default)]
struct MetabaseDatabase {
    database: Option<String>,
    engine: Option<String>,
    host: Option<String>,
}

/// `MetabaseConnector.read`.
pub async fn read_metabase(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let tool = "Metabase";
    let base = input.base_url;
    let api_key = read_text(input.credentials.get("apiKey"), 4_096);
    let header = if api_key.is_empty() {
        let body = json!({
            "username": require_text(input.credentials, "username", tool)?,
            "password": require_text(input.credentials, "password", tool)?,
        });
        let session = request_json(
            input.transport,
            tool,
            Method::POST,
            format!("{base}/api/session"),
            &[("Content-Type", "application/json".to_string())],
            Some(Body::Text(body.to_string())),
        )
        .await?;
        ("X-Metabase-Session", read_text(session.get("id"), 200))
    } else {
        ("x-api-key", api_key)
    };
    let get = |path: String| {
        let header = header.clone();
        async move {
            request_json(
                input.transport,
                tool,
                Method::GET,
                format!("{base}{path}"),
                &[(header.0, header.1)],
                None,
            )
            .await
        }
    };
    let mut databases: HashMap<String, MetabaseDatabase> = HashMap::new();
    for value in list_of(&get("/api/database".to_string()).await?) {
        let database = object(Some(&value));
        databases.insert(
            text(database.get("id")),
            MetabaseDatabase {
                database: metabase_database(&database),
                engine: some(text(database.get("engine"))),
                host: some(text(object(database.get("details")).get("host"))),
            },
        );
    }
    let mut tables: HashMap<String, BiTableRef> = HashMap::new();
    for value in list_of(&get("/api/table".to_string()).await?) {
        let table = object(Some(&value));
        let name = text(table.get("name"));
        if name.is_empty() {
            continue;
        }
        let database = databases
            .get(&text(table.get("db_id")))
            .cloned()
            .unwrap_or_default();
        tables.insert(
            text(table.get("id")),
            BiTableRef {
                database: database.database,
                schema: some(text(table.get("schema"))),
                table: name,
                engine: database.engine,
                host: database.host,
                ..BiTableRef::default()
            },
        );
    }
    let mut collections: HashMap<String, String> = HashMap::new();
    // A key that may not list collections still reads dashboards.
    if let Ok(listed) = get("/api/collection".to_string()).await {
        for value in list_of(&listed) {
            let collection = object(Some(&value));
            collections.insert(text(collection.get("id")), text(collection.get("name")));
        }
    }
    let mut dashboards = Vec::new();
    for value in list_of(&get("/api/dashboard/".to_string()).await?)
        .into_iter()
        .take(MAX_BI_DASHBOARDS)
    {
        let summary = object(Some(&value));
        let id = text(summary.get("id"));
        if id.is_empty() || summary.get("archived") == Some(&Value::Bool(true)) {
            continue;
        }
        let dashboard = object(Some(&get(format!("/api/dashboard/{}", encode(&id))).await?));
        let mut refs: Vec<BiTableRef> = Vec::new();
        let mut card_sources: Vec<BiSource> = Vec::new();
        let cards = array(dashboard.get("dashcards"))
            .into_iter()
            .chain(array(dashboard.get("ordered_cards")));
        for dashcard in cards {
            let card = object(object(Some(&dashcard)).get("card"));
            let query = object(card.get("dataset_query"));
            if let Some(table) = tables.get(&text(card.get("table_id"))) {
                refs.push(table.clone());
            }
            let query_database = databases.get(&text(query.get("database")));
            if let Some(database) = query_database {
                let named = BiTableRef {
                    database: database.database.clone(),
                    engine: database.engine.clone(),
                    host: database.host.clone(),
                    ..BiTableRef::default()
                };
                card_sources.extend(named_bi_table_source(&named));
            }
            let native = read_text(object(query.get("native")).get("query"), 100_000);
            if !native.is_empty() {
                let defaults = query_database.map_or_else(BiTableDefaults::default, |database| {
                    BiTableDefaults {
                        database: database.database.clone(),
                        engine: database.engine.clone(),
                        host: database.host.clone(),
                        is_database_exact: false,
                    }
                });
                refs.extend(read_sql_tables(&native, &defaults));
            }
        }
        let unique = unique_tables(refs);
        let upstream = build_bi_dashboard_upstream(Vec::new(), card_sources, &unique);
        // `dashboard[key] ?? summary[key]`.
        let either = |key: &str| {
            dashboard
                .get(key)
                .filter(|value| !value.is_null())
                .or_else(|| summary.get(key))
        };
        dashboards.push(BiDashboardRead {
            name: some(text(either("name"))).unwrap_or_else(|| format!("Dashboard {id}")),
            url: Some(format!("{base}/dashboard/{}", encode(&id))),
            folder: collections
                .get(&text(either("collection_id")))
                .cloned()
                .filter(|name| !name.is_empty()),
            owner: some(text(object(dashboard.get("creator")).get("common_name")))
                .or_else(|| some(text(object(summary.get("creator")).get("common_name")))),
            changed_at: read_date(either("updated_at")),
            tables: unique,
            refresh: None,
            upstream,
            external_id: id,
        });
    }
    Ok(dashboards)
}

/// `SupersetConnector.read`.
pub async fn read_superset(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let tool = "Superset";
    let base = input.base_url;
    let provider =
        some(text(input.credentials.get("provider"))).unwrap_or_else(|| "db".to_string());
    let body = json!({
        "username": require_text(input.credentials, "username", tool)?,
        "password": require_text(input.credentials, "password", tool)?,
        "provider": provider,
        "refresh": false,
    });
    let login = request_json(
        input.transport,
        tool,
        Method::POST,
        format!("{base}/api/v1/security/login"),
        &[("Content-Type", "application/json".to_string())],
        Some(Body::Text(body.to_string())),
    )
    .await?;
    let authorization = format!("Bearer {}", read_text(login.get("access_token"), 8_192));
    let mut dashboards: Vec<BiDashboardRead> = Vec::new();
    let mut page = 0;
    while dashboards.len() < MAX_BI_DASHBOARDS {
        let q = encode(&format!("(page:{page},page_size:100)"));
        let list = request_json(
            input.transport,
            tool,
            Method::GET,
            format!("{base}/api/v1/dashboard/?q={q}"),
            &[("Authorization", authorization.clone())],
            None,
        )
        .await?;
        let rows = array(list.get("result"));
        for value in &rows {
            let dashboard = object(Some(value));
            let id = text(dashboard.get("id"));
            if id.is_empty() {
                continue;
            }
            let datasets = request_json(
                input.transport,
                tool,
                Method::GET,
                format!("{base}/api/v1/dashboard/{}/datasets", encode(&id)),
                &[("Authorization", authorization.clone())],
                None,
            )
            .await?;
            let mut refs: Vec<BiTableRef> = Vec::new();
            let mut upstream_datasets: Vec<DashboardDataset> = Vec::new();
            let mut seen_datasets: HashSet<String> = HashSet::new();
            for dataset_value in array(datasets.get("result")) {
                let dataset = object(Some(&dataset_value));
                let database = object(dataset.get("database"));
                let defaults = BiTableDefaults {
                    database: some(text(database.get("database_name"))),
                    engine: some(text(database.get("backend"))),
                    ..BiTableDefaults::default()
                };
                let sql = read_text(dataset.get("sql"), 100_000);
                let table_name = text(dataset.get("table_name"));
                let schema_name = some(text(dataset.get("schema")));
                let mut dataset_tables: Vec<BiTableRef> = Vec::new();
                if !sql.is_empty() {
                    dataset_tables.extend(read_sql_tables(&sql, &defaults));
                } else if !table_name.is_empty() {
                    dataset_tables.push(BiTableRef {
                        database: defaults.database.clone(),
                        schema: schema_name.clone(),
                        table: table_name.clone(),
                        engine: defaults.engine.clone(),
                        ..BiTableRef::default()
                    });
                }
                refs.extend(dataset_tables.iter().cloned());
                if table_name.is_empty() {
                    continue;
                }
                let dataset_id = text(dataset.get("id"));
                let workspace = schema_name.clone().or_else(|| defaults.database.clone());
                let key = if dataset_id.is_empty() {
                    format!(
                        "{}|{}",
                        workspace.clone().unwrap_or_default().to_lowercase(),
                        table_name.to_lowercase()
                    )
                } else {
                    format!("superset:{}", dataset_id.to_lowercase())
                };
                if !seen_datasets.insert(key) {
                    continue;
                }
                let base_source = named_bi_table_source(&BiTableRef {
                    database: defaults.database.clone(),
                    engine: defaults.engine.clone(),
                    ..BiTableRef::default()
                });
                let mut sources: Vec<BiSource> = base_source.into_iter().collect();
                sources.extend(dataset_tables.iter().filter_map(named_bi_table_source));
                upstream_datasets.push(DashboardDataset {
                    id: some(dataset_id).map(|id| format!("superset:{}", id.to_lowercase())),
                    name: table_name,
                    workspace,
                    sources,
                });
            }
            let owner = array(dashboard.get("owners"))
                .iter()
                .map(|owner| {
                    let owner = object(Some(owner));
                    js_trim(&format!(
                        "{} {}",
                        text(owner.get("first_name")),
                        text(owner.get("last_name"))
                    ))
                    .to_string()
                })
                .find(|name| !name.is_empty());
            let path = read_text(dashboard.get("url"), 1_000);
            let unique = unique_tables(refs);
            let upstream = build_bi_dashboard_upstream(upstream_datasets, Vec::new(), &unique);
            dashboards.push(BiDashboardRead {
                name: some(text(dashboard.get("dashboard_title")))
                    .unwrap_or_else(|| format!("Dashboard {id}")),
                url: Some(if path.is_empty() {
                    format!("{base}/superset/dashboard/{}/", encode(&id))
                } else if path.starts_with('/') {
                    format!("{base}{path}")
                } else {
                    format!("{base}/{path}")
                }),
                folder: None,
                owner,
                changed_at: read_date(dashboard.get("changed_on_utc")),
                tables: unique,
                refresh: None,
                upstream,
                external_id: id,
            });
        }
        if rows.len() < 100 {
            break;
        }
        page += 1;
    }
    dashboards.truncate(MAX_BI_DASHBOARDS);
    Ok(dashboards)
}

/// `TableauConnector.read`.
pub async fn read_tableau(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let tool = "Tableau";
    let base = input.base_url;
    let site = text(input.credentials.get("site"));
    let body = json!({
        "credentials": {
            "personalAccessTokenName": require_text(input.credentials, "tokenName", tool)?,
            "personalAccessTokenSecret": require_text(input.credentials, "tokenSecret", tool)?,
            "site": { "contentUrl": site },
        },
    });
    let sign_in = request_json(
        input.transport,
        tool,
        Method::POST,
        format!("{base}/api/{TABLEAU_API_VERSION}/auth/signin"),
        &[("Content-Type", "application/json".to_string())],
        Some(Body::Text(body.to_string())),
    )
    .await?;
    let token = read_text(object(sign_in.get("credentials")).get("token"), 8_192);
    let headers = [
        ("X-Tableau-Auth", token),
        ("Content-Type", "application/json".to_string()),
    ];
    let mut dashboards: Vec<BiDashboardRead> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let body = json!({ "query": TABLEAU_DASHBOARDS_QUERY, "variables": { "after": after } });
        let answer = request_json(
            input.transport,
            tool,
            Method::POST,
            format!("{base}/api/metadata/graphql"),
            &headers,
            Some(Body::Text(body.to_string())),
        )
        .await?;
        let errors = array(answer.get("errors"));
        if !errors.is_empty() && answer.get("data").is_none_or(is_falsy) {
            return Err(format!(
                "Tableau's Metadata API answered: {}",
                read_text(object(errors.first()).get("message"), 300)
            ));
        }
        let connection = object(object(answer.get("data")).get("dashboardsConnection"));
        for value in array(connection.get("nodes")) {
            let dashboard = object(Some(&value));
            let workbook = object(dashboard.get("workbook"));
            let path = read_text(dashboard.get("path"), 2_000);
            let id = some(text(dashboard.get("luid"))).unwrap_or_else(|| path.clone());
            if id.is_empty() {
                continue;
            }
            let refs: Vec<BiTableRef> = array(dashboard.get("upstreamTables"))
                .iter()
                .filter_map(|table| {
                    let table = object(Some(table));
                    let database = object(table.get("database"));
                    let name = text(table.get("name"));
                    (!name.is_empty()).then(|| BiTableRef {
                        database: some(text(database.get("name"))),
                        schema: some(text(table.get("schema"))),
                        table: name,
                        engine: some(text(database.get("connectionType"))),
                        ..BiTableRef::default()
                    })
                })
                .collect();
            let unique = unique_tables(refs);
            let upstream = build_bi_dashboard_upstream(Vec::new(), Vec::new(), &unique);
            let site_part = if site.is_empty() {
                String::new()
            } else {
                format!("site/{}/", encode(&site))
            };
            dashboards.push(BiDashboardRead {
                name: some(text(dashboard.get("name"))).unwrap_or_else(|| id.clone()),
                url: (!path.is_empty()).then(|| format!("{base}/#/{site_part}views/{path}")),
                folder: some(text(workbook.get("projectName"))),
                owner: some(text(object(workbook.get("owner")).get("name"))),
                changed_at: read_date(dashboard.get("updatedAt")),
                tables: unique,
                refresh: None,
                upstream,
                external_id: id,
            });
        }
        let page = object(connection.get("pageInfo"));
        after = (page.get("hasNextPage") == Some(&Value::Bool(true))
            && dashboards.len() < MAX_BI_DASHBOARDS)
            .then(|| read_text(page.get("endCursor"), 1_000))
            .filter(|cursor| !cursor.is_empty());
        if after.is_none() {
            break;
        }
    }
    dashboards.truncate(MAX_BI_DASHBOARDS);
    Ok(dashboards)
}

/// `LookerConnector.read`.
pub async fn read_looker(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let tool = "Looker";
    let base = input.base_url;
    let form = vec![
        (
            "client_id".to_string(),
            require_text(input.credentials, "clientId", tool)?,
        ),
        (
            "client_secret".to_string(),
            require_text(input.credentials, "clientSecret", tool)?,
        ),
    ];
    let login = request_json(
        input.transport,
        tool,
        Method::POST,
        format!("{base}/api/4.0/login"),
        &[],
        Some(Body::Form(form)),
    )
    .await?;
    let authorization = format!("token {}", read_text(login.get("access_token"), 8_192));
    let get = |path: String| {
        let authorization = authorization.clone();
        async move {
            request_json(
                input.transport,
                tool,
                Method::GET,
                format!("{base}{path}"),
                &[("Authorization", authorization)],
                None,
            )
            .await
        }
    };
    let mut explores: HashMap<String, Option<BiTableRef>> = HashMap::new();
    let mut dashboards = Vec::new();
    for value in array(Some(
        &get("/api/4.0/dashboards?fields=id,title".to_string()).await?,
    ))
    .into_iter()
    .take(MAX_BI_DASHBOARDS)
    {
        let id = text(object(Some(&value)).get("id"));
        if id.is_empty() {
            continue;
        }
        let dashboard = object(Some(&get(format!(
            "/api/4.0/dashboards/{}?fields=id,title,folder(name),user_name,updated_at,dashboard_elements(query(model,view),look(query(model,view)),result_maker(query(model,view)))",
            encode(&id)
        ))
        .await?));
        let mut refs: Vec<BiTableRef> = Vec::new();
        let mut seen_explores: Vec<(String, DashboardDataset)> = Vec::new();
        for element_value in array(dashboard.get("dashboard_elements")) {
            let element = object(Some(&element_value));
            for query in [
                object(element.get("query")),
                object(object(element.get("look")).get("query")),
                object(object(element.get("result_maker")).get("query")),
            ] {
                let model = text(query.get("model"));
                let explore = text(query.get("view"));
                if model.is_empty() || explore.is_empty() {
                    continue;
                }
                let key = format!("{model}\u{0}{explore}");
                if !explores.contains_key(&key) {
                    let found = get(format!(
                        "/api/4.0/lookml_models/{}/explores/{}?fields=sql_table_name",
                        encode(&model),
                        encode(&explore)
                    ))
                    .await
                    .ok()
                    .map(|found| read_text(found.get("sql_table_name"), 1_000))
                    .filter(|name| !name.is_empty())
                    .and_then(|name| read_qualified_name(&name, &BiTableDefaults::default()));
                    explores.insert(key.clone(), found);
                }
                let table = explores.get(&key).cloned().flatten();
                if let Some(table) = &table {
                    refs.push(table.clone());
                }
                let explore_key =
                    format!("{}\u{0}{}", model.to_lowercase(), explore.to_lowercase());
                if !seen_explores.iter().any(|(kept, _)| *kept == explore_key) {
                    let source = table.as_ref().and_then(named_bi_table_source);
                    seen_explores.push((
                        explore_key,
                        DashboardDataset {
                            id: Some(format!(
                                "looker:{}/{}",
                                model.to_lowercase(),
                                explore.to_lowercase()
                            )),
                            name: explore,
                            workspace: Some(model),
                            sources: source.into_iter().collect(),
                        },
                    ));
                }
            }
        }
        let unique = unique_tables(refs);
        let datasets = seen_explores
            .into_iter()
            .map(|(_, dataset)| dataset)
            .collect();
        let upstream = build_bi_dashboard_upstream(datasets, Vec::new(), &unique);
        dashboards.push(BiDashboardRead {
            name: some(text(dashboard.get("title"))).unwrap_or_else(|| format!("Dashboard {id}")),
            url: Some(format!("{base}/dashboards/{}", encode(&id))),
            folder: some(text(object(dashboard.get("folder")).get("name"))),
            owner: some(text(dashboard.get("user_name"))),
            changed_at: read_date(dashboard.get("updated_at")),
            tables: unique,
            refresh: None,
            upstream,
            external_id: id,
        });
    }
    Ok(dashboards)
}

/// A Hightouch model's tables: its table, or the tables its SQL names (`readHightouchModelTables`).
pub fn hightouch_model_tables(model: &Map<String, Value>) -> Vec<BiTableRef> {
    let table = text(object(model.get("table")).get("name"));
    if !table.is_empty() {
        return read_qualified_name(&table, &BiTableDefaults::default())
            .into_iter()
            .collect();
    }
    let sql = read_text(object(model.get("raw")).get("sql"), 100_000);
    if sql.is_empty() {
        Vec::new()
    } else {
        read_sql_tables(&sql, &BiTableDefaults::default())
    }
}

/// `HightouchConnector.read`: each sync, from its model's tables to its destination.
pub async fn read_hightouch(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let api_key = require_text(input.credentials, "apiKey", "Hightouch")?;
    let list = |path: &'static str| {
        let api_key = api_key.clone();
        async move {
            let mut items: Vec<Map<String, Value>> = Vec::new();
            let mut offset = 0;
            while offset < MAX_BI_DASHBOARDS {
                let page = request_json(
                    input.transport,
                    "Hightouch",
                    Method::GET,
                    format!("{HIGHTOUCH_API}/{path}?limit={HIGHTOUCH_PAGE_SIZE}&offset={offset}"),
                    &[("Authorization", format!("Bearer {api_key}"))],
                    None,
                )
                .await?;
                let data = array(page.get("data"));
                let is_last = page.get("hasMore") != Some(&Value::Bool(true)) || data.is_empty();
                items.extend(data.iter().map(|item| object(Some(item))));
                offset += HIGHTOUCH_PAGE_SIZE;
                if is_last {
                    break;
                }
            }
            Ok::<Vec<Map<String, Value>>, String>(items)
        }
    };
    let by_id = |items: Vec<Map<String, Value>>| -> HashMap<String, Map<String, Value>> {
        items
            .into_iter()
            .map(|item| (text(item.get("id")), item))
            .collect()
    };
    let syncs = list("syncs").await?;
    let models = by_id(list("models").await?);
    let destinations = by_id(list("destinations").await?);
    Ok(syncs
        .iter()
        .map(|sync| {
            let model = models
                .get(&text(sync.get("modelId")))
                .cloned()
                .unwrap_or_default();
            let destination = destinations
                .get(&text(sync.get("destinationId")))
                .cloned()
                .unwrap_or_default();
            let model_name = text(model.get("name"));
            let model_id = text(model.get("id"));
            let from = some(model_name.clone()).unwrap_or_else(|| text(sync.get("slug")));
            let to = text(destination.get("name"));
            let unique = unique_tables(hightouch_model_tables(&model));
            let model_sources: Vec<BiSource> =
                unique.iter().filter_map(named_bi_table_source).collect();
            let datasets = if model_name.is_empty() {
                Vec::new()
            } else {
                vec![DashboardDataset {
                    id: some(model_id).map(|id| format!("hightouch:{}", id.to_lowercase())),
                    name: model_name,
                    workspace: None,
                    sources: model_sources,
                }]
            };
            let upstream = build_bi_dashboard_upstream(datasets, Vec::new(), &unique);
            BiDashboardRead {
                external_id: text(sync.get("id")),
                name: if to.is_empty() {
                    from
                } else {
                    format!("{from} to {to}")
                },
                url: None,
                folder: Some(REVERSE_ETL_FOLDER.to_string()),
                owner: None,
                changed_at: read_date(sync.get("lastRunAt")),
                tables: unique,
                refresh: None,
                upstream,
            }
        })
        .collect())
}

/// A Census sync, read as a dashboard (`readCensusSync`): its source's table, to its destination.
pub fn census_sync(sync: &Map<String, Value>) -> BiDashboardRead {
    let source = object(object(sync.get("source_attributes")).get("object"));
    let table = text(source.get("table_name"));
    let to = text(object(sync.get("destination_attributes")).get("object"));
    let tables: Vec<BiTableRef> = if table.is_empty() {
        Vec::new()
    } else {
        vec![BiTableRef {
            database: some(text(source.get("table_catalog"))),
            schema: some(text(source.get("table_schema"))),
            table: table.clone(),
            ..BiTableRef::default()
        }]
    };
    let source_type = text(source.get("type")).to_lowercase();
    let model_name = if table.is_empty() && source_type == "model" {
        text(source.get("name"))
    } else {
        String::new()
    };
    let datasets = if model_name.is_empty() {
        Vec::new()
    } else {
        vec![DashboardDataset {
            id: None,
            name: model_name,
            workspace: None,
            sources: Vec::new(),
        }]
    };
    let upstream = build_bi_dashboard_upstream(datasets, Vec::new(), &tables);
    BiDashboardRead {
        external_id: text(sync.get("id")),
        name: some(text(sync.get("label"))).unwrap_or_else(|| {
            if to.is_empty() {
                table.clone()
            } else {
                format!("{table} to {to}")
            }
        }),
        url: None,
        folder: Some(REVERSE_ETL_FOLDER.to_string()),
        owner: None,
        changed_at: read_date(sync.get("updated_at")),
        tables,
        refresh: None,
        upstream,
    }
}

/// `CensusConnector.read`.
pub async fn read_census(input: &BiReadInput<'_>) -> Result<Vec<BiDashboardRead>, String> {
    let api_key = require_text(input.credentials, "apiKey", "Census")?;
    let api = if text(input.credentials.get("region")).to_lowercase() == "eu" {
        CENSUS_EU_API
    } else {
        CENSUS_API
    };
    let mut dashboards: Vec<BiDashboardRead> = Vec::new();
    // `for (let page = 1; page; )`: a page a number names, until none, or a page of 0.
    let mut page: Option<f64> = Some(1.0);
    while let Some(at) = page.filter(|at| *at != 0.0) {
        let answer = request_json(
            input.transport,
            "Census",
            Method::GET,
            format!(
                "{api}/syncs?page={}&per_page={CENSUS_PAGE_SIZE}",
                number_to_js_string(at)
            ),
            &[("Authorization", format!("Bearer {api_key}"))],
            None,
        )
        .await?;
        for raw in array(answer.get("data")) {
            dashboards.push(census_sync(&object(Some(&raw))));
        }
        let next = object(answer.get("pagination"))
            .get("next_page")
            .and_then(Value::as_f64);
        page = next.filter(|_| dashboards.len() < MAX_BI_DASHBOARDS);
    }
    Ok(dashboards)
}

/// Power BI API caller shared by the workspace scanner, dataflow exporter, refresh reader, and
/// activity log reader.
struct PowerBiApiClient<'a> {
    transport: &'a dyn ConnectorTransport,
    authorization: String,
    timing: &'a dyn PowerBiScanTiming,
}

impl PowerBiApiClient<'_> {
    fn headers(&self) -> [(&'static str, String); 2] {
        [
            ("Authorization", self.authorization.clone()),
            ("Content-Type", "application/json".to_string()),
        ]
    }

    async fn get_path(&self, path: &str) -> Result<Value, BiRequestError> {
        let headers = self.headers();
        request_json_bi(
            self.transport,
            "Power BI",
            Method::GET,
            format!("{POWER_BI_API}{path}"),
            &headers,
            None,
            self.timing.clock_ms(),
        )
        .await
    }

    async fn post_path(&self, path: &str, body: &Value) -> Result<Value, BiRequestError> {
        let headers = self.headers();
        request_json_bi(
            self.transport,
            "Power BI",
            Method::POST,
            format!("{POWER_BI_API}{path}"),
            &headers,
            Some(Body::Text(body.to_string())),
            self.timing.clock_ms(),
        )
        .await
    }
}

#[async_trait]
impl PowerBiScannerApi for PowerBiApiClient<'_> {
    async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
        self.get_path(path).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, BiRequestError> {
        self.post_path(path, body).await
    }
}

#[async_trait]
impl PowerBiGetter for PowerBiApiClient<'_> {
    async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
        self.get_path(path).await
    }
}

#[async_trait]
impl DataflowExporter for PowerBiApiClient<'_> {
    async fn export_definition(&self, dataflow_id: &str) -> Result<Value, BiRequestError> {
        self.get_path(&format!("/admin/dataflows/{}/export", encode(dataflow_id)))
            .await
    }
}

async fn fetch_power_bi_access_token(
    input: &BiReadInput<'_>,
    timing: &dyn PowerBiScanTiming,
) -> Result<String, BiToolReadError> {
    let tool = "Power BI";
    let tenant_id =
        require_text(input.credentials, "tenantId", tool).map_err(BiToolReadError::Message)?;
    let client_id =
        require_text(input.credentials, "clientId", tool).map_err(BiToolReadError::Message)?;
    let client_secret =
        require_text(input.credentials, "clientSecret", tool).map_err(BiToolReadError::Message)?;
    let token_body = request_json_bi(
        input.transport,
        tool,
        Method::POST,
        format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
            encode(&tenant_id)
        ),
        &[],
        Some(Body::Form(vec![
            ("grant_type".to_string(), "client_credentials".to_string()),
            ("client_id".to_string(), client_id),
            ("client_secret".to_string(), client_secret),
            (
                "scope".to_string(),
                "https://analysis.windows.net/powerbi/api/.default".to_string(),
            ),
        ])),
        timing.clock_ms(),
    )
    .await
    .map_err(|error| BiToolReadError::Message(error.message))?;
    let token = object(Some(&token_body));
    Ok(read_text(token.get("access_token"), 8_192))
}

fn build_power_bi_scan_merges(outcomes: &[PowerBiScanOutcome]) -> Vec<PowerBiScanMerge> {
    outcomes
        .iter()
        .map(|outcome| match outcome {
            PowerBiScanOutcome::Scanned(chunk) => {
                let read: Vec<PowerBiWorkspaceRead> =
                    read_power_bi_workspaces(std::slice::from_ref(&chunk.result))
                        .into_iter()
                        .map(|mut ws| {
                            // Each with when its scan started: how old it is, for the daily read.
                            ws.scanned_at = Some(chunk.started_at.clone());
                            ws
                        })
                        .collect();
                PowerBiScanMerge {
                    workspace_ids: chunk.workspace_ids.clone(),
                    read: Some(read),
                    pending: None,
                }
            }
            PowerBiScanOutcome::Running(pending) => PowerBiScanMerge {
                workspace_ids: pending.workspace_ids.clone(),
                read: None,
                pending: Some(pending.clone()),
            },
            PowerBiScanOutcome::Unscanned(unscanned) => PowerBiScanMerge {
                workspace_ids: unscanned.workspace_ids.clone(),
                read: None,
                pending: None,
            },
        })
        .collect()
}

async fn finish_power_bi_read(
    api: &PowerBiApiClient<'_>,
    input: &BiReadInput<'_>,
    scanned: PowerBiScanRead,
    mut warnings: Vec<String>,
    read_state: Option<Value>,
) -> BiToolRead {
    let now = input.now;
    let datasets = scanned.datasets;
    let mut items: Vec<(BiDashboardRead, Vec<String>)> = scanned
        .items
        .into_iter()
        .map(|item| {
            let tables = get_power_bi_tables(&datasets, &item.dataset_ids);
            let upstream = Some(get_power_bi_upstream(&datasets, &item.dataset_ids));
            let read = BiDashboardRead {
                external_id: item.external_id,
                name: item.name,
                url: Some(item.url),
                folder: item.folder,
                owner: item.owner,
                changed_at: item.changed_at,
                tables,
                refresh: None,
                upstream,
            };
            (read, item.dataset_ids)
        })
        .collect();

    // Every dataset a report or dashboard read charts, in lower case.
    let mut charted_ids: Vec<String> = Vec::new();
    let mut seen_charted: HashSet<String> = HashSet::new();
    for (_, dataset_ids) in &items {
        for id in dataset_ids {
            if seen_charted.insert(id.clone()) {
                charted_ids.push(id.clone());
            }
        }
    }

    let refresh_targets: Vec<PowerBiRefreshTarget> = charted_ids
        .iter()
        .filter_map(|id| {
            datasets.get(id).map(|ds| PowerBiRefreshTarget {
                dataset_id: ds.dataset_id.clone(),
                workspace_id: ds.workspace_id.clone(),
                on_capacity: ds.on_capacity,
            })
        })
        .collect();
    let refresh_read = read_power_bi_refreshes(api, &refresh_targets, now).await;

    for (read, dataset_ids) in &mut items {
        let histories: Vec<Option<Option<DataDashboardRefreshHistory>>> = dataset_ids
            .iter()
            .map(|id| refresh_read.refreshes.get(id).cloned())
            .collect();
        read.refresh = combine_refresh_histories(&histories);
    }

    let dashboards: Vec<BiDashboardRead> = items.into_iter().map(|(read, _)| read).collect();
    let charted_datasets: Vec<&PowerBiDataset> = charted_ids
        .iter()
        .filter_map(|id| datasets.get(id))
        .collect();
    // Each charted dataset with its refreshes: None where they were not read.
    let dataset_reads: Vec<DataBiDatasetRead> = charted_datasets
        .iter()
        .map(|ds| {
            let dataset_id = ds.dataset_id.to_lowercase();
            let refresh = refresh_read.refreshes.get(&dataset_id).cloned();
            DataBiDatasetRead {
                dataset_id,
                name: ds.name.clone(),
                workspace: ds.workspace.clone(),
                refresh,
            }
        })
        .collect();

    let items_map: HashMap<String, String> = dashboards
        .iter()
        .map(|dashboard| {
            (
                dashboard.external_id.to_lowercase(),
                dashboard.external_id.clone(),
            )
        })
        .collect();
    let usage_read = read_power_bi_usage(api, &input.usage_cursor, now, &items_map, None).await;
    warnings.extend(refresh_read.warnings);
    if let Some(warning) = usage_read.warning {
        warnings.push(warning);
    }

    let dataset_facts = Some(get_power_bi_dataset_facts(&charted_datasets));
    let sources = Some(collect_bi_sources(
        charted_datasets
            .iter()
            .map(|ds| (ds.sources.clone(), ds.tables.clone()))
            .collect(),
    ));

    BiToolRead {
        dashboards,
        usage: Some(usage_read.usage),
        warnings,
        datasets: Some(dataset_reads),
        dataset_facts,
        sources,
        read_state: Some(read_state),
    }
}

/// `PowerBiConnector.read`: OAuth client credentials, incremental/daily workspace scan with up to
/// 16 simultaneous scans, dataflow definition exports, dataset refresh history, and activity log
/// views.
pub async fn read_power_bi(input: &BiReadInput<'_>) -> Result<BiToolRead, BiToolReadError> {
    let default_timing = RealScanTiming;
    let timing: &dyn PowerBiScanTiming = input.timing.unwrap_or(&default_timing);
    let access_token = fetch_power_bi_access_token(input, timing).await?;
    let api = PowerBiApiClient {
        transport: input.transport,
        authorization: format!("Bearer {access_token}"),
        timing,
    };
    let now = input.now;

    let kept = read_power_bi_read_state(input.read_state);
    let plan = plan_power_bi_scan(kept.as_ref(), now, input.is_scheduled);
    let listed = list_power_bi_workspaces(
        &api,
        if plan.is_full {
            None
        } else {
            plan.modified_since
        },
        timing,
    )
    .await
    .map_err(|error| BiToolReadError::Message(error.reason()))?;

    let changed: Option<Vec<String>> = if plan.is_full && plan.modified_since.is_some() {
        list_power_bi_workspaces(&api, plan.modified_since, timing)
            .await
            .ok()
    } else {
        None
    };

    let pick_ups = get_power_bi_pick_ups(kept.as_ref(), now);
    let requested_ids = get_power_bi_workspaces_to_scan(&WorkspacesToScanInput {
        state: kept.as_ref(),
        plan: &plan,
        listed_ids: &listed,
        changed_ids: changed.as_deref(),
        pick_up: &pick_ups.pick_up,
        expired_workspace_ids: &pick_ups.expired_workspace_ids,
        now,
    });
    let wait_in_ms = if input.is_scheduled {
        POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS
    } else {
        POWER_BI_ASKED_SCAN_WAIT_IN_MS
    };
    let run = run_power_bi_scans(&api, &requested_ids, &pick_ups.pick_up, timing, wait_in_ms).await;
    let scan_merges = build_power_bi_scan_merges(&run.outcomes);
    let merged = merge_power_bi_workspaces(
        kept.as_ref()
            .map(|state| state.workspaces.as_slice())
            .unwrap_or(&[]),
        plan.is_full,
        &listed,
        &scan_merges,
    );

    let now_iso = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let full_scan_at = match &kept {
        Some(state) if !plan.is_full => state.full_scan_at.clone(),
        _ => now_iso.clone(),
    };
    let next_state = |dataflows: Vec<(String, PowerBiDataflowDefinition)>,
                      dataflow_exports: Vec<String>|
     -> Option<Value> {
        write_power_bi_read_state(
            &PowerBiReadState {
                version: POWER_BI_READ_STATE_VERSION,
                scanned_from: now_iso.clone(),
                full_scan_at: full_scan_at.clone(),
                pending_workspace_ids: merged.pending_workspace_ids.clone(),
                pending_scans: merged.pending_scans.clone(),
                workspaces: merged.workspaces.clone(),
                has_every_workspace: true,
                dataflows,
                dataflow_exports,
            },
            MAX_BI_DASHBOARDS,
        )
    };
    let settled = settle_power_bi_scans(&run.outcomes);

    if kept.as_ref().is_none_or(|state| !state.has_every_workspace)
        && run.scanned.is_empty()
        && merged.workspaces.is_empty()
        && (!settled.unscanned.is_empty() || !settled.running.is_empty())
    {
        if !settled.running.is_empty() {
            let message = describe_running_scans(&settled.running, wait_in_ms, kept.is_none())
                .unwrap_or_default();
            return Err(BiToolReadError::KeptState {
                message,
                read_state: next_state(
                    kept.as_ref()
                        .map(|state| state.dataflows.clone())
                        .unwrap_or_default(),
                    kept.as_ref()
                        .map(|state| state.dataflow_exports.clone())
                        .unwrap_or_default(),
                ),
            });
        }
        return Err(BiToolReadError::Message(
            settled
                .unscanned
                .first()
                .map(|entry| entry.reason.clone())
                .unwrap_or_default(),
        ));
    }

    let kept_dataflows_map = kept
        .as_ref()
        .map(PowerBiReadState::dataflows_map)
        .unwrap_or_default();
    let kept_exports = kept
        .as_ref()
        .map(|state| state.dataflow_exports.as_slice())
        .unwrap_or(&[]);
    let initial_scan =
        compose_power_bi_scan(&merged.workspaces, MAX_BI_DASHBOARDS, &kept_dataflows_map);
    let charted_entities = get_charted_dataflow_entities(&initial_scan);
    let dataflow_index = index_workspace_dataflows(&merged.workspaces);
    let dataflow_read = read_power_bi_dataflows(
        &DataflowsToRead {
            entities: &charted_entities,
            index: &dataflow_index,
            kept: &kept_dataflows_map,
            exported_at: kept_exports,
            now,
        },
        &api,
    )
    .await;
    let scanned = compose_power_bi_scan(
        &merged.workspaces,
        MAX_BI_DASHBOARDS,
        &dataflow_read.definitions,
    );
    let mut warnings: Vec<String> = Vec::new();
    if let Some(warning) = describe_unscanned_workspaces(&settled.unscanned) {
        warnings.push(warning);
    }
    if let Some(warning) = describe_running_scans(&settled.running, wait_in_ms, false) {
        warnings.push(warning);
    }

    let read_state = next_state(dataflow_read.kept, dataflow_read.exported_at);
    Ok(finish_power_bi_read(&api, input, scanned, warnings, read_state).await)
}

/// A tool's dashboards, read by the tool's own reader (`readBiTool`).
pub async fn read_bi_tool(
    tool: &str,
    input: &BiReadInput<'_>,
) -> Result<BiToolRead, BiToolReadError> {
    match tool {
        "Metabase" => read_metabase(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        "Superset" => read_superset(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        "Tableau" => read_tableau(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        "Looker" => read_looker(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        "Power BI" => read_power_bi(input).await,
        "Hightouch" => read_hightouch(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        "Census" => read_census(input)
            .await
            .map(BiToolRead::dashboards_only)
            .map_err(BiToolReadError::Message),
        other => Err(BiToolReadError::Message(format!(
            "OneUptime cannot read {other} yet."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_security_connectors::transport::{HttpRequest, HttpResponse, TransportError};
    use std::collections::BTreeMap;

    #[derive(Debug)]
    struct FailBiTransport;

    #[async_trait]
    impl ConnectorTransport for FailBiTransport {
        async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
            Ok(HttpResponse::new(
                401,
                r#"{"error":"unauthorized"}"#,
                BTreeMap::new(),
            ))
        }
    }

    #[tokio::test]
    async fn read_bi_tool_dispatches_every_supported_tool_and_rejects_unknown() {
        let transport = FailBiTransport;
        let creds = json!({
            "apiKey": "k",
            "username": "u",
            "password": "p",
            "tokenName": "t",
            "tokenSecret": "s",
            "siteContentUrl": "",
            "clientId": "c",
            "clientSecret": "cs",
            "tenantId": "tid"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let input = BiReadInput::basic("https://bi.example.com", &creds, &transport);
        for tool in [
            "Metabase",
            "Superset",
            "Tableau",
            "Looker",
            "Power BI",
            "Hightouch",
            "Census",
        ] {
            assert!(read_bi_tool(tool, &input).await.is_err(), "{tool}");
        }
        let err = read_bi_tool("UnknownBI", &input).await;
        assert!(matches!(
            err,
            Err(BiToolReadError::Message(ref m)) if m.contains("UnknownBI")
        ));
    }
}
