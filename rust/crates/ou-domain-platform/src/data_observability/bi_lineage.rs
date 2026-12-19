//! What a BI tool says its dashboards are built on, and why they are, or are not, on watched
//! tables (Node's `Types/DataObservability/DataBiLineage.ts`, at `9d77202ce4e`): a dashboard's
//! datasets and the data sources they are loaded from (`DataDashboard.upstream`), and a tool's
//! summary of what keeps its dashboards off watched tables (`DataBiConnection.lineageSummary`).

use crate::data_observability::js::{clamp_utf16, js_trim};
use serde_json::{json, Map, Value};

/// The most data sources kept with one dashboard.
pub const MAX_DATA_DASHBOARD_SOURCES: usize = 10;
/// The most datasets kept with one dashboard.
pub const MAX_DATA_DASHBOARD_DATASETS: usize = 10;
/// The most data sources kept with one tool's summary.
pub const MAX_DATA_BI_LINEAGE_SOURCES: usize = 25;
/// The most unwatched tables a summary names.
pub const MAX_DATA_BI_UNWATCHED_TABLES: usize = 10;

const MAX_TEXT_LENGTH: usize = 500;

/// What keeps a tool's dashboards off watched tables (`DataBiLineageProblem`).
pub const DATA_BI_LINEAGE_PROBLEMS: [&str; 9] = [
    "NoDatabases",
    "NoTablesFromTool",
    "NoQueriesFromTool",
    "DatabasesNotConnected",
    "TablesNotWatched",
    "EntitySetsUnknown",
    "Dataflows",
    "SchemaErrors",
    "NotDatabases",
];

/// Where a dashboard's data comes from, as its tool describes it (`DataBiSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiSource {
    /// What it is, in words: SQL Server, Snowflake, SharePoint, Excel file, Web, Dataflow...
    pub kind: String,
    /// A database's engine as OneUptime names it; none for anything else.
    pub engine: Option<String>,
    /// Its server.
    pub server: Option<String>,
    /// Its database.
    pub database: Option<String>,
    /// Where it is when it is no database: a file's path, a web address, a dataflow's name.
    pub location: Option<String>,
}

impl BiSource {
    /// The source as it is kept and sent.
    pub fn to_json(&self) -> Value {
        json!({
            "type": self.kind,
            "engine": self.engine,
            "server": self.server,
            "database": self.database,
            "location": self.location,
        })
    }

    /// Its name, as a map's card says it (`getDataBiSourceName`).
    pub fn name(&self) -> String {
        let database: Vec<&str> = [self.server.as_deref(), self.database.as_deref()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        if !database.is_empty() {
            return database.join(" / ");
        }
        self.location
            .clone()
            .filter(|location| !location.is_empty())
            .unwrap_or_else(|| self.kind.clone())
    }

    /// Whether it is a database OneUptime could watch: one it names an engine of.
    pub fn is_database(&self) -> bool {
        self.engine
            .as_deref()
            .is_some_and(|engine| !engine.is_empty())
    }
}

/// A dataset a dashboard charts (a Power BI semantic model), and where its data comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardDataset {
    /// Its id in the tool, in lower case.
    pub id: Option<String>,
    /// Its name.
    pub name: String,
    /// Its workspace.
    pub workspace: Option<String>,
    /// Where its data comes from.
    pub sources: Vec<BiSource>,
}

/// What a dashboard is built on, as its tool says (`DataDashboardUpstream`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashboardUpstream {
    /// Its datasets.
    pub datasets: Vec<DashboardDataset>,
    /// Every dataset's sources together, each once.
    pub sources: Vec<BiSource>,
}

fn text(value: Option<&Value>) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    (!text.is_empty()).then(|| clamp_utf16(text, MAX_TEXT_LENGTH).into_owned())
}

fn count(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= 0.0)
        // Whole and not negative: what a count can be cast to.
        .map_or(0, |number| number.floor() as u64)
}

fn items(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A source as kept, strictly (`readDataBiSource`): none without a type.
pub fn read_bi_source(value: &Value) -> Option<BiSource> {
    let source = value.as_object()?;
    Some(BiSource {
        kind: text(source.get("type"))?,
        engine: text(source.get("engine")),
        server: text(source.get("server")),
        database: text(source.get("database")),
        location: text(source.get("location")),
    })
}

/// What a dashboard is built on as kept, strictly (`readDataDashboardUpstream`).
pub fn read_dashboard_upstream(value: Option<&Value>) -> Option<DashboardUpstream> {
    let upstream = value?.as_object()?;
    let datasets = items(upstream.get("datasets"))
        .iter()
        .filter_map(|item| {
            let dataset = item.as_object()?;
            Some(DashboardDataset {
                name: text(dataset.get("name"))?,
                id: text(dataset.get("id")).map(|id| id.to_lowercase()),
                workspace: text(dataset.get("workspace")),
                sources: items(dataset.get("sources"))
                    .iter()
                    .filter_map(read_bi_source)
                    .take(MAX_DATA_DASHBOARD_SOURCES)
                    .collect(),
            })
        })
        .take(MAX_DATA_DASHBOARD_DATASETS)
        .collect();
    Some(DashboardUpstream {
        datasets,
        sources: items(upstream.get("sources"))
            .iter()
            .filter_map(read_bi_source)
            .take(MAX_DATA_DASHBOARD_SOURCES)
            .collect(),
    })
}

/// A tool's summary as kept, strictly (`readDataBiLineageSummary`), as it is sent back: none when
/// none was kept.
pub fn read_bi_lineage_summary(value: Option<&Value>) -> Option<Value> {
    let summary = value?.as_object()?;
    let mut read = Map::new();
    for key in [
        "dashboardCount",
        "dashboardsOnWatchedTables",
        "tableCount",
        "matchedTableCount",
        "moreSourceCount",
    ] {
        read.insert(key.to_string(), json!(count(summary.get(key))));
    }
    read.insert(
        "datasets".to_string(),
        summary
            .get("datasets")
            .and_then(Value::as_object)
            .map_or(Value::Null, |facts| {
                let mut kept = Map::new();
                for key in [
                    "count",
                    "withTables",
                    "withQueries",
                    "withSchemaError",
                    "readingDataflows",
                ] {
                    kept.insert(key.to_string(), json!(count(facts.get(key))));
                }
                kept.insert(
                    "schemaError".to_string(),
                    json!(text(facts.get("schemaError"))),
                );
                // Kept only where counted, so a summary from before reads as it was kept.
                for key in ["withUnreadDataflows", "withPendingDataflows"] {
                    if facts.contains_key(key) {
                        kept.insert(key.to_string(), json!(count(facts.get(key))));
                    }
                }
                if facts.contains_key("dataflowError") {
                    kept.insert(
                        "dataflowError".to_string(),
                        json!(text(facts.get("dataflowError"))),
                    );
                }
                Value::Object(kept)
            }),
    );
    let sources: Vec<Value> = items(summary.get("sources"))
        .iter()
        .filter_map(|item| {
            let source = read_bi_source(item)?;
            let fields = item.as_object()?;
            let mut kept = source.to_json();
            if let Some(kept) = kept.as_object_mut() {
                for key in ["readerCount", "tableCount", "matchedTableCount"] {
                    kept.insert(key.to_string(), json!(count(fields.get(key))));
                }
                for key in ["dataStoreId", "connectKind", "connectionExample"] {
                    kept.insert(key.to_string(), json!(text(fields.get(key))));
                }
            }
            Some(kept)
        })
        .take(MAX_DATA_BI_LINEAGE_SOURCES)
        .collect();
    read.insert("sources".to_string(), Value::Array(sources));
    let names = |key: &str| -> Value {
        Value::Array(
            items(summary.get(key))
                .iter()
                .filter_map(|item| text(Some(item)))
                .take(MAX_DATA_BI_UNWATCHED_TABLES)
                .map(Value::String)
                .collect(),
        )
    };
    read.insert("unwatchedTables".to_string(), names("unwatchedTables"));
    if summary.contains_key("unknownEntitySets") {
        read.insert("unknownEntitySets".to_string(), names("unknownEntitySets"));
    }
    let problems: Vec<Value> = items(summary.get("problems"))
        .iter()
        .filter(|problem| {
            problem
                .as_str()
                .is_some_and(|problem| DATA_BI_LINEAGE_PROBLEMS.contains(&problem))
        })
        .cloned()
        .collect();
    read.insert("problems".to_string(), Value::Array(problems));
    Some(Value::Object(read))
}

/// Whether a tool's dashboards were read but are on no watched table, with a reason to say
/// (`isDataBiToolOffTables`).
pub fn is_bi_tool_off_tables(
    dashboard_count: Option<i64>,
    matched_table_count: Option<i64>,
    summary: Option<&Value>,
) -> bool {
    dashboard_count.unwrap_or(0) > 0
        && matched_table_count.unwrap_or(0) == 0
        && summary
            .and_then(|summary| summary.get("problems"))
            .and_then(Value::as_array)
            .is_some_and(|problems| !problems.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_dashboard_is_built_on_is_read_strictly() {
        let upstream = read_dashboard_upstream(Some(&json!({
            "datasets": [
                { "id": "ABC", "name": " Sales ", "workspace": "Finance",
                  "sources": [{ "type": "SQL Server", "engine": "sqlserver", "server": "db1", "database": "sales" },
                              { "engine": "postgresql" }] },
                { "name": "" },
            ],
            "sources": [{ "type": "Web", "location": "https://example.com/data.csv" }],
        })));
        assert!(upstream.is_some());
        let upstream = upstream.unwrap_or_default();
        assert_eq!(upstream.datasets.len(), 1);
        assert_eq!(upstream.datasets[0].id.as_deref(), Some("abc"));
        assert_eq!(upstream.datasets[0].name, "Sales");
        assert_eq!(upstream.datasets[0].sources.len(), 1);
        assert_eq!(upstream.datasets[0].sources[0].name(), "db1 / sales");
        assert!(upstream.datasets[0].sources[0].is_database());
        assert_eq!(upstream.sources[0].name(), "https://example.com/data.csv");
        assert!(!upstream.sources[0].is_database());
        assert_eq!(read_dashboard_upstream(Some(&json!([]))), None);
        assert_eq!(read_dashboard_upstream(None), None);
    }

    #[test]
    fn a_tools_summary_is_read_as_kept_and_says_when_it_is_off_tables() {
        let summary = read_bi_lineage_summary(Some(&json!({
            "dashboardCount": 3.7, "matchedTableCount": -1,
            "datasets": { "count": 2, "schemaError": " Too big ", "withPendingDataflows": 1 },
            "sources": [{ "type": "Snowflake", "readerCount": 2, "dataStoreId": "x" }, { "readerCount": 1 }],
            "unwatchedTables": ["a.b.c", 4],
            "problems": ["TablesNotWatched", "Nope"],
        })));
        assert_eq!(
            summary,
            Some(json!({
                "dashboardCount": 3, "dashboardsOnWatchedTables": 0, "tableCount": 0,
                "matchedTableCount": 0, "moreSourceCount": 0,
                "datasets": { "count": 2, "withTables": 0, "withQueries": 0, "withSchemaError": 0,
                              "readingDataflows": 0, "schemaError": "Too big", "withPendingDataflows": 1 },
                "sources": [{ "type": "Snowflake", "engine": null, "server": null, "database": null,
                              "location": null, "readerCount": 2, "tableCount": 0, "matchedTableCount": 0,
                              "dataStoreId": "x", "connectKind": null, "connectionExample": null }],
                "unwatchedTables": ["a.b.c"],
                "problems": ["TablesNotWatched"],
            }))
        );
        assert!(is_bi_tool_off_tables(Some(3), Some(0), summary.as_ref()));
        assert!(!is_bi_tool_off_tables(Some(3), Some(1), summary.as_ref()));
        assert!(!is_bi_tool_off_tables(Some(0), Some(0), summary.as_ref()));
    }
}
