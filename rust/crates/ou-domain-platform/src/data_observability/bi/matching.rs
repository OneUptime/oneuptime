//! A BI tool's tables matched to watched tables, and where its data comes from (Node's
//! `Bi/BiMatching.ts` and `Bi/BiSources.ts`, at `9d77202ce4e`).
//!
//! A table a tool names is matched by its name, then narrowed by its schema, its engine, its
//! database and its host, and is the watched table only when one is left: a name several
//! databases share stays unmatched rather than tie a dashboard to the wrong table.

use crate::data_observability::bi::tables::{bi_table_key, BiTableRef};
use crate::data_observability::bi_lineage::{BiSource, DashboardDataset, DashboardUpstream};
use crate::data_observability::js::js_trim;
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A watched database, as the matching reads it (`UsageStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiStore {
    /// The store.
    pub data_store_id: Uuid,
    /// Its kind.
    pub kind: String,
    /// Its database.
    pub database_name: Option<String>,
    /// Where it is.
    pub server_address: Option<String>,
}

/// A watched table, as the matching reads it (`UsageAsset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiAsset {
    /// The table.
    pub data_asset_id: Uuid,
    /// Its store.
    pub data_store_id: Uuid,
    /// Its schema.
    pub schema_name: Option<String>,
    /// Its name.
    pub name: String,
    /// A Dataverse table's entity set name, as its collection kept it.
    pub entity_set_name: Option<String>,
}

/// The project's watched stores and tables, with what finds a table quickly (`BiCatalog`).
#[derive(Debug, Default)]
pub struct BiCatalog {
    /// The stores.
    pub stores: Vec<BiStore>,
    by_name: HashMap<String, Vec<BiAsset>>,
    by_entity_set: HashMap<String, Vec<BiAsset>>,
    stores_naming_entity_sets: HashSet<Uuid>,
    stores_by_id: HashMap<Uuid, BiStore>,
    matches: parking_lot::Mutex<HashMap<String, Option<BiAsset>>>,
}

fn lower(value: Option<&str>) -> String {
    js_trim(value.unwrap_or_default()).to_lowercase()
}

impl BiCatalog {
    /// The catalog of these stores and tables.
    pub fn new(stores: Vec<BiStore>, assets: Vec<BiAsset>) -> Self {
        let mut by_name: HashMap<String, Vec<BiAsset>> = HashMap::new();
        let mut by_entity_set: HashMap<String, Vec<BiAsset>> = HashMap::new();
        let mut stores_naming_entity_sets = HashSet::new();
        for asset in assets {
            by_name
                .entry(lower(Some(&asset.name)))
                .or_default()
                .push(asset.clone());
            let entity_set = lower(asset.entity_set_name.as_deref());
            if !entity_set.is_empty() {
                stores_naming_entity_sets.insert(asset.data_store_id);
                by_entity_set.entry(entity_set).or_default().push(asset);
            }
        }
        let stores_by_id = stores
            .iter()
            .map(|store| (store.data_store_id, store.clone()))
            .collect();
        Self {
            stores,
            by_name,
            by_entity_set,
            stores_naming_entity_sets,
            stores_by_id,
            matches: parking_lot::Mutex::new(HashMap::new()),
        }
    }
}

/// The engines whose database a table's name rules others out by.
const DATABASE_NAMED_ENGINES: [&str; 7] = [
    "sqlserver",
    "postgresql",
    "mysql",
    "redshift",
    "snowflake",
    "bigquery",
    "databricks",
];

/// An engine as a tool names it, as OneUptime names it (`readBiEngine`).
pub fn read_bi_engine(value: Option<&str>) -> Option<&'static str> {
    let key: String = lower(value)
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    Some(match key.as_str() {
        "postgres" | "postgresql" | "postgis" | "pgsql" => "postgresql",
        "mysql" | "mariadb" => "mysql",
        "sqlserver" | "mssql" | "azuresql" | "azuresqldb" | "azuresqldw" | "synapse" => "sqlserver",
        "redshift" => "redshift",
        "snowflake" => "snowflake",
        "bigquery" | "bigquerycloudsdk" | "googlebigquery" => "bigquery",
        "clickhouse" | "clickhouseconnect" => "clickhouse",
        "databricks" | "databrickssql" => "databricks",
        "athena" | "awsathena" => "athena",
        "oracle" => "oracle",
        "mongo" | "mongodb" => "mongodb",
        "dataverse" => "dataverse",
        _ => return None,
    })
}

/// Whether OneUptime collects databases of this engine (`isCollectorEngine`).
pub fn is_collector_engine(engine: &str) -> bool {
    matches!(
        engine,
        "postgresql"
            | "mysql"
            | "sqlserver"
            | "redshift"
            | "snowflake"
            | "bigquery"
            | "clickhouse"
            | "databricks"
            | "athena"
            | "oracle"
            | "mongodb"
            | "dataverse"
    )
}

/// Redshift speaks PostgreSQL's dialect: a table named for one may be the other's.
fn is_same_engine(a: &str, b: &str) -> bool {
    let alike = |engine: &str| {
        if engine == "redshift" {
            "postgresql".to_string()
        } else {
            engine.to_string()
        }
    };
    alike(a) == alike(b)
}

/// A host as a tool names it, its scheme, instance, port and trailing dot let go
/// (`readBiHost`).
pub fn read_bi_host(value: Option<&str>) -> String {
    let mut host = lower(value);
    // ^[a-z][a-z0-9+.-]*:\/\/
    if let Some(at) = host.find("://") {
        let scheme = &host[..at];
        let is_scheme = scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase())
            && scheme
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
        if is_scheme {
            host = host[at + 3..].to_string();
        }
    }
    for prefix in ["tcp:", "np:", "lpc:", "admin:"] {
        if let Some(rest) = host.strip_prefix(prefix) {
            host = rest.to_string();
            break;
        }
    }
    let mut host = host
        .split('/')
        .next()
        .unwrap_or_default()
        .split('\\')
        .next()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .to_string();
    for separator in [',', ':'] {
        if let Some(at) = host.rfind(separator) {
            let port = &host[at + 1..];
            if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
                host.truncate(at);
            }
        }
    }
    if host.ends_with('.') {
        host.pop();
    }
    host
}

fn is_ip(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// Whether two hosts are one (`isSameBiHost`): the same, or one a short name of the other.
pub fn is_same_bi_host(a: Option<&str>, b: Option<&str>) -> bool {
    let (first, second) = (read_bi_host(a), read_bi_host(b));
    if first.is_empty() || second.is_empty() {
        return false;
    }
    if first == second {
        return true;
    }
    !is_ip(&first)
        && !is_ip(&second)
        && (!first.contains('.') || !second.contains('.'))
        && first.split('.').next() == second.split('.').next()
}

fn narrow(candidates: Vec<BiAsset>, keep: impl Fn(&BiAsset) -> bool) -> Vec<BiAsset> {
    let kept: Vec<BiAsset> = candidates
        .iter()
        .filter(|asset| keep(asset))
        .cloned()
        .collect();
    if kept.is_empty() {
        candidates
    } else {
        kept
    }
}

fn entity_set_stores<'a>(found: &BiTableRef, catalog: &'a BiCatalog) -> Vec<&'a BiStore> {
    catalog
        .stores_by_id
        .values()
        .filter(|store| {
            collector_engine_of_kind(Some(&store.kind)) == Some("dataverse")
                && is_same_bi_host(store.server_address.as_deref(), found.host.as_deref())
        })
        .collect()
}

fn find_entity_set_match(found: &BiTableRef, catalog: &BiCatalog) -> Option<BiAsset> {
    let entity_set = lower(Some(&found.table));
    if entity_set.is_empty() || found.host.is_none() {
        return None;
    }
    let stores: HashSet<Uuid> = entity_set_stores(found, catalog)
        .iter()
        .map(|store| store.data_store_id)
        .collect();
    let matched: Vec<&BiAsset> = catalog
        .by_entity_set
        .get(&entity_set)
        .into_iter()
        .flatten()
        .filter(|asset| stores.contains(&asset.data_store_id))
        .collect();
    (matched.len() == 1).then(|| matched[0].clone())
}

/// Whether a table named by its entity set is in watched environments that keep no entity set
/// name yet (`isEntitySetUnknown`).
pub fn is_entity_set_unknown(found: &BiTableRef, catalog: &BiCatalog) -> bool {
    if !found.is_entity_set || found.host.is_none() || found.table.is_empty() {
        return false;
    }
    let stores = entity_set_stores(found, catalog);
    !stores.is_empty()
        && stores.iter().all(|store| {
            !catalog
                .stores_naming_entity_sets
                .contains(&store.data_store_id)
        })
}

fn find_match(found: &BiTableRef, catalog: &BiCatalog) -> Option<BiAsset> {
    let table = lower(Some(&found.table));
    if table.is_empty() {
        return None;
    }
    if found.is_entity_set {
        return find_entity_set_match(found, catalog);
    }
    let store_of = |asset: &BiAsset| catalog.stores_by_id.get(&asset.data_store_id);
    let mut candidates: Vec<BiAsset> = catalog.by_name.get(&table).cloned().unwrap_or_default();
    let schema = lower(found.schema.as_deref());
    let database = lower(found.database.as_deref());
    let engine = read_bi_engine(found.engine.as_deref());
    if !schema.is_empty() {
        candidates.retain(|asset| lower(asset.schema_name.as_deref()) == schema);
    } else if !database.is_empty() {
        candidates = narrow(candidates, |asset| {
            lower(asset.schema_name.as_deref()) == database
        });
    }
    if let Some(engine) = engine {
        candidates.retain(|asset| {
            collector_engine_of_kind(store_of(asset).map(|store| store.kind.as_str()))
                .is_none_or(|store_engine| is_same_engine(store_engine, engine))
        });
    }
    let is_named_exactly = engine.is_some_and(|engine| DATABASE_NAMED_ENGINES.contains(&engine))
        && !database.is_empty()
        && found.is_database_exact;
    if is_named_exactly {
        candidates.retain(|asset| {
            let store_database =
                lower(store_of(asset).and_then(|store| store.database_name.as_deref()));
            store_database.is_empty() || store_database == database
        });
    }
    if candidates.len() > 1 && !database.is_empty() {
        candidates = narrow(candidates, |asset| {
            lower(store_of(asset).and_then(|store| store.database_name.as_deref())) == database
        });
    }
    if candidates.len() > 1 && found.host.is_some() {
        candidates = narrow(candidates, |asset| {
            is_same_bi_host(
                store_of(asset).and_then(|store| store.server_address.as_deref()),
                found.host.as_deref(),
            )
        });
    }
    let default_schema = engine.and_then(|engine| match engine {
        "sqlserver" => Some("dbo"),
        "postgresql" | "redshift" => Some("public"),
        _ => None,
    });
    if let Some(default_schema) =
        default_schema.filter(|_| candidates.len() > 1 && schema.is_empty())
    {
        candidates = narrow(candidates, |asset| {
            lower(asset.schema_name.as_deref()) == default_schema
        });
    }
    (candidates.len() == 1).then(|| candidates.remove(0))
}

/// The watched table a tool's table is, when one alone is (`matchBiTable`).
pub fn match_bi_table(found: &BiTableRef, catalog: &BiCatalog) -> Option<BiAsset> {
    let key = [
        bi_table_key(found),
        lower(found.engine.as_deref()),
        lower(found.host.as_deref()),
        if found.is_database_exact {
            "exact".to_string()
        } else {
            String::new()
        },
    ]
    .join("\u{1}");
    if let Some(known) = catalog.matches.lock().get(&key) {
        return known.clone();
    }
    let matched = find_match(found, catalog);
    catalog.matches.lock().insert(key, matched.clone());
    matched
}

/// The watched tables a dashboard's tables are, each once (`matchBiTables`).
pub fn match_bi_tables(tables: &[BiTableRef], catalog: &BiCatalog) -> Vec<BiAsset> {
    let mut seen = HashSet::new();
    tables
        .iter()
        .filter_map(|found| match_bi_table(found, catalog))
        .filter(|asset| seen.insert(asset.data_asset_id))
        .collect()
}

// ---- Where the data comes from (BiSources.ts) -------------------------------------------

/// The words for an engine (`ENGINE_TYPES`).
fn engine_type(engine: &str) -> Option<&'static str> {
    Some(match engine {
        "sqlserver" => "SQL Server",
        "postgresql" => "PostgreSQL",
        "mysql" => "MySQL",
        "oracle" => "Oracle",
        "redshift" => "Amazon Redshift",
        "snowflake" => "Snowflake",
        "bigquery" => "Google BigQuery",
        "clickhouse" => "ClickHouse",
        "databricks" => "Databricks",
        "athena" => "Amazon Athena",
        "mongodb" => "MongoDB",
        "dataverse" => "Microsoft Dataverse",
        "teradata" => "Teradata",
        "db2" => "IBM Db2",
        "sybase" => "Sybase",
        "saphana" => "SAP HANA",
        "informix" => "Informix",
        "vertica" => "Vertica",
        "impala" => "Impala",
        _ => return None,
    })
}

/// A database a tool's data comes from (`getBiDatabaseSource`).
pub fn bi_database_source(engine: &str, server: Option<&str>, database: Option<&str>) -> BiSource {
    let known: Option<String> = if is_collector_engine(engine) {
        Some(engine.to_string())
    } else {
        read_bi_engine(Some(engine)).map(str::to_string)
    };
    let kind = engine_type(known.as_deref().unwrap_or(engine))
        .map_or_else(|| engine.to_string(), str::to_string);
    BiSource {
        kind,
        engine: known.filter(|known| is_collector_engine(known)),
        server: server
            .filter(|server| !server.is_empty())
            .map(str::to_string),
        database: database
            .filter(|database| !database.is_empty())
            .map(str::to_string),
        location: None,
    }
}

/// Where a table's data comes from (`getBiTableSource`).
pub fn bi_table_source(found: &BiTableRef) -> BiSource {
    match found.engine.as_deref() {
        Some(engine) if !engine.is_empty() => {
            bi_database_source(engine, found.host.as_deref(), found.database.as_deref())
        }
        _ => BiSource {
            kind: "Database".to_string(),
            engine: None,
            server: found.host.clone(),
            database: found.database.clone(),
            location: None,
        },
    }
}

/// Where a table's data comes from, when anything names it (`getNamedBiTableSource`).
pub fn named_bi_table_source(found: &BiTableRef) -> Option<BiSource> {
    let named = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.is_empty());
    (named(&found.engine) || named(&found.host) || named(&found.database))
        .then(|| bi_table_source(found))
}

/// `<type>\0<engine>\0<server>\0<database>\0<location>`, in lower case (`getBiSourceKey`).
pub fn bi_source_key(source: &BiSource) -> String {
    [
        Some(source.kind.as_str()),
        source.engine.as_deref(),
        source.server.as_deref(),
        source.database.as_deref(),
        source.location.as_deref(),
    ]
    .into_iter()
    .map(|part| part.unwrap_or_default().to_lowercase())
    .collect::<Vec<_>>()
    .join("\u{0}")
}

/// Each source once (`uniqueSources`).
pub fn unique_sources(sources: Vec<BiSource>) -> Vec<BiSource> {
    let mut seen = HashSet::new();
    sources
        .into_iter()
        .filter(|source| seen.insert(bi_source_key(source)))
        .collect()
}

/// What a dashboard is built on, as it is kept (`buildBiDashboardUpstream`): its datasets, and
/// their sources and its tables' together; none when there is neither.
pub fn build_bi_dashboard_upstream(
    datasets: Vec<DashboardDataset>,
    sources: Vec<BiSource>,
    tables: &[BiTableRef],
) -> Option<DashboardUpstream> {
    use crate::data_observability::bi_lineage::{
        MAX_DATA_DASHBOARD_DATASETS, MAX_DATA_DASHBOARD_SOURCES,
    };
    let datasets: Vec<DashboardDataset> = datasets
        .into_iter()
        .take(MAX_DATA_DASHBOARD_DATASETS)
        .map(|dataset| DashboardDataset {
            sources: unique_sources(dataset.sources)
                .into_iter()
                .take(MAX_DATA_DASHBOARD_SOURCES)
                .collect(),
            ..dataset
        })
        .collect();
    let mut all: Vec<BiSource> = sources;
    all.extend(
        datasets
            .iter()
            .flat_map(|dataset| dataset.sources.iter().cloned()),
    );
    all.extend(tables.iter().filter_map(named_bi_table_source));
    let sources: Vec<BiSource> = unique_sources(all)
        .into_iter()
        .take(MAX_DATA_DASHBOARD_SOURCES)
        .collect();
    if datasets.is_empty() && sources.is_empty() {
        return None;
    }
    Some(DashboardUpstream { datasets, sources })
}

/// How well a source is where a table is read from (`getBiSourceFit`): 0 when it is not.
fn bi_source_fit(source: &BiSource, found: &BiTableRef) -> u32 {
    let (Some(source_engine), Some(engine)) = (
        source.engine.as_deref(),
        read_bi_engine(found.engine.as_deref()),
    ) else {
        return 0;
    };
    let alike = [source_engine, engine].contains(&"redshift")
        && [source_engine, engine].contains(&"postgresql");
    if source_engine != engine && !alike {
        return 0;
    }
    let mut fit = 1;
    if let (Some(database), Some(table_database)) = (&source.database, &found.database) {
        if lower(Some(database)) != lower(Some(table_database)) {
            return 0;
        }
        fit += 2;
    }
    if let (Some(server), Some(host)) = (&source.server, &found.host) {
        if !is_same_bi_host(Some(server), Some(host)) {
            return 0;
        }
        fit += 1;
    }
    fit
}

/// A source, with how much reads it and the tables read from it (`BiSourceRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiSourceRead {
    /// The source.
    pub source: BiSource,
    /// What reads it.
    pub reader_count: usize,
    /// The tables read from it.
    pub tables: Vec<BiTableRef>,
}

/// A source being collected: itself, how many read it, and its tables in the order met.
type Collected = (BiSource, usize, Vec<String>, HashMap<String, BiTableRef>);

/// Each reader's sources and tables, every source once with how many readers read it and the
/// tables read from it (`collectBiSources`): a table is read from the source of its reader that
/// fits it best, else from where it says it is.
pub fn collect_bi_sources(readers: Vec<(Vec<BiSource>, Vec<BiTableRef>)>) -> Vec<BiSourceRead> {
    let mut keys: Vec<String> = Vec::new();
    let mut collected: HashMap<String, Collected> = HashMap::new();
    fn entry(
        source: &BiSource,
        keys: &mut Vec<String>,
        collected: &mut HashMap<String, Collected>,
    ) -> String {
        let key = bi_source_key(source);
        if !collected.contains_key(&key) {
            keys.push(key.clone());
            collected.insert(key.clone(), (source.clone(), 0, Vec::new(), HashMap::new()));
        }
        key
    }
    for (sources, tables) in readers {
        let own = unique_sources(sources);
        let mut read: Vec<String> = Vec::new();
        for source in &own {
            entry(source, &mut keys, &mut collected);
        }
        for found in &tables {
            let mut best: Option<&BiSource> = None;
            let mut best_fit = 0;
            for source in &own {
                let fit = bi_source_fit(source, found);
                if fit > best_fit {
                    best = Some(source);
                    best_fit = fit;
                }
            }
            let source = best.cloned().unwrap_or_else(|| bi_table_source(found));
            let key = entry(&source, &mut keys, &mut collected);
            if let Some((_, _, order, kept)) = collected.get_mut(&key) {
                let table_key = bi_table_key(found);
                if !kept.contains_key(&table_key) {
                    order.push(table_key.clone());
                }
                kept.insert(table_key, found.clone());
            }
            if !read.contains(&key) {
                read.push(key);
            }
        }
        for source in &own {
            let key = bi_source_key(source);
            if !read.contains(&key) {
                read.push(key);
            }
        }
        for key in read {
            if let Some((_, readers, ..)) = collected.get_mut(&key) {
                *readers += 1;
            }
        }
    }
    keys.into_iter()
        .filter_map(|key| collected.remove(&key))
        .map(|(source, readers, order, mut tables)| BiSourceRead {
            source,
            reader_count: readers,
            tables: order.iter().filter_map(|key| tables.remove(key)).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(id: u128, kind: &str, database: &str, server: &str) -> BiStore {
        BiStore {
            data_store_id: Uuid::from_u128(id),
            kind: kind.to_string(),
            database_name: Some(database.to_string()),
            server_address: Some(server.to_string()),
        }
    }

    fn asset(id: u128, store: u128, schema: &str, name: &str) -> BiAsset {
        BiAsset {
            data_asset_id: Uuid::from_u128(id),
            data_store_id: Uuid::from_u128(store),
            schema_name: Some(schema.to_string()),
            name: name.to_string(),
            entity_set_name: None,
        }
    }

    /// The catalog of Node's `BiMatching.test.ts`: two SQL Servers, a PostgreSQL, a Snowflake, a
    /// Redshift, and a SQL Server whose database and server are not known.
    fn node_catalog() -> BiCatalog {
        let mut unnamed = store(6, "SQL Server", "", "");
        unnamed.database_name = None;
        unnamed.server_address = None;
        BiCatalog::new(
            vec![
                store(1, "SQL Server", "Sales", "sql01"),
                store(2, "SQL Server", "Archive", "sql02.corp.acme.com"),
                store(3, "PostgreSQL", "shop", "pg.acme.com"),
                store(4, "Snowflake", "ANALYTICS", "acme.snowflakecomputing.com"),
                store(
                    5,
                    "AWS Redshift Cluster",
                    "dev",
                    "acme.redshift.amazonaws.com",
                ),
                unnamed,
            ],
            vec![
                asset(20, 2, "dbo", "Orders"),
                asset(21, 1, "dbo", "Customers"),
                asset(22, 1, "audit", "Customers"),
                asset(23, 3, "public", "orders"),
                asset(24, 4, "PUBLIC", "ORDERS"),
                asset(25, 5, "public", "events"),
                asset(26, 6, "dbo", "Invoices"),
            ],
        )
    }

    fn named(
        database: Option<&str>,
        schema: Option<&str>,
        table: &str,
        engine: Option<&str>,
        host: Option<&str>,
    ) -> BiTableRef {
        BiTableRef {
            database: database.map(str::to_string),
            schema: schema.map(str::to_string),
            table: table.to_string(),
            engine: engine.map(str::to_string),
            host: host.map(str::to_string),
            ..BiTableRef::default()
        }
    }

    fn matched(found: &BiTableRef, catalog: &BiCatalog) -> Option<u128> {
        match_bi_table(found, catalog).map(|asset| asset.data_asset_id.as_u128())
    }

    #[test]
    fn a_server_is_one_name_and_an_engine_is_oneuptimes() {
        assert_eq!(
            read_bi_host(Some("tcp:SQL01.corp.acme.com,1433")),
            "sql01.corp.acme.com"
        );
        assert_eq!(read_bi_host(Some("sql01\\FINANCE")), "sql01");
        assert_eq!(read_bi_host(Some("pg.acme.com:5432")), "pg.acme.com");
        assert_eq!(read_bi_host(Some("ora01:1521/FIN")), "ora01");
        assert_eq!(
            read_bi_host(Some("https://acme.crm.dynamics.com/")),
            "acme.crm.dynamics.com"
        );
        assert_eq!(
            read_bi_host(Some("acme.snowflakecomputing.com;WH")),
            "acme.snowflakecomputing.com"
        );
        assert!(is_same_bi_host(Some("sql01"), Some("SQL01.corp.acme.com")));
        assert!(is_same_bi_host(Some("tcp:sql01,1433"), Some("sql01")));
        assert!(!is_same_bi_host(
            Some("sql01.corp.acme.com"),
            Some("sql01.other.acme.com")
        ));
        assert!(!is_same_bi_host(Some("10.0.0.5"), Some("10.0.0.6")));
        assert!(!is_same_bi_host(Some("10"), Some("10.0.0.6")));
        assert!(!is_same_bi_host(None, Some("sql01")));
        assert_eq!(read_bi_engine(Some("MSSQL")), Some("sqlserver"));
        assert_eq!(read_bi_engine(Some("bigquery-cloud-sdk")), Some("bigquery"));
        assert_eq!(read_bi_engine(Some("awsathena")), Some("athena"));
        assert_eq!(read_bi_engine(Some("h2")), None);
        assert_eq!(read_bi_engine(None), None);
    }

    #[test]
    fn what_rules_a_watched_table_out_and_what_narrows_the_rest() {
        let catalog = node_catalog();
        // Sales.dbo.Orders, named as its server names it, where only Archive's is watched.
        let mut sales_orders = named(
            Some("Sales"),
            Some("dbo"),
            "Orders",
            Some("sqlserver"),
            Some("sql01"),
        );
        sales_orders.is_database_exact = true;
        assert_eq!(matched(&sales_orders, &catalog), None);
        let mut archive_orders = named(
            Some("Archive"),
            Some("dbo"),
            "Orders",
            Some("sqlserver"),
            Some("sql02"),
        );
        archive_orders.is_database_exact = true;
        assert_eq!(matched(&archive_orders, &catalog), Some(20));
        // A database a connection only labels still narrows, and rules nothing out.
        assert_eq!(
            matched(
                &named(
                    Some("Production"),
                    Some("dbo"),
                    "Orders",
                    Some("sqlserver"),
                    None
                ),
                &catalog
            ),
            Some(20)
        );
        // A watched database whose name is not known is not ruled out.
        let mut billing = named(
            Some("Billing"),
            Some("dbo"),
            "Invoices",
            Some("sqlserver"),
            None,
        );
        billing.is_database_exact = true;
        assert_eq!(matched(&billing, &catalog), Some(26));
        // Another engine: Snowflake's ORDERS is not PostgreSQL's orders.
        assert_eq!(
            matched(
                &named(None, Some("public"), "orders", Some("snowflake"), None),
                &catalog
            ),
            Some(24)
        );
        assert_eq!(
            matched(
                &named(None, Some("public"), "orders", Some("postgres"), None),
                &catalog
            ),
            Some(23)
        );
        // An engine nobody watches matches nothing; one OneUptime does not know rules nothing out.
        assert_eq!(
            matched(
                &named(None, Some("public"), "events", Some("mysql"), None),
                &catalog
            ),
            None
        );
        assert_eq!(
            matched(
                &named(None, Some("public"), "events", Some("h2"), None),
                &catalog
            ),
            Some(25)
        );
        // Redshift read through PostgreSQL's connector is still Redshift.
        let mut redshift = named(
            Some("dev"),
            Some("public"),
            "events",
            Some("postgresql"),
            Some("acme.redshift.amazonaws.com:5439"),
        );
        redshift.is_database_exact = true;
        assert_eq!(matched(&redshift, &catalog), Some(25));
        // A query that names no schema reads the engine's default one: dbo, not audit.
        let mut customers = named(
            Some("Sales"),
            None,
            "Customers",
            Some("sqlserver"),
            Some("sql01"),
        );
        customers.is_database_exact = true;
        assert_eq!(matched(&customers, &catalog), Some(21));
        // A name that still fits two tables matches neither.
        assert_eq!(
            matched(&named(None, None, "Customers", None, None), &catalog),
            None
        );
    }

    #[test]
    fn the_server_narrows_by_its_short_name_or_its_full_one() {
        let catalog = BiCatalog::new(
            vec![
                store(1, "SQL Server", "Sales", "sql-east.corp.acme.com"),
                store(2, "SQL Server", "Sales", "sql-west.corp.acme.com"),
            ],
            vec![asset(10, 1, "dbo", "Orders"), asset(11, 2, "dbo", "Orders")],
        );
        let mut west = named(
            Some("Sales"),
            Some("dbo"),
            "Orders",
            Some("sqlserver"),
            Some("tcp:sql-west,1433"),
        );
        west.is_database_exact = true;
        assert_eq!(matched(&west, &catalog), Some(11));
    }

    #[test]
    fn node_dashboards_matching_by_schema_then_database_then_host() {
        let catalog = BiCatalog::new(
            vec![
                store(1, "PostgreSQL", "orders", "orders-db"),
                store(2, "PostgreSQL", "staging", "staging-db"),
                store(3, "MySQL", "shop", "mysql"),
            ],
            vec![
                asset(10, 1, "public", "orders"),
                asset(11, 2, "public", "orders"),
                asset(12, 3, "shop", "carts"),
            ],
        );
        assert_eq!(
            matched(
                &named(Some("orders"), Some("public"), "orders", None, None),
                &catalog
            ),
            Some(10)
        );
        assert_eq!(
            matched(
                &named(
                    None,
                    Some("public"),
                    "orders",
                    None,
                    Some("staging-db:5432")
                ),
                &catalog
            ),
            Some(11)
        );
        // A MySQL table's database stands for its schema.
        assert_eq!(
            matched(
                &named(Some("shop"), None, "carts", Some("mysql"), None),
                &catalog
            ),
            Some(12)
        );
        assert_eq!(
            matched(&named(None, Some("public"), "orders", None, None), &catalog),
            None
        );
    }

    #[test]
    fn engines_and_hosts_are_read_as_tools_write_them() {
        assert_eq!(read_bi_engine(Some("Azure SQL DB")), Some("sqlserver"));
        assert_eq!(read_bi_engine(Some("postgres")), Some("postgresql"));
        assert_eq!(read_bi_engine(Some("Excel")), None);
        assert_eq!(
            read_bi_host(Some("tcp:Prod.Example.COM,1433")),
            "prod.example.com"
        );
        assert_eq!(
            read_bi_host(Some("postgres://db.internal:5432/shop")),
            "db.internal"
        );
        assert_eq!(read_bi_host(Some("sql01\\INSTANCE")), "sql01");
        assert!(is_same_bi_host(
            Some("sql01"),
            Some("sql01.corp.example.com")
        ));
        assert!(!is_same_bi_host(Some("10.0.0.1"), Some("10.0.0.2")));
        assert!(!is_same_bi_host(Some(""), Some("x")));
    }

    #[test]
    fn a_table_is_the_watched_table_only_when_one_alone_is() {
        let catalog = BiCatalog::new(
            vec![
                store(1, "PostgreSQL", "shop", "db.internal"),
                store(2, "SQL Server", "erp", "sql01"),
            ],
            vec![
                asset(10, 1, "public", "orders"),
                asset(11, 2, "dbo", "orders"),
                asset(12, 1, "public", "customers"),
            ],
        );
        let by = |schema: Option<&str>, table: &str, engine: Option<&str>| BiTableRef {
            schema: schema.map(str::to_string),
            table: table.to_string(),
            engine: engine.map(str::to_string),
            ..BiTableRef::default()
        };
        // Two tables are called orders: the name alone matches neither.
        assert_eq!(match_bi_table(&by(None, "orders", None), &catalog), None);
        // Its schema, or its engine, says which.
        assert_eq!(
            match_bi_table(&by(Some("dbo"), "Orders", None), &catalog).map(|a| a.data_asset_id),
            Some(Uuid::from_u128(11))
        );
        assert_eq!(
            match_bi_table(&by(None, "orders", Some("postgres")), &catalog)
                .map(|a| a.data_asset_id),
            Some(Uuid::from_u128(10))
        );
        assert_eq!(
            match_bi_tables(
                &[
                    by(None, "customers", None),
                    by(Some("public"), "customers", None)
                ],
                &catalog
            )
            .len(),
            1
        );
    }

    #[test]
    fn a_dashboards_upstream_holds_its_datasets_and_its_tables_sources() {
        let tables = vec![BiTableRef {
            database: Some("shop".to_string()),
            table: "orders".to_string(),
            engine: Some("postgres".to_string()),
            host: Some("db.internal".to_string()),
            ..BiTableRef::default()
        }];
        let upstream = build_bi_dashboard_upstream(Vec::new(), Vec::new(), &tables);
        let source = upstream
            .as_ref()
            .and_then(|upstream| upstream.sources.first());
        assert_eq!(
            source.map(|source| source.kind.as_str()),
            Some("PostgreSQL")
        );
        assert_eq!(
            source.and_then(|source| source.engine.as_deref()),
            Some("postgresql")
        );
        assert_eq!(
            build_bi_dashboard_upstream(Vec::new(), Vec::new(), &[]),
            None
        );
        let collected =
            collect_bi_sources(vec![(Vec::new(), tables.clone()), (Vec::new(), tables)]);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].reader_count, 2);
        assert_eq!(collected[0].tables.len(), 1);

        // `is_entity_set_unknown`: true only when a watched Dataverse store has no entity set names yet.
        let store_id = Uuid::from_u128(99);
        let dv_store = BiStore {
            data_store_id: store_id,
            kind: "Microsoft Dataverse".to_string(),
            database_name: None,
            server_address: Some("org.crm.dynamics.com".to_string()),
        };
        let unnamed_catalog = BiCatalog::new(
            vec![dv_store.clone()],
            vec![BiAsset {
                data_asset_id: Uuid::from_u128(100),
                data_store_id: store_id,
                schema_name: None,
                name: "account".to_string(),
                entity_set_name: None,
            }],
        );
        let named_catalog = BiCatalog::new(
            vec![dv_store],
            vec![BiAsset {
                data_asset_id: Uuid::from_u128(101),
                data_store_id: store_id,
                schema_name: None,
                name: "account".to_string(),
                entity_set_name: Some("accounts".to_string()),
            }],
        );
        let entity_ref = BiTableRef {
            table: "accounts".to_string(),
            host: Some("org.crm.dynamics.com".to_string()),
            engine: Some("dataverse".to_string()),
            is_entity_set: true,
            ..BiTableRef::default()
        };
        assert!(is_entity_set_unknown(&entity_ref, &unnamed_catalog));
        assert!(!is_entity_set_unknown(&entity_ref, &named_catalog));
        assert!(!is_entity_set_unknown(
            &BiTableRef {
                is_entity_set: false,
                ..entity_ref.clone()
            },
            &unnamed_catalog
        ));
        assert!(!is_entity_set_unknown(
            &BiTableRef {
                host: None,
                ..entity_ref
            },
            &unnamed_catalog
        ));
    }
}
