//! Why a BI tool's dashboards are, or are not, on watched tables (Node's `Bi/BiLineageSummary.ts`,
//! at `9d77202ce4e`): the tables they read and how many matched, the data sources behind them, and
//! what keeps the rest off a table - so Tables Matched says why it is 0.

use crate::data_observability::bi::matching::{
    collect_bi_sources, is_entity_set_unknown, is_same_bi_host, match_bi_table, read_bi_host,
    BiAsset, BiCatalog, BiSourceRead, BiStore,
};
use crate::data_observability::bi::tables::{bi_table_key, bi_table_name, BiTableRef};
use crate::data_observability::bi_lineage::{
    BiSource, MAX_DATA_BI_LINEAGE_SOURCES, MAX_DATA_BI_UNWATCHED_TABLES,
};
use crate::data_observability::js::js_trim;
use crate::data_observability::stores::{compare_names, connection_example};
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

fn lower(value: Option<&str>) -> String {
    js_trim(value.unwrap_or_default()).to_lowercase()
}

fn is_same_engine(a: &str, b: &str) -> bool {
    let alike = |engine: &str| {
        if engine == "redshift" {
            "postgresql"
        } else {
            engine
        }
        .to_string()
    };
    alike(a) == alike(b)
}

/// The kind to connect an engine's database as (`KIND_OF_ENGINE`).
fn kind_of_engine(engine: &str) -> Option<&'static str> {
    Some(match engine {
        "sqlserver" => "SQL Server",
        "postgresql" => "PostgreSQL",
        "mysql" => "MySQL",
        "redshift" => "AWS Redshift Cluster",
        "snowflake" => "Snowflake",
        "bigquery" => "Google BigQuery Dataset",
        "clickhouse" => "ClickHouse",
        "databricks" => "Databricks",
        "athena" => "Amazon Athena",
        "oracle" => "Oracle",
        "mongodb" => "MongoDB",
        "dataverse" => "Microsoft Dataverse",
        _ => return None,
    })
}

/// A database OneUptime could watch and does not: the kind to connect it as, and a connection
/// string to start from, its user and password placeholders (`getConnectHint`).
pub fn connect_hint(source: &BiSource) -> (Option<&'static str>, Option<String>) {
    let Some(kind) = source.engine.as_deref().and_then(kind_of_engine) else {
        return (None, None);
    };
    let host = read_bi_host(source.server.as_deref());
    // [:,](\d{2,5})(?:$|[/\\;])
    let server = source.server.as_deref().unwrap_or_default();
    let port = server.char_indices().find_map(|(at, c)| {
        if c != ':' && c != ',' {
            return None;
        }
        let digits: String = server[at + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let next = server[at + 1 + digits.len()..].chars().next();
        let ends = next.is_none_or(|next| matches!(next, '/' | '\\' | ';'));
        ((2..=5).contains(&digits.len()) && ends)
            .then(|| digits.parse::<i32>().ok())
            .flatten()
    });
    let example = connection_example(
        Some(kind),
        (!host.is_empty()).then_some(host.as_str()),
        port,
        source.database.as_deref(),
    );
    (Some(kind), example)
}

/// The watched database a source is, when one alone is (`findBiSourceStore`).
pub fn find_bi_source_store<'a>(source: &BiSource, stores: &'a [BiStore]) -> Option<&'a BiStore> {
    let engine = source.engine.as_deref()?;
    let mut candidates: Vec<&BiStore> = stores
        .iter()
        .filter(|store| {
            collector_engine_of_kind(Some(&store.kind))
                .is_some_and(|store_engine| is_same_engine(store_engine, engine))
        })
        .collect();
    if let Some(database) = source.database.as_deref() {
        candidates.retain(|store| {
            store.database_name.as_deref().is_none_or(str::is_empty)
                || lower(store.database_name.as_deref()) == lower(Some(database))
        });
        let named: Vec<&BiStore> = candidates
            .iter()
            .copied()
            .filter(|store| lower(store.database_name.as_deref()) == lower(Some(database)))
            .collect();
        if !named.is_empty() {
            candidates = named;
        }
    }
    if candidates.len() > 1 {
        if let Some(server) = source.server.as_deref() {
            let on_server: Vec<&BiStore> = candidates
                .iter()
                .copied()
                .filter(|store| is_same_bi_host(store.server_address.as_deref(), Some(server)))
                .collect();
            if !on_server.is_empty() {
                candidates = on_server;
            }
        }
    }
    (candidates.len() == 1).then(|| candidates[0])
}

/// What keeps dashboards off their tables, the most to act on first (`getBiLineageProblems`).
fn lineage_problems(
    dashboard_count: usize,
    store_count: usize,
    datasets: Option<&Value>,
    sources: &[Value],
    unwatched_table_count: usize,
    unknown_entity_set_count: usize,
) -> Vec<&'static str> {
    let mut problems = Vec::new();
    if dashboard_count == 0 {
        return problems;
    }
    if store_count == 0 {
        problems.push("NoDatabases");
    }
    let count = |key: &str| {
        datasets
            .and_then(|facts| facts.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    if let Some(_facts) = datasets {
        if count("count") > 0
            && count("withTables") == 0
            && count("withSchemaError") < count("count")
        {
            problems.push("NoTablesFromTool");
        } else if count("withTables") > 0 && count("withQueries") == 0 {
            problems.push("NoQueriesFromTool");
        }
    }
    let engine_of = |source: &Value| {
        source
            .get("engine")
            .and_then(Value::as_str)
            .is_some_and(|e| !e.is_empty())
    };
    if store_count > 0
        && sources
            .iter()
            .any(|source| engine_of(source) && source.get("dataStoreId").is_none_or(Value::is_null))
    {
        problems.push("DatabasesNotConnected");
    }
    if unwatched_table_count > 0 {
        problems.push("TablesNotWatched");
    }
    if unknown_entity_set_count > 0 {
        problems.push("EntitySetsUnknown");
    }
    if datasets.is_some() && (count("withUnreadDataflows") > 0 || count("withPendingDataflows") > 0)
    {
        problems.push("Dataflows");
    }
    if datasets.is_some() && count("withSchemaError") > 0 {
        problems.push("SchemaErrors");
    }
    if sources.iter().any(|source| {
        !engine_of(source) && source.get("type").and_then(Value::as_str) != Some("Dataflow")
    }) {
        problems.push("NotDatabases");
    }
    problems
}

/// The tool's summary, as `DataBiConnection.lineageSummary` keeps it (`summarizeBiLineage`).
/// `sources` are where the tool says its data comes from (Power BI's datasets); left out, each
/// dashboard's tables' databases are its sources.
pub fn summarize_bi_lineage(
    dashboards: &[Vec<BiTableRef>],
    catalog: &BiCatalog,
    sources: Option<Vec<BiSourceRead>>,
    datasets: Option<Value>,
) -> Value {
    let mut matches: HashMap<String, Option<BiAsset>> = HashMap::new();
    let mut match_of = |found: &BiTableRef| -> Option<BiAsset> {
        matches
            .entry(bi_table_key(found))
            .or_insert_with(|| match_bi_table(found, catalog))
            .clone()
    };
    let mut matched_assets: HashSet<Uuid> = HashSet::new();
    let mut on_watched = 0;
    for tables in dashboards {
        let mut is_on_watched = false;
        for found in tables {
            if let Some(asset) = match_of(found) {
                matched_assets.insert(asset.data_asset_id);
                is_on_watched = true;
            }
        }
        on_watched += usize::from(is_on_watched);
    }
    let reads = sources.unwrap_or_else(|| {
        collect_bi_sources(
            dashboards
                .iter()
                .map(|tables| (Vec::new(), tables.clone()))
                .collect(),
        )
    });
    let mut unwatched: Vec<String> = Vec::new();
    let mut unknown_entity_sets: Vec<String> = Vec::new();
    let mut kept: Vec<(usize, usize, String, Value)> = Vec::new();
    for read in &reads {
        let store = find_bi_source_store(&read.source, &catalog.stores);
        let mut matched: HashSet<Uuid> = HashSet::new();
        for found in &read.tables {
            if let Some(asset) = match_of(found) {
                matched.insert(asset.data_asset_id);
            } else if is_entity_set_unknown(found, catalog) {
                unknown_entity_sets.push(found.table.clone());
            } else if store.is_some() {
                unwatched.push(bi_table_name(found));
            }
        }
        let (connect_kind, connection_example) = match store {
            Some(_) => (None, None),
            None => connect_hint(&read.source),
        };
        let mut source = read.source.to_json();
        if let Some(fields) = source.as_object_mut() {
            fields.insert("readerCount".to_string(), json!(read.reader_count));
            fields.insert("tableCount".to_string(), json!(read.tables.len()));
            fields.insert("matchedTableCount".to_string(), json!(matched.len()));
            fields.insert(
                "dataStoreId".to_string(),
                json!(store.map(|store| store.data_store_id.to_string())),
            );
            fields.insert("connectKind".to_string(), json!(connect_kind));
            fields.insert("connectionExample".to_string(), json!(connection_example));
        }
        kept.push((
            read.reader_count,
            read.tables.len(),
            read.source.name(),
            source,
        ));
    }
    kept.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| compare_names(&a.2, &b.2))
    });
    let sources: Vec<Value> = kept.into_iter().map(|(.., source)| source).collect();
    let unique = |items: Vec<String>| -> Vec<String> {
        let mut seen = HashSet::new();
        items
            .into_iter()
            .filter(|item| seen.insert(item.clone()))
            .take(MAX_DATA_BI_UNWATCHED_TABLES)
            .collect()
    };
    let problems = lineage_problems(
        dashboards.len(),
        catalog.stores.len(),
        datasets.as_ref(),
        &sources,
        unwatched.len(),
        unknown_entity_sets.len(),
    );
    json!({
        "dashboardCount": dashboards.len(),
        "dashboardsOnWatchedTables": on_watched,
        "tableCount": matches.len(),
        "matchedTableCount": matched_assets.len(),
        "datasets": datasets,
        "sources": sources.iter().take(MAX_DATA_BI_LINEAGE_SOURCES).collect::<Vec<_>>(),
        "moreSourceCount": sources.len().saturating_sub(MAX_DATA_BI_LINEAGE_SOURCES),
        "unwatchedTables": unique(unwatched),
        "unknownEntitySets": unique(unknown_entity_sets),
        "problems": problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's `BiLineageSummary.test.ts` catalog: one SQL Server, `Sales` on `sql01`, watching
    /// `dbo.Orders`.
    fn sales() -> BiCatalog {
        BiCatalog::new(
            vec![BiStore {
                data_store_id: Uuid::from_u128(1),
                kind: "SQL Server".to_string(),
                database_name: Some("Sales".to_string()),
                server_address: Some("sql01".to_string()),
            }],
            vec![BiAsset {
                data_asset_id: Uuid::from_u128(10),
                data_store_id: Uuid::from_u128(1),
                schema_name: Some("dbo".to_string()),
                name: "Orders".to_string(),
                entity_set_name: None,
            }],
        )
    }

    #[test]
    fn a_tool_with_no_datasets_counts_its_tables_databases_by_dashboard() {
        let orders = BiTableRef {
            database: Some("Sales".to_string()),
            schema: Some("dbo".to_string()),
            table: "Orders".to_string(),
            engine: Some("sqlserver".to_string()),
            host: Some("sql01".to_string()),
            ..BiTableRef::default()
        };
        let summary = summarize_bi_lineage(&[vec![orders]], &sales(), None, None);
        assert_eq!(summary["datasets"], Value::Null);
        assert_eq!(summary["matchedTableCount"], json!(1));
        assert_eq!(summary["dashboardsOnWatchedTables"], json!(1));
        assert_eq!(summary["problems"], json!([]));
        let source = &summary["sources"][0];
        assert_eq!(source["type"], json!("SQL Server"));
        assert_eq!(source["readerCount"], json!(1));
        assert_eq!(source["tableCount"], json!(1));
        assert_eq!(source["matchedTableCount"], json!(1));
        assert_eq!(source["dataStoreId"], json!(Uuid::from_u128(1).to_string()));
        // No dashboard, nothing to say.
        let none = summarize_bi_lineage(&[], &sales(), None, None);
        assert_eq!(none["dashboardCount"], json!(0));
        assert_eq!(none["problems"], json!([]));
    }

    #[test]
    fn each_dashboards_tables_databases_are_its_sources_counted_once_a_dashboard() {
        let table = |name: &str| BiTableRef {
            database: Some("analytics".to_string()),
            schema: Some("public".to_string()),
            table: name.to_string(),
            engine: Some("postgres".to_string()),
            host: Some("pg01".to_string()),
            ..BiTableRef::default()
        };
        let sources = collect_bi_sources(vec![
            (Vec::new(), vec![table("orders")]),
            (Vec::new(), vec![table("refunds")]),
        ]);
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].source.to_json(),
            json!({
                "type": "PostgreSQL", "engine": "postgresql", "server": "pg01",
                "database": "analytics", "location": null,
            })
        );
        assert_eq!(sources[0].reader_count, 2);
        let mut names: Vec<&str> = sources[0].tables.iter().map(|t| t.table.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["orders", "refunds"]);
    }

    #[test]
    fn a_tool_on_a_database_nobody_connected_says_so_with_how_to_connect_it() {
        let catalog = BiCatalog::new(
            vec![BiStore {
                data_store_id: Uuid::from_u128(1),
                kind: "PostgreSQL".to_string(),
                database_name: Some("shop".to_string()),
                server_address: Some("db.internal".to_string()),
            }],
            vec![BiAsset {
                data_asset_id: Uuid::from_u128(10),
                data_store_id: Uuid::from_u128(1),
                schema_name: Some("public".to_string()),
                name: "orders".to_string(),
                entity_set_name: None,
            }],
        );
        let table =
            |database: &str, schema: &str, name: &str, engine: &str, host: &str| BiTableRef {
                database: Some(database.to_string()),
                schema: Some(schema.to_string()),
                table: name.to_string(),
                engine: Some(engine.to_string()),
                host: Some(host.to_string()),
                ..BiTableRef::default()
            };
        let dashboards = vec![
            vec![table("shop", "public", "orders", "postgres", "db.internal")],
            vec![
                table("shop", "public", "refunds", "postgres", "db.internal"),
                table("erp", "dbo", "invoices", "sqlserver", "sql01:1433"),
            ],
        ];
        let summary = summarize_bi_lineage(&dashboards, &catalog, None, None);
        assert_eq!(summary["dashboardCount"], 2);
        assert_eq!(summary["dashboardsOnWatchedTables"], 1);
        assert_eq!(summary["tableCount"], 3);
        assert_eq!(summary["matchedTableCount"], 1);
        assert_eq!(summary["unwatchedTables"], json!(["shop.public.refunds"]));
        assert_eq!(
            summary["problems"],
            json!(["DatabasesNotConnected", "TablesNotWatched"])
        );
        let erp = summary["sources"]
            .as_array()
            .and_then(|sources| sources.iter().find(|source| source["database"] == "erp"))
            .cloned()
            .unwrap_or_default();
        assert_eq!(erp["type"], "SQL Server");
        assert_eq!(erp["connectKind"], "SQL Server");
        assert!(erp["connectionExample"]
            .as_str()
            .is_some_and(|example| example.contains("USER:PASSWORD@sql01:1433")));
        let shop = summary["sources"]
            .as_array()
            .and_then(|sources| sources.iter().find(|source| source["database"] == "shop"))
            .cloned()
            .unwrap_or_default();
        assert_eq!(shop["dataStoreId"], Uuid::from_u128(1).to_string());
        assert_eq!(shop["readerCount"], 2);

        // `kind_of_engine` maps all 12 supported engines and returns None for unknown ones.
        for (engine, expected) in [
            ("sqlserver", Some("SQL Server")),
            ("postgresql", Some("PostgreSQL")),
            ("mysql", Some("MySQL")),
            ("redshift", Some("AWS Redshift Cluster")),
            ("snowflake", Some("Snowflake")),
            ("bigquery", Some("Google BigQuery Dataset")),
            ("clickhouse", Some("ClickHouse")),
            ("databricks", Some("Databricks")),
            ("athena", Some("Amazon Athena")),
            ("oracle", Some("Oracle")),
            ("mongodb", Some("MongoDB")),
            ("dataverse", Some("Microsoft Dataverse")),
            ("unknown-engine", None),
        ] {
            assert_eq!(kind_of_engine(engine), expected, "{engine}");
        }
    }
}
