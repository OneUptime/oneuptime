//! Which table a database span touched (Node's `TableUsageMatching.ts` and
//! `Types/DataObservability/DataAssetUsage.ts` at `9d77202ce4e`).
//!
//! Spans name a database and a table the way the application sees them: `db.system.name`,
//! `db.namespace` (the database, `instance|database` for SQL Server), `db.collection.name`
//! (`orders`, `public.orders`, `[dbo].[orders]`) and `server.address`. A collection of a store names
//! the database it reads, so a span is tied to a table when its system is the store's engine; its
//! database is the store's - or, with none on the span, the store is the project's only one of that
//! engine; when two stores share the database's name, its server address is one store's; and its
//! table is one of the store's, by schema when the span names one, else by name alone, the engine's
//! default schema winning a tie.
//!
//! Anything less certain is left out: a service missing from a table's page is better than a staging
//! service listed as writing production.

use crate::data_security::kinds::{kind, kind_of_database_engine};
use ou_database_agent::js::js_trim;
use std::collections::HashMap;
use uuid::Uuid;

/// The longest identifier part kept; a table name is never this long.
const MAX_IDENTIFIER_LENGTH: usize = 240;
/// The longest operation name kept, as an instrumentation may send anything.
const MAX_OPERATION_LENGTH: usize = 32;

/// How a service uses a table (`DataAssetAccessKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccessKind {
    /// It changes the table's rows.
    Write,
    /// It reads them.
    Read,
}

impl AccessKind {
    /// As a usage's row holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Write => "Write",
            Self::Read => "Read",
        }
    }
}

/// `normalizeOperation`: an operation as it is stored - its first word, upper case.
pub fn normalize_operation(value: &str) -> Option<String> {
    let word = js_trim(value).split_whitespace().next()?.to_uppercase();
    let operation: String = word
        .chars()
        .filter(|c| c.is_ascii_uppercase() || *c == '_')
        .take(MAX_OPERATION_LENGTH)
        .collect();
    (!operation.is_empty()).then_some(operation)
}

/// `getAccessKindOfOperation`, of one [`normalize_operation`] read: whether it reads or writes the
/// table; none for one that is neither (BEGIN, SET...).
pub fn access_kind_of(operation: &str) -> Option<AccessKind> {
    match operation {
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "UPSERT" | "REPLACE" | "COPY" | "TRUNCATE"
        | "LOAD" | "BULK" | "INSERTONE" | "INSERTMANY" | "UPDATEONE" | "UPDATEMANY"
        | "REPLACEONE" | "DELETEONE" | "DELETEMANY" | "BULKWRITE" | "FINDANDMODIFY"
        | "FINDONEANDUPDATE" | "FINDONEANDREPLACE" | "FINDONEANDDELETE" => Some(AccessKind::Write),
        "SELECT"
        | "WITH"
        | "SHOW"
        | "FETCH"
        | "READ"
        | "FIND"
        | "FINDONE"
        | "AGGREGATE"
        | "COUNT"
        | "COUNTDOCUMENTS"
        | "ESTIMATEDDOCUMENTCOUNT"
        | "DISTINCT"
        | "GETMORE" => Some(AccessKind::Read),
        _ => None,
    }
}

/// The calls of one service to one table, as discovery reads them back grouped
/// (`SpanTableUsageRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpanCalls {
    /// `db.system.name`.
    pub db_system: String,
    /// `db.namespace`.
    pub db_namespace: String,
    /// `server.address`.
    pub server_address: String,
    /// `db.collection.name`.
    pub collection: String,
    /// `db.operation.name`.
    pub operation: String,
}

/// A store table health reads, with the database its collection named (`UsageStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageStore {
    /// The store.
    pub id: Uuid,
    /// Its kind.
    pub kind: String,
    /// Its database.
    pub database_name: Option<String>,
    /// Where it is.
    pub server_address: Option<String>,
}

/// A table of one of them (`UsageAsset`).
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

/// Which table a call touched, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageMatch {
    /// The table.
    pub data_asset_id: Uuid,
    /// Its store.
    pub data_store_id: Uuid,
    /// Whether it was read or written.
    pub access: AccessKind,
    /// The operation.
    pub operation: String,
}

fn normalized(value: &str) -> String {
    js_trim(value).to_lowercase()
}

/// `getStoreKindOfDbSystem`: the kind of store a span's database system is.
fn kind_of_db_system(value: &str) -> Option<&'static str> {
    let system = normalized(value);
    Some(match system.as_str() {
        "" => return None,
        "microsoft.sql_server" | "azure.sql_server" => kind::SQL_SERVER,
        "redshift" | "aws.redshift" => kind::AWS_REDSHIFT_CLUSTER,
        "snowflake" => kind::SNOWFLAKE,
        "bigquery" | "gcp.bigquery" => kind::GCP_BIGQUERY_DATASET,
        "clickhouse" => kind::CLICKHOUSE,
        "databricks" => kind::DATABRICKS,
        "athena" | "aws.athena" => kind::AWS_ATHENA,
        _ => return kind_of_database_engine(&system),
    })
}

/// The kinds whose schema is their database, so a store that names none reads every one it can
/// reach (`SERVER_WIDE_STORE_KINDS`).
fn is_server_wide(of_kind: &str) -> bool {
    matches!(of_kind, kind::MONGODB | kind::MYSQL | kind::CLICKHOUSE)
}

/// The schema a table is in when a statement names it alone (`DEFAULT_SCHEMAS`).
fn default_schema(of_kind: &str) -> Option<&'static str> {
    match of_kind {
        kind::POSTGRESQL | kind::AWS_REDSHIFT_CLUSTER | kind::SNOWFLAKE => Some("public"),
        kind::SQL_SERVER => Some("dbo"),
        _ => None,
    }
}

/// `readNamespaceDatabase`: the database a span's namespace names - `orders`, or
/// `instance|orders` for SQL Server.
fn database_of_namespace(value: &str) -> Option<String> {
    let database = normalized(value.rsplit('|').next().unwrap_or_default());
    (!database.is_empty() && database.encode_utf16().count() <= MAX_IDENTIFIER_LENGTH)
        .then_some(database)
}

/// `parseCollectionName`: the table a collection names, with its schema when it names one -
/// `orders`, `public.orders`, `[dbo].[orders]`, or SQL Server's three parts, the database first.
/// None for anything that is not a plain name: a subquery, a list, a statement fragment.
pub fn parse_collection(value: &str) -> Option<(Option<String>, String)> {
    let mut parts = vec![String::new()];
    let mut quote: Option<char> = None;
    for c in js_trim(value).chars() {
        match quote {
            Some(end) if c == end => quote = None,
            Some(_) => parts.last_mut()?.push(c),
            None => match c {
                '"' | '`' => quote = Some(c),
                '[' => quote = Some(']'),
                '.' => parts.push(String::new()),
                // Outside quotes, a list, a call or an alias: not one plain name.
                ',' | '(' | ')' => return None,
                c if c.is_whitespace() => return None,
                c => parts.last_mut()?.push(c),
            },
        }
    }
    let parts: Vec<String> = parts.iter().map(|part| normalized(part)).collect();
    let is_name = quote.is_none()
        && parts.len() <= 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.encode_utf16().count() <= MAX_IDENTIFIER_LENGTH);
    if !is_name {
        return None;
    }
    let table = parts.last()?.clone();
    let schema = parts.len().checked_sub(2).map(|at| parts[at].clone());
    Some((schema, table))
}

/// A server's address without its port.
fn host_of(value: &str) -> String {
    let host = normalized(value);
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
            name.to_string()
        }
        _ => host,
    }
}

/// The project's stores and tables, as calls are matched against them.
#[derive(Debug, Default)]
pub struct UsageCatalog {
    stores: Vec<UsageStore>,
    /// Each store's tables by lower-case name, in the order read.
    tables: HashMap<(Uuid, String), Vec<UsageAsset>>,
}

impl UsageCatalog {
    /// The catalog of these stores and tables.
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

    /// Whether the project has no store to match a call against.
    pub fn is_empty(&self) -> bool {
        self.stores.is_empty()
    }

    /// `findUsageStore`: the one store a call went to; none when that cannot be said for sure.
    fn store_of(&self, calls: &SpanCalls) -> Option<&UsageStore> {
        let of_kind = kind_of_db_system(&calls.db_system)?;
        let mut stores = self.stores.iter().filter(|store| store.kind == of_kind);
        let Some(database) = database_of_namespace(&calls.db_namespace) else {
            let only = stores.next()?;
            return stores.next().is_none().then_some(only);
        };
        let named: Vec<&UsageStore> = stores
            .filter(|store| match &store.database_name {
                Some(name) => normalized(name) == database,
                // One that names no database reads every one it can reach.
                None => is_server_wide(of_kind),
            })
            .collect();
        if let [only] = named.as_slice() {
            return Some(only);
        }
        let host = host_of(&calls.server_address);
        if host.is_empty() {
            return None;
        }
        let mut on_host = named
            .into_iter()
            .filter(|store| host_of(store.server_address.as_deref().unwrap_or_default()) == host);
        let only = on_host.next()?;
        on_host.next().is_none().then_some(only)
    }

    /// `findUsageAsset`: the table of a store a collection names; none when it is not one, or
    /// could be several.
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

    /// `matchSpanTableUsage`: which table these calls touched, and how.
    pub fn match_calls(&self, calls: &SpanCalls) -> Option<UsageMatch> {
        let operation = normalize_operation(&calls.operation)?;
        let access = access_kind_of(&operation)?;
        let store = self.store_of(calls)?;
        let (schema, table) = if store.kind == kind::MONGODB {
            // One name, dots and all, in the database its namespace names.
            let table = normalized(&calls.collection);
            if table.is_empty() || table.encode_utf16().count() > MAX_IDENTIFIER_LENGTH {
                return None;
            }
            (database_of_namespace(&calls.db_namespace), table)
        } else {
            let (schema, table) = parse_collection(&calls.collection)?;
            // MySQL's and ClickHouse's schema is the database: a bare table is in the one the call
            // names, so a store of the whole server matches only that database's table.
            let is_database = matches!(store.kind.as_str(), kind::MYSQL | kind::CLICKHOUSE);
            let schema = match schema {
                None if is_database => database_of_namespace(&calls.db_namespace),
                schema => schema,
            };
            (schema, table)
        };
        let asset = self.table_of(store, schema.as_deref(), &table)?;
        Some(UsageMatch {
            data_asset_id: asset.id,
            data_store_id: asset.data_store_id,
            access,
            operation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(n: u128, of_kind: &str, database: Option<&str>, host: Option<&str>) -> UsageStore {
        UsageStore {
            id: Uuid::from_u128(n),
            kind: of_kind.to_string(),
            database_name: database.map(str::to_string),
            server_address: host.map(str::to_string),
        }
    }

    fn table(n: u128, of_store: u128, schema: &str, name: &str) -> UsageAsset {
        UsageAsset {
            id: Uuid::from_u128(n),
            data_store_id: Uuid::from_u128(of_store),
            schema_name: schema.to_string(),
            name: name.to_string(),
        }
    }

    fn calls(system: &str, namespace: &str, host: &str, collection: &str, op: &str) -> SpanCalls {
        SpanCalls {
            db_system: system.to_string(),
            db_namespace: namespace.to_string(),
            server_address: host.to_string(),
            collection: collection.to_string(),
            operation: op.to_string(),
        }
    }

    fn catalog() -> UsageCatalog {
        UsageCatalog::new(
            vec![
                store(1, kind::POSTGRESQL, Some("orders"), Some("prod.internal")),
                store(
                    2,
                    kind::POSTGRESQL,
                    Some("orders"),
                    Some("staging.internal"),
                ),
                store(3, kind::MYSQL, None, None),
                store(4, kind::MONGODB, Some("shop"), None),
                store(5, kind::SQL_SERVER, Some("Billing"), None),
            ],
            vec![
                table(11, 1, "public", "orders"),
                table(12, 1, "archive", "orders"),
                table(21, 2, "public", "orders"),
                table(31, 3, "ledger", "entries"),
                table(32, 3, "payroll", "entries"),
                table(41, 4, "shop", "orders.archive"),
                table(51, 5, "dbo", "Invoices"),
            ],
        )
    }

    #[test]
    fn a_call_is_tied_to_the_one_table_it_can_be() {
        let catalog = catalog();
        let of = |calls: SpanCalls| {
            catalog
                .match_calls(&calls)
                .map(|found| (found.data_asset_id.as_u128(), found.access))
        };
        for (calls, wanted) in [
            (
                calls(
                    "postgresql",
                    "orders",
                    "prod.internal:5432",
                    "orders",
                    "select",
                ),
                Some((11, AccessKind::Read)),
            ),
            (
                calls(
                    "postgresql",
                    "orders",
                    "staging.internal",
                    "public.orders",
                    "INSERT",
                ),
                Some((21, AccessKind::Write)),
            ),
            (
                calls(
                    "postgres",
                    "orders",
                    "prod.internal",
                    "\"archive\".\"Orders\"",
                    "UPDATE x",
                ),
                Some((12, AccessKind::Write)),
            ),
            // Two databases of the name, and nothing says which.
            (calls("postgresql", "orders", "", "orders", "SELECT"), None),
            (
                calls("postgresql", "orders", "other.internal", "orders", "SELECT"),
                None,
            ),
            (
                calls("mysql", "ledger", "", "entries", "SELECT"),
                Some((31, AccessKind::Read)),
            ),
            (
                calls("mongodb", "shop", "", "orders.archive", "findOneAndUpdate"),
                Some((41, AccessKind::Write)),
            ),
            (
                calls(
                    "microsoft.sql_server",
                    "SQL1|billing",
                    "",
                    "[dbo].[Invoices]",
                    "SELECT",
                ),
                Some((51, AccessKind::Read)),
            ),
            // The only store of its engine, whatever database a span leaves out.
            (
                calls("mssql", "", "", "billing.dbo.invoices", "DELETE"),
                Some((51, AccessKind::Write)),
            ),
            (
                calls("mssql", "", "", "invoices, customers", "SELECT"),
                None,
            ),
            (calls("mssql", "", "", "invoices", "BEGIN"), None),
            (calls("cassandra", "", "", "invoices", "SELECT"), None),
        ] {
            assert_eq!(of(calls.clone()), wanted, "{calls:?}");
        }
    }

    #[test]
    fn a_collection_is_a_plain_name() {
        assert_eq!(
            parse_collection("\"a\".\"b.c\""),
            Some((Some("a".to_string()), "b.c".to_string()))
        );
        assert_eq!(
            parse_collection("Orders"),
            Some((None, "orders".to_string()))
        );
        for other in ["", "a.b.c.d", "(select 1)", "orders o", "a..b", "\"a"] {
            assert_eq!(parse_collection(other), None, "{other}");
        }
    }
}
