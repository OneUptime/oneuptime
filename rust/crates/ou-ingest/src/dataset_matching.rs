//! Which watched table an OpenLineage dataset or a dbt table is (Node's `DatasetMatching`,
//! `parseDatasetName` and `TableUsageMatching.findUsageStore` / `findUsageAsset`): the engine and
//! host from the dataset's namespace (`postgres://orders-db:5432`) and the database, schema and
//! table from its name (`orders.public.orders`) pick the store first, then its table. A dataset of
//! a kind Data Observability does not read - a file, a topic - matches nothing, and neither does
//! one that could be two tables.

use std::collections::HashMap;

use ou_config::js;
use serde_json::Value;
use uuid::Uuid;

/// The longest identifier a database name may be (`MAX_IDENTIFIER_LENGTH`).
const MAX_IDENTIFIER_LENGTH: usize = 240;
/// The longest database name or host a store's target keeps (`TableHealthTarget`'s
/// `MAX_NAME_LENGTH`).
const MAX_TARGET_NAME_LENGTH: usize = 240;

/// The store kinds, as `DataStore.kind` holds them.
pub mod kind {
    /// PostgreSQL.
    pub const POSTGRESQL: &str = "PostgreSQL";
    /// MySQL, and MariaDB.
    pub const MYSQL: &str = "MySQL";
    /// SQL Server.
    pub const SQL_SERVER: &str = "SQL Server";
    /// Amazon Redshift.
    pub const AWS_REDSHIFT_CLUSTER: &str = "AWS Redshift Cluster";
    /// Snowflake.
    pub const SNOWFLAKE: &str = "Snowflake";
    /// Google BigQuery.
    pub const GCP_BIGQUERY_DATASET: &str = "Google BigQuery Dataset";
    /// ClickHouse.
    pub const CLICKHOUSE: &str = "ClickHouse";
    /// Databricks.
    pub const DATABRICKS: &str = "Databricks";
    /// Amazon Athena.
    pub const AWS_ATHENA: &str = "Amazon Athena";
    /// Oracle.
    pub const ORACLE: &str = "Oracle";
    /// MongoDB.
    pub const MONGODB: &str = "MongoDB";
}

/// A store Data Observability reads, with the database and host its collection found
/// (`UsageStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageStore {
    /// The store.
    pub id: Uuid,
    /// Its kind.
    pub kind: String,
    /// The database it reads; none for one that reads every one it can reach.
    pub database_name: Option<String>,
    /// Where it is.
    pub server_address: Option<String>,
}

/// A watched table of one of them (`UsageAsset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAsset {
    /// The table.
    pub id: Uuid,
    /// Its store.
    pub data_store_id: Uuid,
    /// Its schema.
    pub schema_name: String,
    /// Its name.
    pub name: String,
}

/// The stores and tables datasets are matched against, indexed as they are matched
/// (`ProjectCatalog`'s stores and assets).
#[derive(Debug, Clone, Default)]
pub struct DatasetCatalog {
    stores: Vec<UsageStore>,
    /// A store's tables by name, trimmed and in lower case, in the order they were listed.
    tables: HashMap<(Uuid, String), Vec<UsageAsset>>,
}

impl DatasetCatalog {
    /// The catalog of `stores` and their `assets`.
    pub fn new(stores: Vec<UsageStore>, assets: Vec<UsageAsset>) -> Self {
        let mut tables: HashMap<(Uuid, String), Vec<UsageAsset>> = HashMap::new();
        for asset in assets {
            tables
                .entry((asset.data_store_id, normalized(&asset.name)))
                .or_default()
                .push(asset);
        }
        Self { stores, tables }
    }

    /// Whether no dataset can match.
    pub fn is_empty(&self) -> bool {
        self.stores.is_empty()
    }

    /// `matchDataset`: the watched table the dataset of `namespace` and `name` is, or none when
    /// it is no table of a store Data Observability reads, or could be several.
    pub fn match_dataset(&self, namespace: &str, name: &str) -> Option<&UsageAsset> {
        let parsed = parse_dataset_name(namespace, name)?;
        let of_kind = parsed.kind?;
        let schema = parsed.schema.as_deref().map(str::to_lowercase);
        let table = parsed.table.to_lowercase();
        if let Some(store) =
            self.store_of(of_kind, parsed.database.as_deref(), parsed.host.as_deref())
        {
            return self.table_of(store, schema.as_deref(), &table);
        }
        // Several stores of the engine hold that database - BigQuery's datasets of one project,
        // each a store - and the dataset names no host to choose by: the table decides, when
        // exactly one of them holds it.
        let database = parsed
            .database
            .as_deref()
            .unwrap_or_default()
            .to_lowercase();
        if database.is_empty() {
            return None;
        }
        let mut found = self
            .stores
            .iter()
            .filter(|candidate| {
                candidate.kind == of_kind
                    && match &candidate.database_name {
                        None => is_server_wide(of_kind),
                        Some(name) => name.to_lowercase() == database,
                    }
            })
            .filter_map(|candidate| self.table_of(candidate, schema.as_deref(), &table));
        let only = found.next()?;
        found.next().is_none().then_some(only)
    }

    /// `findUsageStore`, for a dataset of `of_kind` naming `database` on `host`: the one store it
    /// is, or none when that cannot be said for sure.
    fn store_of(
        &self,
        of_kind: &str,
        database: Option<&str>,
        host: Option<&str>,
    ) -> Option<&UsageStore> {
        let of_kind_stores: Vec<&UsageStore> = self
            .stores
            .iter()
            .filter(|store| store.kind == of_kind)
            .collect();
        // `readNamespaceDatabase`: the last of its `|`-separated parts.
        let Some(database) = database
            .map(|database| normalized(database.rsplit('|').next().unwrap_or_default()))
            .filter(|database| {
                !database.is_empty() && js::utf16_len(database) <= MAX_IDENTIFIER_LENGTH
            })
        else {
            return match of_kind_stores.as_slice() {
                [only] => Some(only),
                _ => None,
            };
        };
        // A MongoDB, MySQL or ClickHouse store that names no database reads every one it can
        // reach.
        let named: Vec<&UsageStore> = of_kind_stores
            .into_iter()
            .filter(|store| match &store.database_name {
                Some(name) => normalized(name) == database,
                None => is_server_wide(of_kind),
            })
            .collect();
        if named.len() <= 1 {
            return named.first().copied();
        }
        let host = normalized_host(host.unwrap_or_default());
        if host.is_empty() {
            return None;
        }
        let mut on_host = named.into_iter().filter(|store| {
            normalized_host(store.server_address.as_deref().unwrap_or_default()) == host
        });
        let only = on_host.next()?;
        on_host.next().is_none().then_some(only)
    }

    /// `findUsageAsset`: the table of `store` a dataset names; none when it is not one, or could
    /// be several.
    fn table_of(
        &self,
        store: &UsageStore,
        schema: Option<&str>,
        table: &str,
    ) -> Option<&UsageAsset> {
        let same_name = self.tables.get(&(store.id, table.to_string()))?;
        let of_schema = |schema: &str| {
            same_name
                .iter()
                .find(|asset| normalized(&asset.schema_name) == schema)
        };
        if let Some(schema) = schema {
            return of_schema(schema);
        }
        if let [only] = same_name.as_slice() {
            return Some(only);
        }
        // MySQL's schema is its database: the store's own.
        match default_schema(&store.kind) {
            Some(schema) => of_schema(schema),
            None => of_schema(&normalized(store.database_name.as_deref()?)),
        }
    }
}

/// A dataset's name, as the parts a table is matched by (`ParsedDatasetName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDatasetName {
    /// The store kind its namespace's scheme names; none for a dataset of another kind.
    pub kind: Option<&'static str>,
    /// The host its namespace names.
    pub host: Option<String>,
    /// Its database.
    pub database: Option<String>,
    /// Its schema.
    pub schema: Option<String>,
    /// Its table.
    pub table: String,
}

/// The store kind a namespace's scheme names (`SCHEME_KINDS`).
fn kind_of_scheme(scheme: &str) -> Option<&'static str> {
    Some(match scheme {
        "postgres" | "postgresql" => kind::POSTGRESQL,
        "mysql" | "mariadb" => kind::MYSQL,
        "sqlserver" | "mssql" => kind::SQL_SERVER,
        "redshift" => kind::AWS_REDSHIFT_CLUSTER,
        "snowflake" => kind::SNOWFLAKE,
        "bigquery" => kind::GCP_BIGQUERY_DATASET,
        "clickhouse" => kind::CLICKHOUSE,
        "databricks" => kind::DATABRICKS,
        "awsathena" => kind::AWS_ATHENA,
        "oracle" => kind::ORACLE,
        "mongodb" => kind::MONGODB,
        _ => return None,
    })
}

/// `parseDatasetName`: a dataset's namespace and name, by the OpenLineage naming spec, as the
/// parts a table is matched by - `postgres://host:5432` and `db.schema.table`; `mysql://host`
/// and `db.table`; `sqlserver://host:1433` and `db.schema.table`. A dataset of another kind
/// comes back without one; a name with an empty part is none.
pub fn parse_dataset_name(namespace: &str, name: &str) -> Option<ParsedDatasetName> {
    let (scheme, rest) = match namespace.split_once("://") {
        Some((scheme, rest)) => (scheme, Some(rest)),
        None => (namespace, None),
    };
    let of_kind = kind_of_scheme(&scheme.to_lowercase());
    // `namespace.split("://")[1].split("/")[0]`.
    let authority = rest.map_or("", |rest| {
        let between = rest.split("://").next().unwrap_or_default();
        between.split('/').next().unwrap_or_default()
    });
    // `authority.replace(/^.*@/, "").replace(/:\d+$/, "")`, in lower case.
    let without_user = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = strip_port(without_user).to_lowercase();
    let host = (!host.is_empty()).then_some(host);
    let parts: Vec<&str> = name.split('.').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let owned = |part: &str| part.to_string();
    // Athena names a table catalog.database.table, its catalog Glue's: the Glue database is the
    // store, and its schema too.
    if of_kind == Some(kind::AWS_ATHENA) {
        if !(2..=3).contains(&parts.len()) {
            return None;
        }
        let database = parts[parts.len() - 2];
        return Some(ParsedDatasetName {
            kind: of_kind,
            host,
            database: Some(owned(database)),
            schema: Some(owned(database)),
            table: owned(parts[parts.len() - 1]),
        });
    }
    // MySQL's, ClickHouse's and MongoDB's schema is their database: db.table.
    if matches!(
        of_kind,
        Some(kind::MYSQL | kind::CLICKHOUSE | kind::MONGODB)
    ) {
        return (parts.len() == 2).then(|| ParsedDatasetName {
            kind: of_kind,
            host,
            database: Some(owned(parts[0])),
            schema: Some(owned(parts[0])),
            table: owned(parts[1]),
        });
    }
    let (database, schema, table) = match parts.as_slice() {
        [database, schema, table] => (Some(owned(database)), Some(owned(schema)), owned(table)),
        [schema, table] => (None, Some(owned(schema)), owned(table)),
        [table] => (None, None, owned(table)),
        _ => return None,
    };
    Some(ParsedDatasetName {
        kind: of_kind,
        host,
        database,
        schema,
        table,
    })
}

/// `text.replace(/:\d+$/, "")`: a port, digits after the last colon, taken off.
fn strip_port(text: &str) -> &str {
    match text.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => text,
    }
}

/// `normalizeName`: trimmed, in lower case.
fn normalized(value: &str) -> String {
    js::trim(value).to_lowercase()
}

/// `normalizeHost`: trimmed, in lower case, without a port.
fn normalized_host(value: &str) -> String {
    strip_port(&js::trim(value).to_lowercase()).to_string()
}

/// The kinds whose schema is their database, so a store that names none reads every one it can
/// reach (`SERVER_WIDE_STORE_KINDS`).
fn is_server_wide(of_kind: &str) -> bool {
    matches!(of_kind, kind::MONGODB | kind::MYSQL | kind::CLICKHOUSE)
}

/// The schema a table is in when a dataset names it alone (`DEFAULT_SCHEMAS`).
fn default_schema(of_kind: &str) -> Option<&'static str> {
    match of_kind {
        kind::POSTGRESQL | kind::AWS_REDSHIFT_CLUSTER | kind::SNOWFLAKE => Some("public"),
        kind::SQL_SERVER => Some("dbo"),
        _ => None,
    }
}

/// A store's collection target (`readTableHealthTarget`): its database name and host, each
/// trimmed, at most 240 characters and with no space, `/`, `?`, `#` or `@`; none when neither is.
pub fn read_table_health_target(value: Option<&Value>) -> Option<(Option<String>, Option<String>)> {
    let target = value?.as_object()?;
    let read = |key: &str| {
        let name = js::trim(target.get(key)?.as_str()?);
        let is_safe = !name.is_empty()
            && js::utf16_len(name) <= MAX_TARGET_NAME_LENGTH
            && !name
                .chars()
                .any(|c| js::is_whitespace(c) || matches!(c, '/' | '?' | '#' | '@'));
        is_safe.then(|| name.to_string())
    };
    let (database_name, host) = (read("databaseName"), read("host"));
    (database_name.is_some() || host.is_some()).then_some((database_name, host))
}

/// The dbt adapters the datasets of a dbt table are named for (`ADAPTER_SCHEMES`).
fn scheme_of_adapter(adapter_type: &str) -> Option<&'static str> {
    Some(match adapter_type {
        "postgres" => "postgres",
        "mysql" | "mariadb" => "mysql",
        "sqlserver" => "sqlserver",
        "redshift" => "redshift",
        "snowflake" => "snowflake",
        "bigquery" => "bigquery",
        "clickhouse" => "clickhouse",
        "databricks" => "databricks",
        "athena" => "awsathena",
        "oracle" => "oracle",
        _ => return None,
    })
}

/// `getDbtDataset`: a dbt table as an OpenLineage dataset names it - the engine from the
/// project's adapter, and the database, schema and table from the node. dbt does not know the
/// host, so a table is matched only when one watched database of that engine has its database's
/// name. MySQL's and ClickHouse's schema is their database. None without an adapter this reads,
/// or a schema.
pub fn dbt_dataset(
    adapter_type: Option<&str>,
    database: Option<&str>,
    schema: Option<&str>,
    relation: &str,
) -> Option<(String, String)> {
    let scheme = scheme_of_adapter(adapter_type?)?;
    let schema = schema?;
    let namespace = format!("{scheme}://");
    let name = match (scheme, database) {
        ("mysql" | "clickhouse", _) | (_, None) => format!("{schema}.{relation}"),
        (_, Some(database)) => format!("{database}.{schema}.{relation}"),
    };
    Some((namespace, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(id: u128, of_kind: &str, database: Option<&str>, host: Option<&str>) -> UsageStore {
        UsageStore {
            id: Uuid::from_u128(id),
            kind: of_kind.to_string(),
            database_name: database.map(ToString::to_string),
            server_address: host.map(ToString::to_string),
        }
    }

    fn asset(id: u128, store: u128, schema: &str, name: &str) -> UsageAsset {
        UsageAsset {
            id: Uuid::from_u128(id),
            data_store_id: Uuid::from_u128(store),
            schema_name: schema.to_string(),
            name: name.to_string(),
        }
    }

    fn matched(catalog: &DatasetCatalog, namespace: &str, name: &str) -> Option<u128> {
        catalog
            .match_dataset(namespace, name)
            .map(|asset| asset.id.as_u128())
    }

    #[test]
    fn a_dataset_name_is_read_by_the_openlineage_naming_spec() {
        let parsed = parse_dataset_name("postgres://reader@Orders-DB:5432", "shop.public.orders");
        assert_eq!(
            parsed,
            Some(ParsedDatasetName {
                kind: Some(kind::POSTGRESQL),
                host: Some("orders-db".to_string()),
                database: Some("shop".to_string()),
                schema: Some("public".to_string()),
                table: "orders".to_string(),
            })
        );
        let mysql = parse_dataset_name("mysql://db:3306", "shop.orders");
        assert_eq!(
            mysql.as_ref().and_then(|p| p.schema.as_deref()),
            Some("shop")
        );
        assert_eq!(parse_dataset_name("mysql://db", "shop.public.orders"), None);
        let athena = parse_dataset_name(
            "awsathena://athena.us-east-1.amazonaws.com",
            "AwsDataCatalog.sales.orders",
        );
        assert_eq!(
            athena.as_ref().and_then(|p| p.database.as_deref()),
            Some("sales")
        );
        // A file or a topic has no kind; a name with an empty part is none.
        assert_eq!(
            parse_dataset_name("s3://bucket", "a.b").and_then(|p| p.kind),
            None
        );
        assert_eq!(parse_dataset_name("postgres://db", "shop..orders"), None);
    }

    #[test]
    fn two_stores_holding_the_same_table_are_told_apart_by_host_then_refused() {
        let catalog = DatasetCatalog::new(
            vec![
                store(1, kind::POSTGRESQL, Some("shop"), Some("staging-db:5432")),
                store(2, kind::POSTGRESQL, Some("shop"), Some("prod-db")),
            ],
            vec![
                asset(10, 1, "public", "orders"),
                asset(20, 2, "public", "orders"),
            ],
        );
        assert_eq!(
            matched(&catalog, "postgres://prod-db:5432", "shop.public.orders"),
            Some(20)
        );
        assert_eq!(
            matched(&catalog, "postgres://STAGING-DB", "shop.public.orders"),
            Some(10)
        );
        // No host to choose by, and both hold it: neither.
        assert_eq!(matched(&catalog, "postgres://", "shop.public.orders"), None);
        // Another engine's table of the same name is no watched table.
        assert_eq!(matched(&catalog, "mysql://prod-db", "shop.orders"), None);
        assert_eq!(matched(&catalog, "kafka://broker", "orders"), None);
    }

    #[test]
    fn with_no_host_the_table_decides_when_one_store_holds_it() {
        let catalog = DatasetCatalog::new(
            vec![
                store(1, kind::GCP_BIGQUERY_DATASET, Some("analytics"), None),
                store(2, kind::GCP_BIGQUERY_DATASET, Some("analytics"), None),
            ],
            vec![
                asset(10, 1, "sales", "orders"),
                asset(20, 2, "sales", "refunds"),
            ],
        );
        assert_eq!(
            matched(&catalog, "bigquery://", "analytics.sales.orders"),
            Some(10)
        );
        assert_eq!(
            matched(&catalog, "bigquery://", "analytics.sales.refunds"),
            Some(20)
        );
        assert_eq!(
            matched(&catalog, "bigquery://", "analytics.sales.missing"),
            None
        );
    }

    #[test]
    fn a_server_wide_store_reads_every_database_and_a_bare_table_takes_the_default_schema() {
        let catalog = DatasetCatalog::new(
            vec![
                store(1, kind::MYSQL, None, Some("mysql-1")),
                store(2, kind::POSTGRESQL, Some("app"), Some("pg-1")),
            ],
            vec![
                asset(10, 1, "shop", "orders"),
                asset(20, 2, "public", "users"),
                asset(21, 2, "audit", "users"),
            ],
        );
        assert_eq!(
            matched(&catalog, "mysql://mysql-1", "shop.orders"),
            Some(10)
        );
        assert_eq!(matched(&catalog, "postgres://pg-1", "users"), Some(20));
        assert_eq!(
            matched(&catalog, "postgres://pg-1", "app.audit.users"),
            Some(21)
        );
    }

    #[test]
    fn a_dbt_table_is_named_as_an_openlineage_dataset_of_its_adapter() {
        assert_eq!(
            dbt_dataset(Some("postgres"), Some("shop"), Some("public"), "orders"),
            Some(("postgres://".to_string(), "shop.public.orders".to_string()))
        );
        assert_eq!(
            dbt_dataset(Some("mysql"), Some("ignored"), Some("shop"), "orders"),
            Some(("mysql://".to_string(), "shop.orders".to_string()))
        );
        assert_eq!(
            dbt_dataset(Some("athena"), None, Some("sales"), "orders"),
            Some(("awsathena://".to_string(), "sales.orders".to_string()))
        );
        assert_eq!(
            dbt_dataset(Some("duckdb"), None, Some("main"), "orders"),
            None
        );
        assert_eq!(
            dbt_dataset(Some("postgres"), Some("shop"), None, "orders"),
            None
        );
        assert_eq!(
            dbt_dataset(None, Some("shop"), Some("public"), "orders"),
            None
        );
    }

    #[test]
    fn a_store_target_is_read_strictly() {
        let target =
            serde_json::json!({ "databaseName": " shop ", "host": "db.example.com", "port": 5432 });
        assert_eq!(
            read_table_health_target(Some(&target)),
            Some((Some("shop".to_string()), Some("db.example.com".to_string())))
        );
        let unsafe_name = serde_json::json!({ "databaseName": "a b", "host": "x@y" });
        assert_eq!(read_table_health_target(Some(&unsafe_name)), None);
        assert_eq!(read_table_health_target(Some(&Value::Null)), None);
        assert!(DatasetCatalog::default().is_empty());
    }
}
