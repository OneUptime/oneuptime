//! What Power BI's workspace scan says: each dataset's tables and data sources, and what each
//! report and dashboard is built on (Node's `Bi/PowerBiScan.ts`, at `9d77202ce4e`).
//!
//! The scan (`admin/workspaces/getInfo` with lineage, datasourceDetails, datasetSchema and
//! datasetExpressions) returns, per workspace, its datasets, reports and dashboards, and, per
//! scan, the data sources they use. Each workspace is read on its own
//! ([`read_power_bi_workspaces`]) - what a read keeps of it, so the next scans only the
//! workspaces that changed ([`super::power_bi_read_state`]) - and the tenant is put together
//! after ([`compose_power_bi_scan`]).

use crate::data_observability::bi::matching::{bi_database_source, unique_sources};
use crate::data_observability::bi::power_bi_dataflows::{
    find_dataflow_id, index_power_bi_dataflows, resolve_dataflow_entities,
    PowerBiDataflowDefinition, PowerBiDataflowIndex, PowerBiDataflowName,
};
use crate::data_observability::bi::power_query::{
    host_of_url, read_power_query_dataset, unique_dataflow_entities, PowerQueryDataflowEntity,
    PowerQueryDataset, PowerQueryExpression, PowerQueryTable,
};
use crate::data_observability::bi::tables::{unique_tables, BiTableRef};
use crate::data_observability::bi_lineage::{
    BiSource, DashboardDataset, DashboardUpstream, MAX_DATA_DASHBOARD_DATASETS,
    MAX_DATA_DASHBOARD_SOURCES,
};
use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_sandbox::js::value::number_to_js_string;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// How many datasets deep a composite model's upstream datasets are followed (`MAX_UPSTREAM_DEPTH`).
pub const MAX_UPSTREAM_DEPTH: usize = 5;
/// The most reports and dashboards kept of one workspace (`MAX_ITEMS_PER_WORKSPACE`): no more
/// than one read keeps of a tool.
pub const MAX_ITEMS_PER_WORKSPACE: usize = 2_000;

const MAX_TEXT_LENGTH: usize = 240;
const MAX_LOCATION_LENGTH: usize = 400;
const MAX_ID_LENGTH: usize = 100;
const MAX_EXPRESSION_LENGTH: usize = 100_000;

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

/// A dataset as its own workspace's scan read it: what a read keeps of it (`PowerBiDatasetRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiDatasetRead {
    /// Its id as Power BI gave it.
    pub dataset_id: String,
    /// Its name.
    pub name: String,
    /// The tables it reads itself.
    pub tables: Vec<BiTableRef>,
    /// Its own data sources.
    pub sources: Vec<BiSource>,
    /// Whether the scan listed its tables.
    pub has_tables: bool,
    /// Whether any table had a Power Query expression.
    pub has_queries: bool,
    /// Why Power BI could not describe its schema, if it said.
    pub schema_error: Option<String>,
    /// The datasets it is built on (a composite model), by id in lower case.
    pub upstream_dataset_ids: Vec<String>,
    /// The dataflows it reads, by id in lower case.
    pub dataflow_ids: Vec<String>,
    /// The dataflow entities its queries read.
    pub dataflow_entities: Vec<PowerQueryDataflowEntity>,
}

/// A dataflow, as its workspace's scan names it (`PowerBiDataflowRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiDataflowRead {
    /// Its id, in lower case.
    pub id: String,
    /// Its name.
    pub name: String,
    /// When it last changed, as Power BI says (ISO); none when it does not.
    pub modified_at: Option<String>,
    /// Where its data comes from: its datasourceUsages, which need no tenant setting.
    pub sources: Vec<BiSource>,
}

/// What a trimmed workspace held when its reports and datasets were let go (`PowerBiWorkspaceTrim`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiWorkspaceTrim {
    /// How many reports and dashboards it had.
    pub item_count: usize,
    /// Its datasets' ids, in lower case.
    pub dataset_ids: Vec<String>,
}

/// One workspace, as its scan read it: what a read keeps of it (`PowerBiWorkspaceRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiWorkspaceRead {
    /// Its id, in lower case.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Whether it is on a dedicated capacity.
    pub on_capacity: bool,
    /// Its reports, then its dashboards, as the scan lists them.
    pub items: Vec<PowerBiItem>,
    /// Its datasets.
    pub datasets: Vec<PowerBiDatasetRead>,
    /// Its dataflows.
    pub dataflows: Vec<PowerBiDataflowRead>,
    /// When the scan that read it started (ISO).
    pub scanned_at: Option<String>,
    /// Set when a tenant too big to keep whole let go of its reports and datasets.
    pub trimmed: Option<PowerBiWorkspaceTrim>,
}

/// A composed dataset across the whole tenant (`PowerBiDataset`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiDataset {
    /// Its id as Power BI gave it.
    pub dataset_id: String,
    /// Its name.
    pub name: String,
    /// Its workspace's id, in lower case.
    pub workspace_id: String,
    /// Its workspace's name.
    pub workspace: Option<String>,
    /// Whether its workspace is on a dedicated capacity.
    pub on_capacity: bool,
    /// The tables it reads, its upstream datasets' and dataflows' included.
    pub tables: Vec<BiTableRef>,
    /// Where its data comes from.
    pub sources: Vec<BiSource>,
    /// Whether the scan listed its tables.
    pub has_tables: bool,
    /// Whether the scan listed the queries behind them.
    pub has_queries: bool,
    /// Why Power BI could not describe its schema.
    pub schema_error: Option<String>,
    /// Whether it reads any dataflows.
    pub reads_dataflows: bool,
    /// The dataflow entities it reads, its upstream datasets' included.
    pub dataflow_entities: Vec<PowerQueryDataflowEntity>,
    /// Whether a dataflow it reads has a definition not yet exported.
    pub has_pending_dataflows: bool,
    /// First reason a dataflow entity it reads could not be read.
    pub dataflow_error: Option<String>,
}

/// A report or dashboard in a workspace (`PowerBiItem`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiItem {
    /// Its id in Power BI.
    pub external_id: String,
    /// Its name.
    pub name: String,
    /// Where it opens in Power BI.
    pub url: String,
    /// Its workspace's name.
    pub folder: Option<String>,
    /// Its owner (`modifiedBy` or `createdBy`).
    pub owner: Option<String>,
    /// When it last changed.
    pub changed_at: Option<DateTime<Utc>>,
    /// The datasets it charts, by id in lower case.
    pub dataset_ids: Vec<String>,
}

/// The composed tenant scan (`PowerBiScanRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiScanRead {
    /// Every dataset scanned, by its id in lower case.
    pub datasets: HashMap<String, PowerBiDataset>,
    /// Every dataset's id in the order it was first seen.
    pub dataset_order: Vec<String>,
    /// The reports and dashboards shown, up to `max_items`.
    pub items: Vec<PowerBiItem>,
}

/// The reports and dashboards a workspace shows, among the first a read shows
/// (`PowerBiShownItems`).
#[derive(Debug, Clone)]
pub struct PowerBiShownItems<'a> {
    /// The workspace.
    pub workspace: &'a PowerBiWorkspaceRead,
    /// The items shown of it (empty for a trimmed workspace).
    pub items: Vec<PowerBiItem>,
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => return String::new(),
    };
    clamp_utf16(js_trim(&text), max_length).into_owned()
}

fn text(value: Option<&Value>) -> String {
    read_text(value, MAX_TEXT_LENGTH)
}

fn some(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn read_array(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let millis = match value? {
        Value::String(text) => date_parse(text)?,
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| ms.is_finite() && ms.abs() <= 8.64e15)?
            .trunc() as i64,
        _ => return None,
    };
    DateTime::<Utc>::from_timestamp_millis(millis)
}

fn id_of(value: Option<&Value>) -> String {
    read_text(value, MAX_ID_LENGTH).to_lowercase()
}

/// Scan fields are camelCase, a few PascalCase (`ContentProviderType`, `UpstreamDataflows`).
fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    if let Some(val) = object.get(name).filter(|v| !v.is_null()) {
        return Some(val);
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    let pascal = format!("{}{}", first.to_uppercase(), chars.as_str());
    object.get(&pascal).filter(|v| !v.is_null())
}

fn has_url_scheme(text: &str) -> bool {
    if !text.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let rest = text.get(1..).unwrap_or_default();
    let scheme = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        .count();
    rest.get(scheme..)
        .is_some_and(|rest| rest.starts_with("://"))
}

/// Where a file or a web page is, without what could get anyone in (`readSafeLocation`): a URL
/// keeps its scheme, host and path, never its user, query string or hash.
pub fn read_safe_location(value: Option<&Value>) -> Option<String> {
    let text = read_text(value, 2_000);
    if text.is_empty() {
        return None;
    }
    if has_url_scheme(&text) {
        let url = url::Url::parse(&text).ok()?;
        let host_port = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_string(),
            (None, _) => String::new(),
        };
        let combined = format!("{}://{host_port}{}", url.scheme(), url.path());
        let trimmed = combined.trim_end_matches('/');
        return Some(clamp_utf16(trimmed, MAX_LOCATION_LENGTH).into_owned());
    }
    // A connection string is no location.
    if text.contains(';') || text.contains('=') {
        return None;
    }
    Some(clamp_utf16(&text, MAX_LOCATION_LENGTH).into_owned())
}

fn elsewhere(kind: &str, location: Option<String>) -> BiSource {
    BiSource {
        kind: kind.to_string(),
        engine: None,
        server: None,
        database: None,
        location,
    }
}

fn extension_engine(kind_lower: &str) -> Option<&'static str> {
    Some(match kind_lower {
        "snowflake" => "snowflake",
        "googlebigquery" | "googlebigqueryaad" => "bigquery",
        "databricks" | "azuredatabricks" | "databricksmulticloud" => "databricks",
        "amazonredshift" => "redshift",
        "amazonathena" => "athena",
        "commondataservice" | "dataverse" | "cds" => "dataverse",
        _ => return None,
    })
}

fn dataverse_host(value: Option<&str>) -> Option<String> {
    let before_comma = value
        .unwrap_or_default()
        .split(',')
        .next()
        .unwrap_or_default();
    host_of_url((!before_comma.is_empty()).then_some(before_comma))
}

fn is_excel_file(lower: &str) -> bool {
    lower.ends_with(".xlsx")
        || lower.ends_with(".xlsm")
        || lower.ends_with(".xlsb")
        || lower.ends_with(".xls")
}

/// A data source of the scan (`datasourceInstances`), read as a [`BiSource`]
/// (`readPowerBiDatasource`): a database by its engine, server and database; anything else by its
/// type and where it is.
pub fn read_power_bi_datasource(value: Option<&Value>) -> Option<BiSource> {
    let datasource = read_object(value);
    let ds_type = text(datasource.get("datasourceType"));
    if ds_type.is_empty() {
        return None;
    }
    let details = read_object(datasource.get("connectionDetails"));
    let server = text(details.get("server"));
    let database_name = text(details.get("database"));
    let url = read_safe_location(details.get("url"));
    let path = read_safe_location(details.get("path"));

    let db = |engine: &str, srv: Option<&str>, db_name: Option<&str>| {
        bi_database_source(engine, srv, db_name)
    };

    Some(match ds_type.to_lowercase().as_str() {
        "sql" => db(
            "sqlserver",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "postgresql" => db(
            "postgresql",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "mysql" => db(
            "mysql",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "oracle" => db(
            "oracle",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "teradata" => db(
            "teradata",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "db2" => db(
            "db2",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "saphana" => db(
            "saphana",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "sybase" => db(
            "sybase",
            some(server).as_deref(),
            some(database_name).as_deref(),
        ),
        "analysisservices" => {
            if server.to_lowercase().starts_with("powerbi://") {
                let parts: Vec<String> = [
                    read_safe_location(details.get("server")),
                    some(database_name),
                ]
                .into_iter()
                .flatten()
                .collect();
                elsewhere(
                    "Power BI semantic model",
                    (!parts.is_empty()).then(|| parts.join(" / ")),
                )
            } else {
                let parts: Vec<String> = [some(server), some(database_name)]
                    .into_iter()
                    .flatten()
                    .collect();
                elsewhere(
                    "Analysis Services",
                    (!parts.is_empty()).then(|| parts.join(" / ")),
                )
            }
        }
        "extension" => {
            let kind = text(details.get("kind"));
            let kind_lower = kind.to_lowercase();
            let raw_path = read_text(details.get("path"), 2_000);
            let mut split = raw_path.split(';');
            let first = split.next().unwrap_or_default();
            let second = split.next();
            if let Some(engine) = extension_engine(&kind_lower) {
                let host_text = clamp_utf16(js_trim(first), MAX_TEXT_LENGTH).into_owned();
                if engine == "dataverse" {
                    let candidate = if !host_text.is_empty() {
                        host_text
                    } else {
                        read_text(details.get("url"), 2_000)
                    };
                    let dv_host = dataverse_host(some(candidate).as_deref());
                    db(engine, dv_host.as_deref(), None)
                } else {
                    let srv = if engine == "bigquery" {
                        None
                    } else {
                        some(host_text)
                    };
                    let db_opt = if engine == "redshift" {
                        second.and_then(|s| {
                            some(clamp_utf16(js_trim(s), MAX_TEXT_LENGTH).into_owned())
                        })
                    } else {
                        None
                    };
                    db(engine, srv.as_deref(), db_opt.as_deref())
                }
            } else if kind_lower.contains("dataflow") {
                elsewhere("Dataflow", None)
            } else {
                let first_val = Value::String(first.to_string());
                elsewhere(
                    if kind.is_empty() { &ds_type } else { &kind },
                    read_safe_location(Some(&first_val)),
                )
            }
        }
        "file" => {
            let lower = path.as_deref().unwrap_or_default().to_lowercase();
            let kind = if is_excel_file(&lower) {
                "Excel file"
            } else if lower.ends_with(".csv") {
                "CSV file"
            } else {
                "File"
            };
            elsewhere(kind, path)
        }
        "folder" => elsewhere("Folder", path),
        "sharepointlist" | "sharepoint" => elsewhere("SharePoint", url.or(path)),
        "web" => {
            let is_sharepoint = url
                .as_deref()
                .is_some_and(|u| u.to_lowercase().contains(".sharepoint.com"));
            elsewhere(if is_sharepoint { "SharePoint" } else { "Web" }, url)
        }
        "odata" => elsewhere("OData feed", url),
        "azureblobs" => {
            let parts: Vec<String> = [text(details.get("account")), text(details.get("domain"))]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            elsewhere(
                "Azure Blob Storage",
                (!parts.is_empty()).then(|| parts.join(".")),
            )
        }
        "azuredatalakestorage" => elsewhere(
            "Azure Data Lake Storage",
            url.or(path).or_else(|| some(server)),
        ),
        "commondataservice" | "dataverse" | "cds" => {
            let candidate = if !server.is_empty() {
                server
            } else {
                read_text(details.get("url"), 2_000)
            };
            let dv_host = dataverse_host(some(candidate).as_deref());
            db("dataverse", dv_host.as_deref(), None)
        }
        _ => elsewhere(&ds_type, url.or(path)),
    })
}

fn read_usages(item: &Map<String, Value>, instances: &HashMap<String, BiSource>) -> Vec<BiSource> {
    read_array(field(item, "datasourceUsages"))
        .into_iter()
        .chain(read_array(field(item, "misconfiguredDatasourceUsages")))
        .filter_map(|usage| {
            let id = id_of(read_object(Some(&usage)).get("datasourceInstanceId"));
            instances.get(&id).cloned()
        })
        .collect()
}

fn read_dataflow(
    dataflow: &Map<String, Value>,
    instances: &HashMap<String, BiSource>,
) -> Option<PowerBiDataflowRead> {
    let id = id_of(dataflow.get("objectId"));
    if id.is_empty() {
        return None;
    }
    let modified_at = read_date(dataflow.get("modifiedDateTime"))
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));
    let name = text(dataflow.get("name"));
    Some(PowerBiDataflowRead {
        name: if name.is_empty() { id.clone() } else { name },
        id,
        modified_at,
        sources: unique_sources(read_usages(dataflow, instances)),
    })
}

fn unique_strings(iter: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    iter.into_iter()
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect()
}

fn read_dataset(
    dataset: &Map<String, Value>,
    instances: &HashMap<String, BiSource>,
) -> Option<PowerBiDatasetRead> {
    let dataset_id = read_text(dataset.get("id"), MAX_ID_LENGTH);
    if dataset_id.is_empty() {
        return None;
    }
    let raw_tables: Vec<Map<String, Value>> = read_array(dataset.get("tables"))
        .into_iter()
        .map(|v| read_object(Some(&v)))
        .collect();
    let pq_tables: Vec<PowerQueryTable> = raw_tables
        .iter()
        .map(|table| PowerQueryTable {
            name: text(table.get("name")),
            sources: read_array(table.get("source"))
                .into_iter()
                .map(|src| {
                    read_text(
                        read_object(Some(&src)).get("expression"),
                        MAX_EXPRESSION_LENGTH,
                    )
                })
                .filter(|s| !s.is_empty())
                .collect(),
        })
        .collect();
    let pq_expressions: Vec<PowerQueryExpression> = read_array(dataset.get("expressions"))
        .into_iter()
        .map(|val| {
            let expr = read_object(Some(&val));
            PowerQueryExpression {
                name: text(expr.get("name")),
                expression: read_text(expr.get("expression"), MAX_EXPRESSION_LENGTH),
            }
        })
        .collect();
    let power_query = read_power_query_dataset(&PowerQueryDataset {
        tables: pq_tables,
        expressions: pq_expressions,
    });
    let usages = read_usages(dataset, instances);
    let mut all_sources = usages.clone();
    // Where Power BI listed no data source, the databases its queries connect to.
    if usages.is_empty() {
        all_sources.extend(power_query.sources.iter().map(|found| {
            bi_database_source(
                &found.engine,
                found.host.as_deref(),
                found.database.as_deref(),
            )
        }));
    }
    let has_queries = raw_tables.iter().any(|table| {
        read_array(table.get("source"))
            .iter()
            .any(|src| !text(read_object(Some(src)).get("expression")).is_empty())
    });
    let name = text(dataset.get("name"));
    Some(PowerBiDatasetRead {
        name: if name.is_empty() {
            dataset_id.clone()
        } else {
            name
        },
        dataset_id,
        tables: unique_tables(power_query.tables),
        sources: unique_sources(all_sources),
        has_tables: !raw_tables.is_empty(),
        has_queries,
        schema_error: some(read_text(dataset.get("schemaRetrievalError"), 300)),
        upstream_dataset_ids: unique_strings(
            read_array(field(dataset, "upstreamDatasets"))
                .iter()
                .map(|u| id_of(read_object(Some(u)).get("targetDatasetId"))),
        ),
        dataflow_ids: unique_strings(
            read_array(field(dataset, "upstreamDataflows"))
                .iter()
                .map(|u| id_of(read_object(Some(u)).get("targetDataflowId"))),
        ),
        dataflow_entities: power_query.dataflow_entities,
    })
}

fn read_items(workspace: &Map<String, Value>) -> Vec<PowerBiItem> {
    let mut items = Vec::new();
    let workspace_id = read_text(workspace.get("id"), MAX_ID_LENGTH);
    let folder = some(text(workspace.get("name")));

    for report_val in read_array(workspace.get("reports")) {
        let report = read_object(Some(&report_val));
        let id = read_text(report.get("id"), MAX_ID_LENGTH);
        if id.is_empty() || items.len() >= MAX_ITEMS_PER_WORKSPACE {
            continue;
        }
        let dataset_id = id_of(report.get("datasetId"));
        let name = text(report.get("name"));
        let owner =
            some(text(report.get("modifiedBy"))).or_else(|| some(text(report.get("createdBy"))));
        items.push(PowerBiItem {
            name: if name.is_empty() {
                format!("Report {id}")
            } else {
                name
            },
            url: format!(
                "https://app.powerbi.com/groups/{}/reports/{}",
                encode(&workspace_id),
                encode(&id)
            ),
            folder: folder.clone(),
            owner,
            changed_at: read_date(report.get("modifiedDateTime")),
            dataset_ids: if dataset_id.is_empty() {
                Vec::new()
            } else {
                vec![dataset_id]
            },
            external_id: id,
        });
    }

    for dashboard_val in read_array(workspace.get("dashboards")) {
        let dashboard = read_object(Some(&dashboard_val));
        let id = read_text(dashboard.get("id"), MAX_ID_LENGTH);
        if id.is_empty() || items.len() >= MAX_ITEMS_PER_WORKSPACE {
            continue;
        }
        let name = text(dashboard.get("displayName"));
        let dataset_ids = unique_strings(
            read_array(dashboard.get("tiles"))
                .iter()
                .map(|tile| id_of(read_object(Some(tile)).get("datasetId"))),
        );
        items.push(PowerBiItem {
            name: if name.is_empty() {
                format!("Dashboard {id}")
            } else {
                name
            },
            url: format!(
                "https://app.powerbi.com/groups/{}/dashboards/{}",
                encode(&workspace_id),
                encode(&id)
            ),
            folder: folder.clone(),
            owner: None,
            changed_at: None,
            dataset_ids,
            external_id: id,
        });
    }

    items
}

/// Each workspace of the scan's results, read on its own (`readPowerBiWorkspaces`): its reports
/// and dashboards, its datasets with their own tables and data sources, and its dataflows. A
/// workspace Power BI says is deleted or being removed is left out, as one it did not return is.
pub fn read_power_bi_workspaces(results: &[Map<String, Value>]) -> Vec<PowerBiWorkspaceRead> {
    let mut workspaces = Vec::new();
    for result in results {
        let mut instances: HashMap<String, BiSource> = HashMap::new();
        for instance in read_array(result.get("datasourceInstances"))
            .into_iter()
            .chain(read_array(result.get("misconfiguredDatasourceInstances")))
        {
            let id = id_of(read_object(Some(&instance)).get("datasourceId"));
            if let Some(source) = read_power_bi_datasource(Some(&instance)) {
                if !id.is_empty() {
                    instances.insert(id, source);
                }
            }
        }
        for value in read_array(result.get("workspaces")) {
            let workspace = read_object(Some(&value));
            let id = id_of(workspace.get("id"));
            let state = text(workspace.get("state")).to_lowercase();
            if id.is_empty() || matches!(state.as_str(), "deleted" | "removing") {
                continue;
            }
            workspaces.push(PowerBiWorkspaceRead {
                id,
                name: some(text(workspace.get("name"))),
                on_capacity: workspace.get("isOnDedicatedCapacity") == Some(&Value::Bool(true)),
                items: read_items(&workspace),
                datasets: read_array(workspace.get("datasets"))
                    .iter()
                    .filter_map(|ds| read_dataset(&read_object(Some(ds)), &instances))
                    .collect(),
                dataflows: read_array(workspace.get("dataflows"))
                    .iter()
                    .filter_map(|df| read_dataflow(&read_object(Some(df)), &instances))
                    .collect(),
                scanned_at: None,
                trimmed: None,
            });
        }
    }
    workspaces
}

/// Every dataflow the workspaces' scans name (`indexWorkspaceDataflows`).
pub fn index_workspace_dataflows(workspaces: &[PowerBiWorkspaceRead]) -> PowerBiDataflowIndex {
    let names: Vec<PowerBiDataflowName> = workspaces
        .iter()
        .flat_map(|workspace| {
            workspace
                .dataflows
                .iter()
                .map(|dataflow| PowerBiDataflowName {
                    id: dataflow.id.clone(),
                    name: dataflow.name.clone(),
                    workspace_id: workspace.id.clone(),
                    modified_at: dataflow.modified_at.clone(),
                })
        })
        .collect();
    index_power_bi_dataflows(&names)
}

/// The workspaces whose reports and dashboards a read shows, in turn, with those it shows of
/// each (`getShownPowerBiItems`): at most `max_items` in all. A trimmed workspace's keep their
/// place, shown as none until it is scanned again.
pub fn get_shown_power_bi_items(
    workspaces: &[PowerBiWorkspaceRead],
    max_items: usize,
) -> Vec<PowerBiShownItems<'_>> {
    let mut shown = Vec::new();
    let mut count = 0;
    for workspace in workspaces {
        if count >= max_items {
            break;
        }
        if let Some(trim) = &workspace.trimmed {
            if trim.item_count > 0 {
                shown.push(PowerBiShownItems {
                    workspace,
                    items: Vec::new(),
                });
                count += trim.item_count;
            }
            continue;
        }
        let take = max_items - count;
        let items: Vec<PowerBiItem> = workspace.items.iter().take(take).cloned().collect();
        if !items.is_empty() {
            count += items.len();
            shown.push(PowerBiShownItems { workspace, items });
        }
    }
    shown
}

struct ComposedDataset {
    dataset: PowerBiDataset,
    upstream_ids: Vec<String>,
}

/// The tenant put together from its workspaces, each read on its own (`composePowerBiScan`).
pub fn compose_power_bi_scan(
    workspaces: &[PowerBiWorkspaceRead],
    max_items: usize,
    dataflow_definitions: &HashMap<String, PowerBiDataflowDefinition>,
) -> PowerBiScanRead {
    let index = index_workspace_dataflows(workspaces);
    let mut composed: HashMap<String, ComposedDataset> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for workspace in workspaces {
        for read in &workspace.datasets {
            let resolution =
                resolve_dataflow_entities(&read.dataflow_entities, dataflow_definitions, &index);
            let dataflow_ids = unique_strings(
                read.dataflow_ids.iter().cloned().chain(
                    read.dataflow_entities
                        .iter()
                        .filter_map(|entity| find_dataflow_id(entity, &index)),
                ),
            );
            let mut tables = read.tables.clone();
            tables.extend(resolution.tables);
            let mut sources = read.sources.clone();
            sources.extend(resolution.sources);
            sources.extend(dataflow_ids.iter().map(|id| {
                let loc = index
                    .by_id
                    .get(id)
                    .map(|df| df.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| id.clone());
                elsewhere("Dataflow", Some(loc))
            }));
            let key = read.dataset_id.to_lowercase();
            if !composed.contains_key(&key) {
                order.push(key.clone());
            }
            composed.insert(
                key,
                ComposedDataset {
                    dataset: PowerBiDataset {
                        dataset_id: read.dataset_id.clone(),
                        name: read.name.clone(),
                        workspace_id: workspace.id.clone(),
                        workspace: workspace.name.clone(),
                        on_capacity: workspace.on_capacity,
                        tables: unique_tables(tables),
                        sources: unique_sources(sources),
                        has_tables: read.has_tables,
                        has_queries: read.has_queries,
                        schema_error: read.schema_error.clone(),
                        reads_dataflows: !dataflow_ids.is_empty(),
                        dataflow_entities: read.dataflow_entities.clone(),
                        has_pending_dataflows: resolution.is_pending,
                        dataflow_error: resolution.unread_reasons.into_iter().next(),
                    },
                    upstream_ids: read.upstream_dataset_ids.clone(),
                },
            );
        }
    }

    // A composite model charts its upstream datasets' tables too, and reads their dataflows.
    let mut datasets: HashMap<String, PowerBiDataset> = HashMap::new();
    for dataset_id in &order {
        let Some(entry) = composed.get(dataset_id) else {
            continue;
        };
        let mut tables = entry.dataset.tables.clone();
        let mut sources = entry.dataset.sources.clone();
        let mut dataflow_entities = entry.dataset.dataflow_entities.clone();
        let mut reads_dataflows = entry.dataset.reads_dataflows;
        let mut has_pending_dataflows = entry.dataset.has_pending_dataflows;
        let mut dataflow_error = entry.dataset.dataflow_error.clone();
        let mut visited: HashSet<String> = HashSet::from([dataset_id.clone()]);
        let mut frontier: Vec<String> = entry.upstream_ids.clone();

        for _depth in 0..MAX_UPSTREAM_DEPTH {
            if frontier.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for upstream_id in frontier {
                if visited.contains(&upstream_id) {
                    continue;
                }
                let Some(upstream) = composed.get(&upstream_id) else {
                    continue;
                };
                visited.insert(upstream_id);
                tables.extend(upstream.dataset.tables.iter().cloned());
                sources.extend(upstream.dataset.sources.iter().cloned());
                dataflow_entities.extend(upstream.dataset.dataflow_entities.iter().cloned());
                reads_dataflows = reads_dataflows || upstream.dataset.reads_dataflows;
                has_pending_dataflows =
                    has_pending_dataflows || upstream.dataset.has_pending_dataflows;
                if dataflow_error.is_none() {
                    dataflow_error = upstream.dataset.dataflow_error.clone();
                }
                next.extend(upstream.upstream_ids.iter().cloned());
            }
            frontier = next;
        }

        datasets.insert(
            dataset_id.clone(),
            PowerBiDataset {
                tables: unique_tables(tables),
                sources: unique_sources(sources),
                reads_dataflows,
                dataflow_entities: unique_dataflow_entities(dataflow_entities),
                has_pending_dataflows,
                dataflow_error,
                ..entry.dataset.clone()
            },
        );
    }

    let items: Vec<PowerBiItem> = get_shown_power_bi_items(workspaces, max_items)
        .into_iter()
        .flat_map(|shown| shown.items)
        .collect();

    PowerBiScanRead {
        datasets,
        dataset_order: order,
        items,
    }
}

/// The dataflow entities the datasets of the reports and dashboards read
/// (`getChartedDataflowEntities`).
pub fn get_charted_dataflow_entities(scan: &PowerBiScanRead) -> Vec<PowerQueryDataflowEntity> {
    let entities = scan
        .items
        .iter()
        .flat_map(|item| {
            item.dataset_ids.iter().flat_map(|dataset_id| {
                scan.datasets
                    .get(dataset_id)
                    .map(|ds| ds.dataflow_entities.as_slice())
                    .unwrap_or(&[])
                    .iter()
                    .cloned()
            })
        })
        .collect();
    unique_dataflow_entities(entities)
}

/// The scan's results read (`readPowerBiScan`): every dataset with its tables and data sources,
/// and every report and dashboard.
#[cfg(test)]
pub fn read_power_bi_scan(
    results: &[Map<String, Value>],
    max_items: usize,
    dataflow_definitions: &HashMap<String, PowerBiDataflowDefinition>,
) -> PowerBiScanRead {
    compose_power_bi_scan(
        &read_power_bi_workspaces(results),
        max_items,
        dataflow_definitions,
    )
}

/// The tables of several datasets, each once (`getPowerBiTables`).
pub fn get_power_bi_tables(
    datasets: &HashMap<String, PowerBiDataset>,
    dataset_ids: &[String],
) -> Vec<BiTableRef> {
    let tables = dataset_ids
        .iter()
        .flat_map(|id| {
            datasets
                .get(id)
                .map(|ds| ds.tables.as_slice())
                .unwrap_or(&[])
                .iter()
                .cloned()
        })
        .collect();
    unique_tables(tables)
}

/// What an item is built on (`getPowerBiUpstream`): its datasets, and where their data comes
/// from.
pub fn get_power_bi_upstream(
    datasets: &HashMap<String, PowerBiDataset>,
    dataset_ids: &[String],
) -> DashboardUpstream {
    let found: Vec<&PowerBiDataset> = dataset_ids
        .iter()
        .filter_map(|id| datasets.get(id))
        .collect();
    let ds_list: Vec<DashboardDataset> = found
        .iter()
        .take(MAX_DATA_DASHBOARD_DATASETS)
        .map(|ds| DashboardDataset {
            id: Some(ds.dataset_id.to_lowercase()),
            name: ds.name.clone(),
            workspace: ds.workspace.clone(),
            sources: ds
                .sources
                .iter()
                .take(MAX_DATA_DASHBOARD_SOURCES)
                .cloned()
                .collect(),
        })
        .collect();
    let all_sources: Vec<BiSource> = found
        .iter()
        .flat_map(|ds| ds.sources.iter().cloned())
        .collect();
    let sources: Vec<BiSource> = unique_sources(all_sources)
        .into_iter()
        .take(MAX_DATA_DASHBOARD_SOURCES)
        .collect();
    DashboardUpstream {
        datasets: ds_list,
        sources,
    }
}

/// What the scan said of the datasets behind the reports and dashboards read
/// (`getPowerBiDatasetFacts`).
pub fn get_power_bi_dataset_facts(datasets: &[&PowerBiDataset]) -> Value {
    let has_text = |value: &Option<String>| value.as_deref().is_some_and(|s| !s.is_empty());
    json!({
        "count": datasets.len(),
        "withTables": datasets.iter().filter(|ds| ds.has_tables).count(),
        "withQueries": datasets.iter().filter(|ds| ds.has_queries).count(),
        "withSchemaError": datasets.iter().filter(|ds| has_text(&ds.schema_error)).count(),
        "schemaError": datasets
            .iter()
            .find_map(|ds| ds.schema_error.as_deref().filter(|s| !s.is_empty())),
        "readingDataflows": datasets.iter().filter(|ds| ds.reads_dataflows).count(),
        "withUnreadDataflows": datasets.iter().filter(|ds| has_text(&ds.dataflow_error)).count(),
        "withPendingDataflows": datasets
            .iter()
            .filter(|ds| ds.has_pending_dataflows && !has_text(&ds.dataflow_error))
            .count(),
        "dataflowError": datasets
            .iter()
            .find_map(|ds| ds.dataflow_error.as_deref().filter(|s| !s.is_empty())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    impl PowerBiScanRead {
        /// Datasets in the order their workspaces listed them.
        fn datasets_in_order(&self) -> Vec<&PowerBiDataset> {
            self.dataset_order
                .iter()
                .filter_map(|id| self.datasets.get(id))
                .collect()
        }
    }

    #[test]
    fn covers_safe_location_every_power_bi_datasource_type_dataflows_and_dataset_facts() {
        // read_safe_location & read_date.
        assert_eq!(read_safe_location(None), None);
        assert_eq!(read_safe_location(Some(&json!(""))), None);
        assert_eq!(
            read_safe_location(Some(&json!(
                "https://u:p@contoso.sharepoint.com:8443/sites/bi/?q=1#h"
            ))),
            Some("https://contoso.sharepoint.com:8443/sites/bi".into())
        );
        assert_eq!(
            read_safe_location(Some(&json!("Server=a;Password=b"))),
            None
        );
        assert_eq!(
            read_safe_location(Some(&json!("C:\\Reports\\sales.xlsx"))),
            Some("C:\\Reports\\sales.xlsx".into())
        );
        assert!(read_date(Some(&json!("2026-06-01T12:00:00Z"))).is_some());
        assert!(read_date(Some(&json!(1_700_000_000_000_i64))).is_some());
        assert!(read_date(Some(&json!(true))).is_none());

        // Every direct database datasourceType.
        for (ds_type, expected_engine) in [
            ("Sql", Some("sqlserver")),
            ("PostgreSql", Some("postgresql")),
            ("MySql", Some("mysql")),
            ("Oracle", Some("oracle")),
            ("Teradata", None),
            ("Db2", None),
            ("SapHana", None),
            ("Sybase", None),
        ] {
            let src = read_power_bi_datasource(Some(&json!({
                "datasourceType": ds_type,
                "connectionDetails": { "server": "db.local", "database": "analytics" }
            })));
            assert!(src.is_some());
            assert_eq!(
                src.as_ref().and_then(|s| s.engine.as_deref()),
                expected_engine
            );
        }

        // Empty datasourceType -> None.
        assert_eq!(read_power_bi_datasource(Some(&json!({}))), None);

        // AnalysisServices: Power BI semantic model vs SSAS.
        let pbi_sm = read_power_bi_datasource(Some(&json!({
            "datasourceType": "AnalysisServices",
            "connectionDetails": { "server": "powerbi://api.powerbi.com/v1.0/myorg/ws", "database": "Sales" }
        })));
        assert_eq!(
            pbi_sm.as_ref().map(|s| s.kind.as_str()),
            Some("Power BI semantic model")
        );
        let ssas = read_power_bi_datasource(Some(&json!({
            "datasourceType": "AnalysisServices",
            "connectionDetails": { "server": "ssas.corp", "database": "Cube" }
        })));
        assert_eq!(
            ssas.as_ref().map(|s| s.kind.as_str()),
            Some("Analysis Services")
        );

        // Extension datasourceTypes (all warehouse engines + dataflow + custom).
        for (kind, path, engine) in [
            (
                "Snowflake",
                "acme.snowflakecomputing.com;WH",
                Some("snowflake"),
            ),
            ("GoogleBigQuery", "ignored", Some("bigquery")),
            (
                "Databricks",
                "adb.azuredatabricks.net;/sql/1",
                Some("databricks"),
            ),
            ("AmazonRedshift", "rs.aws.local;prod", Some("redshift")),
            ("AmazonAthena", "AthenaDSN", Some("athena")),
            (
                "Dataverse",
                "contoso.crm.dynamics.com,5558",
                Some("dataverse"),
            ),
        ] {
            let src = read_power_bi_datasource(Some(&json!({
                "datasourceType": "Extension",
                "connectionDetails": { "kind": kind, "path": path }
            })));
            assert_eq!(
                src.as_ref().and_then(|s| s.engine.as_deref()),
                engine,
                "{kind}"
            );
        }
        let dv_url_ext = read_power_bi_datasource(Some(&json!({
            "datasourceType": "Extension",
            "connectionDetails": { "kind": "CommonDataService", "url": "https://org.crm.dynamics.com" }
        })));
        assert_eq!(
            dv_url_ext.as_ref().and_then(|s| s.engine.as_deref()),
            Some("dataverse")
        );
        let df_ext = read_power_bi_datasource(Some(&json!({
            "datasourceType": "Extension",
            "connectionDetails": { "kind": "PowerBI.Dataflows" }
        })));
        assert_eq!(df_ext.as_ref().map(|s| s.kind.as_str()), Some("Dataflow"));
        let other_ext = read_power_bi_datasource(Some(&json!({
            "datasourceType": "Extension",
            "connectionDetails": { "kind": "CustomConn", "path": "https://api.example.com/v1" }
        })));
        assert_eq!(
            other_ext.as_ref().map(|s| s.kind.as_str()),
            Some("CustomConn")
        );
        let nameless_ext = read_power_bi_datasource(Some(&json!({
            "datasourceType": "Extension",
            "connectionDetails": { "path": "https://api.example.com/v2" }
        })));
        assert_eq!(
            nameless_ext.as_ref().map(|s| s.kind.as_str()),
            Some("Extension")
        );

        // File (Excel, CSV, generic), Folder, SharePoint, Web (SharePoint vs Web), OData, Azure Blobs, ADLS, CDS, fallback.
        assert_eq!(
            read_power_bi_datasource(Some(
                &json!({"datasourceType": "File", "connectionDetails": {"path": "/a/b.xlsx"}})
            ))
            .as_ref()
            .map(|s| s.kind.as_str()),
            Some("Excel file")
        );
        assert_eq!(
            read_power_bi_datasource(Some(
                &json!({"datasourceType": "File", "connectionDetails": {"path": "/a/b.csv"}})
            ))
            .as_ref()
            .map(|s| s.kind.as_str()),
            Some("CSV file")
        );
        assert_eq!(
            read_power_bi_datasource(Some(
                &json!({"datasourceType": "File", "connectionDetails": {"path": "/a/b.parquet"}})
            ))
            .as_ref()
            .map(|s| s.kind.as_str()),
            Some("File")
        );
        assert_eq!(
            read_power_bi_datasource(Some(
                &json!({"datasourceType": "Folder", "connectionDetails": {"path": "/data"}})
            ))
            .as_ref()
            .map(|s| s.kind.as_str()),
            Some("Folder")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "SharePointList", "connectionDetails": {"url": "https://sp.local/site"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("SharePoint")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "Web", "connectionDetails": {"url": "https://acme.sharepoint.com/sites/x"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("SharePoint")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "Web", "connectionDetails": {"url": "https://example.com/feed"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("Web")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "OData", "connectionDetails": {"url": "https://api.example.com/odata"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("OData feed")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "AzureBlobs", "connectionDetails": {"account": "acct", "domain": "blob.core.windows.net"}})))
                .as_ref()
                .and_then(|s| s.location.as_deref()),
            Some("acct.blob.core.windows.net")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "AzureDataLakeStorage", "connectionDetails": {"server": "lake.dfs.core.windows.net"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("Azure Data Lake Storage")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "CDS", "connectionDetails": {"url": "https://org.crm.dynamics.com"}})))
                .as_ref()
                .and_then(|s| s.engine.as_deref()),
            Some("dataverse")
        );
        assert_eq!(
            read_power_bi_datasource(Some(&json!({"datasourceType": "CustomApi", "connectionDetails": {"url": "https://x.io"}})))
                .as_ref()
                .map(|s| s.kind.as_str()),
            Some("CustomApi")
        );

        // read_dataflow + scan read + datasets_in_order + get_power_bi_dataset_facts.
        let mut instances = HashMap::new();
        if let Some(src) = pbi_sm {
            instances.insert("inst-1".to_string(), src);
        }
        assert!(read_dataflow(&Map::new(), &instances).is_none());
        let df_obj = json!({
            "objectId": "df-1",
            "modifiedDateTime": "2026-06-01T12:00:00Z",
            "datasourceUsages": [{"datasourceInstanceId": "inst-1"}]
        });
        if let Some(obj) = df_obj.as_object() {
            let df = read_dataflow(obj, &instances);
            assert!(df
                .as_ref()
                .is_some_and(|d| d.name == "df-1" && d.sources.len() == 1));
        }

        let scan_chunk = json!({
            "workspaces": [{
                "id": "ws-1",
                "name": "Finance",
                "dataflows": [{
                    "objectId": "df-missing",
                    "name": "Missing DF"
                }],
                "datasets": [{
                    "id": "ds-1",
                    "name": "Revenue",
                    "schemaRetrievalError": "AS disabled",
                    "upstreamDataflows": [{"targetDataflowId": "df-missing", "groupId": "ws-1"}]
                }],
                "reports": [{ "id": "rep-1", "name": "Rev Report", "datasetId": "ds-1" }]
            }],
            "datasourceInstances": []
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let scan = read_power_bi_scan(&[scan_chunk], 100, &HashMap::new());
        let ordered = scan.datasets_in_order();
        assert_eq!(ordered.len(), 1);
        let facts = get_power_bi_dataset_facts(&ordered);
        assert_eq!(facts["withSchemaError"], json!(1));
        assert_eq!(facts["readingDataflows"], json!(1));
        assert!(get_power_bi_tables(&scan.datasets, &["ds-1".into()]).is_empty());
        assert_eq!(
            get_power_bi_upstream(&scan.datasets, &["ds-1".into()])
                .datasets
                .len(),
            1
        );
    }
}
