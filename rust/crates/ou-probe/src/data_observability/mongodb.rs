//! MongoDB table-health collector over the official pure-Rust `mongodb` driver
//! (`MongoUri.ts`, `MongoDbChecks.ts`, and `MongoCatalog` in `TableHealthCollector.ts`).

use super::egress::{execute_checks_and_freshness, resolve_and_pin_host, CheckQueryRunner};
use super::*;
use ::mongodb::bson::{self, doc, Bson, Document};
use ::mongodb::options::{ClientOptions, ReadPreference, SelectionCriteria, ServerAddress};
use ::mongodb::results::CollectionType;
use ::mongodb::{Client as MongoClient, Collection, Database};
use async_trait::async_trait;
use futures::TryStreamExt;
use ou_database_agent::check_types::MAX_SEGMENTS_PER_CHECK;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use ou_mongodb_relay::{read_connection_string, MongoRelay};
use std::collections::BTreeSet;

const DEFAULT_PORT: u16 = 27017;
const MONGO_FIELD_SAMPLE_SIZE: i64 = 100;
const MONGO_COLLECTION_CONCURRENCY: usize = 4;
const MAX_COLUMNS_PER_COLLECTION_SAMPLE: usize = 500;
const MAX_COLUMN_NAME_LEN: usize = 240;
const SYSTEM_DATABASES: [&str; 3] = ["admin", "local", "config"];

/// Forbidden MongoDB aggregation stages / operators that write data, execute arbitrary JS,
/// join foreign collections, or read server-wide administrative state.
const FORBIDDEN_MONGO_KEYS: &[&str] = &[
    "$out",
    "$merge",
    "$where",
    "$function",
    "$accumulator",
    "$lookup",
    "$graphlookup",
    "$unionwith",
    "$collstats",
    "$currentop",
    "$listsessions",
    "$listlocalsessions",
    "$plancachestats",
    "$indexstats",
    "$changestream",
    "$listsampledcmds",
    "$listsearchindexes",
    "$querysettings",
    "$querystats",
    "$shardeddataDistribution",
];

/// One host parsed from a MongoDB URI (`MongoUriHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoUriHost {
    /// Lowercased hostname or IP literal.
    pub host: String,
    /// Optional explicit port (`None` for `mongodb+srv://`).
    pub port: Option<u16>,
}

/// Parsed MongoDB URI without credentials (`MongoUri`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoUri {
    /// Seed hosts listed in the URI.
    pub hosts: Vec<MongoUriHost>,
    /// True when the scheme is `mongodb+srv://`.
    pub is_srv: bool,
    /// Optional target database from the URI path.
    pub database: Option<String>,
}

/// Returns true when `name` is a MongoDB system database (`admin`, `local`, `config`).
pub(super) fn is_mongo_system_database(name: &str) -> bool {
    SYSTEM_DATABASES.contains(&name.trim().to_ascii_lowercase().as_str())
}

fn read_host_part(part: &str, is_srv: bool) -> Option<MongoUriHost> {
    let text = part.trim();
    if text.is_empty() {
        return None;
    }
    let (host, port_text) = if let Some(after_bracket) = text.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        (
            &after_bracket[..close],
            after_bracket[close + 1..].strip_prefix(':'),
        )
    } else {
        match text.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (text, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let port = match port_text
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|&p| p > 0)
    {
        Some(p) => Some(p),
        None if is_srv => None,
        None => Some(DEFAULT_PORT),
    };
    Some(MongoUriHost {
        host: host.to_ascii_lowercase(),
        port,
    })
}

/// Parses a `mongodb://` or `mongodb+srv://` URI without keeping credentials.
pub fn read_mongo_uri(value: &str) -> Option<MongoUri> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (is_srv, rest) = if lower.starts_with("mongodb+srv://") {
        (true, &trimmed[14..])
    } else if lower.starts_with("mongodb://") {
        (false, &trimmed[10..])
    } else {
        return None;
    };
    let authority_and_rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority_raw, path_raw) = match authority_and_rest.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => (authority_and_rest, None),
    };
    let host_list = match authority_raw.rsplit_once('@') {
        Some((_, hosts)) => hosts,
        None => authority_raw,
    };
    let hosts: Vec<MongoUriHost> = host_list
        .split(',')
        .filter_map(|p| read_host_part(p, is_srv))
        .collect();
    if hosts.is_empty() {
        return None;
    }
    let database = path_raw
        .and_then(percent_decode)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(MongoUri {
        hosts,
        is_srv,
        database,
    })
}

/// Recursively checks whether a MongoDB JSON aggregation pipeline contains any forbidden
/// operator key (case-insensitive).
pub(super) fn contains_forbidden_mongo_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| {
            let lower = k.trim().to_ascii_lowercase();
            FORBIDDEN_MONGO_KEYS
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&lower))
                || contains_forbidden_mongo_key(v)
        }),
        Value::Array(arr) => arr.iter().any(contains_forbidden_mongo_key),
        _ => false,
    }
}

pub(super) struct MongoCheckStatement {
    pub(super) database: String,
    pub(super) collection: String,
    pub(super) pipeline: Vec<Value>,
    pub(super) is_segmented: bool,
    pub(super) empty_value: Option<f64>,
}

pub(super) fn read_mongo_check_statement(sql: &str) -> Result<MongoCheckStatement, String> {
    let val: Value = serde_json::from_str(sql.trim())
        .map_err(|_| "MongoDB check statement is not valid JSON.".to_string())?;
    let obj = val
        .as_object()
        .ok_or_else(|| "MongoDB check statement must be a JSON object.".to_string())?;
    let database = obj
        .get("database")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let collection = obj
        .get("collection")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "MongoDB check statement is missing a collection name.".to_string())?
        .to_string();
    let pipeline = obj
        .get("pipeline")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| "MongoDB check statement is missing a pipeline array.".to_string())?;
    for stage in &pipeline {
        if contains_forbidden_mongo_key(stage) {
            return Err(
                "MongoDB check pipeline contains a forbidden stage or operator and was refused."
                    .to_string(),
            );
        }
    }
    Ok(MongoCheckStatement {
        database,
        collection,
        pipeline,
        is_segmented: obj
            .get("isSegmented")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        empty_value: obj.get("emptyValue").and_then(Value::as_f64),
    })
}

pub(super) fn read_mongo_cell(bson: &Bson) -> Cell {
    match bson {
        Bson::Null | Bson::Undefined => Cell::Null,
        Bson::Boolean(b) => Cell::Bool(*b),
        Bson::Int32(n) => Cell::Int(i64::from(*n)),
        Bson::Int64(n) => Cell::Int(*n),
        Bson::Double(f) => Cell::Float(*f),
        Bson::String(s) => Cell::Text(s.clone()),
        Bson::DateTime(dt) => {
            DateTime::from_timestamp_millis(dt.timestamp_millis()).map_or(Cell::Null, Cell::Time)
        }
        Bson::ObjectId(oid) => Cell::Text(oid.to_hex()),
        Bson::Binary(binary) => binary.to_uuid().map_or_else(
            |_| Cell::Bytes(binary.bytes.clone()),
            |id| Cell::Text(id.to_string()),
        ),
        other => Cell::Text(other.to_string()),
    }
}

fn read_mongo_schema_fields(validator: Option<&Document>) -> Option<Vec<DatabaseAgentColumn>> {
    let schema = validator?.get_document("$jsonSchema").ok()?;
    let props = schema.get_document("properties").ok()?;
    let required: HashSet<String> = schema
        .get_array("required")
        .ok()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for (idx, (name, val)) in props.iter().enumerate() {
        if out.len() >= MAX_COLUMNS_PER_COLLECTION_SAMPLE {
            break;
        }
        let data_type = val
            .as_document()
            .and_then(|d| {
                d.get_str("bsonType")
                    .or_else(|_| d.get_str("type"))
                    .ok()
                    .map(str::to_ascii_lowercase)
            })
            .unwrap_or_else(|| "mixed".to_string());
        out.push(DatabaseAgentColumn {
            name: utf16_prefix(name, MAX_COLUMN_NAME_LEN).to_string(),
            data_type,
            is_nullable: !required.contains(name),
            position: (idx + 1) as u64,
        });
    }
    (!out.is_empty()).then_some(out)
}

fn read_mongo_sampled_fields(field_docs: &[Document]) -> Vec<DatabaseAgentColumn> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut types_by_name: HashMap<String, BTreeSet<String>> = HashMap::new();
    for doc in field_docs {
        for (k, v) in doc {
            names.insert(k.clone());
            let ty = match v {
                Bson::Null | Bson::Undefined => "null",
                Bson::Boolean(_) => "bool",
                Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => "number",
                Bson::String(_) => "string",
                Bson::Array(_) => "array",
                Bson::Document(_) => "object",
                Bson::DateTime(_) => "date",
                Bson::ObjectId(_) => "objectid",
                _ => "mixed",
            };
            types_by_name
                .entry(k.clone())
                .or_default()
                .insert(ty.to_string());
        }
    }
    let total_docs = field_docs.len();
    let mut out = Vec::new();
    for (idx, name) in names
        .into_iter()
        .take(MAX_COLUMNS_PER_COLLECTION_SAMPLE)
        .enumerate()
    {
        let mut seen = types_by_name.remove(&name).unwrap_or_default();
        let has_null = seen.remove("null");
        let present_count = field_docs.iter().filter(|d| d.contains_key(&name)).count();
        let is_nullable = has_null || present_count < total_docs;
        let data_type = if seen.len() == 1 {
            seen.into_iter()
                .next()
                .unwrap_or_else(|| "mixed".to_string())
        } else if seen.is_empty() {
            "null".to_string()
        } else {
            "mixed".to_string()
        };
        out.push(DatabaseAgentColumn {
            name: utf16_prefix(&name, MAX_COLUMN_NAME_LEN).to_string(),
            data_type,
            is_nullable,
            position: (idx + 1) as u64,
        });
    }
    out
}

/// One address to try: the name of its host, and the options for it alone.
struct MongoCandidate {
    host: String,
    options: ClientOptions,
}

async fn pin_mongo_candidates(
    connection_string: &str,
    policy: &SsrfPolicy,
) -> Result<(Vec<MongoCandidate>, Option<String>), String> {
    let parsed_uri = read_mongo_uri(connection_string)
        .ok_or_else(|| "Not a valid MongoDB connection string.".to_string())?;
    for seed in &parsed_uri.hosts {
        let _ = resolve_and_pin_host(&seed.host, seed.port.unwrap_or(DEFAULT_PORT), policy).await?;
    }

    let mut base = read_connection_string(connection_string)
        .await
        .map_err(|e| e.to_string())?;
    base.app_name = Some(APPLICATION_NAME.to_string());
    base.connect_timeout = Some(CONNECT_TIMEOUT);
    base.server_selection_timeout = Some(CONNECT_TIMEOUT);
    base.max_pool_size = Some(MONGO_COLLECTION_CONCURRENCY as u32);
    base.selection_criteria = Some(SelectionCriteria::ReadPreference(
        ReadPreference::SecondaryPreferred { options: None },
    ));
    base.retry_writes = Some(false);

    if base.hosts.is_empty() {
        return Err("MongoDB connection string has no hosts.".to_string());
    }
    let mut pinned = Vec::new();
    for addr in &base.hosts {
        match addr {
            ServerAddress::Tcp { host, port } => {
                let ips = resolve_and_pin_host(host, port.unwrap_or(DEFAULT_PORT), policy).await?;
                for ip in ips {
                    let mut candidate = base.clone();
                    candidate.hosts = vec![ServerAddress::Tcp {
                        host: ip.to_string(),
                        port: *port,
                    }];
                    if candidate.load_balanced == Some(true) {
                        candidate.direct_connection = None;
                    } else {
                        candidate.direct_connection = Some(true);
                        candidate.repl_set_name = None;
                    }
                    pinned.push(MongoCandidate {
                        host: host.clone(),
                        options: candidate,
                    });
                }
            }
            #[cfg(unix)]
            ServerAddress::Unix { .. } => {
                return Err("MongoDB Unix domain socket connections are not supported.".to_string());
            }
            _ => return Err("Unsupported MongoDB server address type.".to_string()),
        }
    }
    Ok((pinned, parsed_uri.database))
}

async fn read_mongo_stats(collection: &Collection<Document>) -> (Option<u64>, Option<u64>) {
    if let Ok(mut cursor) = collection
        .aggregate(vec![doc! { "$collStats": { "storageStats": {} } }])
        .max_time(STATEMENT_TIMEOUT)
        .await
    {
        if let Ok(Some(stat)) = cursor.try_next().await {
            if let Ok(storage) = stat.get_document("storageStats") {
                let rows = storage.get("count").and_then(|v| match v {
                    Bson::Int32(n) if *n >= 0 => Some(*n as u64),
                    Bson::Int64(n) if *n >= 0 => Some(*n as u64),
                    Bson::Double(f) if f.is_finite() && *f >= 0.0 => Some(f.floor() as u64),
                    _ => None,
                });
                let size = storage.get("size").and_then(|v| match v {
                    Bson::Int32(n) if *n >= 0 => Some(*n as u64),
                    Bson::Int64(n) if *n >= 0 => Some(*n as u64),
                    Bson::Double(f) if f.is_finite() && *f >= 0.0 => Some(f.floor() as u64),
                    _ => None,
                });
                if rows.is_some() || size.is_some() {
                    return (rows, size);
                }
            }
        }
    }
    let rows = collection
        .estimated_document_count()
        .max_time(STATEMENT_TIMEOUT)
        .await
        .ok();
    (rows, None)
}

async fn read_mongo_sample(
    collection: &Collection<Document>,
) -> (Option<DateTime<Utc>>, Vec<DatabaseAgentColumn>) {
    let pipeline = vec![
        doc! { "$sort": { "_id": -1 } },
        doc! { "$limit": MONGO_FIELD_SAMPLE_SIZE },
    ];
    let Ok(mut cursor) = collection
        .aggregate(pipeline)
        .max_time(STATEMENT_TIMEOUT)
        .await
    else {
        return (None, Vec::new());
    };
    let mut docs = Vec::new();
    while let Ok(Some(d)) = cursor.try_next().await {
        docs.push(d);
    }
    let newest_at = docs
        .first()
        .and_then(|d| d.get("_id"))
        .and_then(Bson::as_object_id)
        .and_then(|oid| DateTime::from_timestamp_millis(oid.timestamp().timestamp_millis()));
    let cols = read_mongo_sampled_fields(&docs);
    (newest_at, cols)
}

/// A client, the relay its connections go through, which has to last as long, and the databases
/// to read.
async fn open_mongo_client(
    connection_string: &str,
    policy: &SsrfPolicy,
) -> Result<(MongoClient, MongoRelay, Vec<String>), String> {
    let (candidates, named_db) = pin_mongo_candidates(connection_string, policy).await?;
    let mut last_error: Option<String> = None;
    for MongoCandidate { host, mut options } in candidates {
        let relay = match MongoRelay::start(&mut options, &host).await {
            Ok(relay) => relay,
            Err(e) => {
                last_error = Some(e);
                continue;
            }
        };
        let client = match MongoClient::with_options(options) {
            Ok(c) => c,
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };
        let connected = if let Some(ref db) = named_db {
            client
                .database(db)
                .run_command(doc! { "ping": 1 })
                .await
                .map(|_| vec![db.clone()])
        } else {
            client
                .list_database_names()
                .authorized_databases(true)
                .await
                .map(|mut names| {
                    names.retain(|n| !is_mongo_system_database(n));
                    names.sort();
                    names
                })
        };
        match connected {
            Ok(dbs) => return Ok((client, relay, dbs)),
            Err(e) => last_error = Some(relay.explain(&e)),
        }
    }
    Err(last_error.unwrap_or_else(|| "Could not connect to MongoDB.".to_string()))
}

async fn read_mongo_database(
    database: &Database,
    remaining_tables: usize,
    max_columns: usize,
    excluded: &HashSet<String>,
    collected_at: DateTime<Utc>,
) -> Result<(Vec<RawTable>, Vec<ColumnRow>, Vec<CollectedLineageEdge>), String> {
    let db_name = database.name().to_string();
    let mut cursor = database
        .list_collections()
        .await
        .map_err(|e| e.to_string())?;
    let mut tables = Vec::new();
    let mut columns = Vec::new();
    let mut edges = Vec::new();

    while let Some(spec) = cursor.try_next().await.map_err(|e| e.to_string())? {
        if tables.len() >= remaining_tables {
            break;
        }
        let name = utf16_prefix(&spec.name, MAX_IDENTIFIER_LENGTH).to_string();
        if name.is_empty()
            || name.starts_with("system.")
            || is_table_excluded(&db_name, &name, excluded)
        {
            continue;
        }
        let is_view = matches!(spec.collection_type, CollectionType::View);
        if is_view {
            if let Some(view_on) = spec.options.view_on.as_deref().filter(|v| !v.is_empty()) {
                edges.push(CollectedLineageEdge {
                    source: VIEW_DEFINITION_SOURCE.to_string(),
                    upstream_database: None,
                    upstream_schema: db_name.clone(),
                    upstream_table: utf16_prefix(view_on, MAX_IDENTIFIER_LENGTH).to_string(),
                    downstream_schema: db_name.clone(),
                    downstream_table: name.clone(),
                    seconds_since_seen: None,
                    seen_by: None,
                });
            }
            tables.push(RawTable {
                schema: db_name.clone(),
                name,
                kind: asset_kind::VIEW.to_string(),
                estimated_rows: None,
                size_in_bytes: None,
                write_count: None,
                seconds_since_change: None,
                read_count: None,
                seconds_since_read: None,
                columns: None,
                is_change_time_from_data: None,
                columns_not_read: None,
                entity_set_name: None,
            });
            continue;
        }

        let coll = database.collection::<Document>(&name);
        let ((rows, size), (newest_at, sampled_cols)) =
            tokio::join!(read_mongo_stats(&coll), read_mongo_sample(&coll));
        let declared = read_mongo_schema_fields(spec.options.validator.as_ref());
        let cols = declared.unwrap_or(sampled_cols);
        for col in cols {
            if columns.len() < max_columns {
                columns.push(ColumnRow {
                    schema: db_name.clone(),
                    table: name.clone(),
                    column: col,
                });
            }
        }
        tables.push(RawTable {
            schema: db_name.clone(),
            name,
            kind: asset_kind::TABLE.to_string(),
            estimated_rows: rows,
            size_in_bytes: size,
            write_count: None,
            seconds_since_change: newest_at.map(|dt| {
                let secs = (collected_at - dt).num_seconds();
                if secs > 0 {
                    secs as u64
                } else {
                    0
                }
            }),
            read_count: None,
            seconds_since_read: None,
            columns: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });
    }
    Ok((tables, columns, edges))
}

async fn run_mongo_check_query(
    client: &MongoClient,
    default_db: &str,
    sql: &str,
) -> Result<Vec<Row>, String> {
    let stmt = read_mongo_check_statement(sql)?;
    let db_name = if stmt.database.is_empty() {
        default_db
    } else {
        stmt.database.as_str()
    };
    let mut pipeline = Vec::with_capacity(stmt.pipeline.len() + 1);
    for stage in &stmt.pipeline {
        let doc: Document = bson::serialize_to_document(stage)
            .map_err(|e| format!("Invalid MongoDB pipeline stage: {e}"))?;
        pipeline.push(doc);
    }
    pipeline.push(doc! { "$limit": MAX_SEGMENTS_PER_CHECK as i64 });

    let mut cursor = client
        .database(db_name)
        .collection::<Document>(&stmt.collection)
        .aggregate(pipeline)
        .max_time(STATEMENT_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let mut docs = Vec::new();
    while let Some(d) = cursor.try_next().await.map_err(|e| e.to_string())? {
        docs.push(d);
    }
    if docs.is_empty() {
        if stmt.is_segmented {
            return Ok(Vec::new());
        }
        return Ok(vec![Row {
            cells: vec![(
                "value".to_string(),
                stmt.empty_value.map_or(Cell::Null, Cell::Float),
            )],
        }]);
    }
    Ok(docs
        .iter()
        .map(|d| Row {
            cells: d
                .iter()
                .map(|(k, v)| (k.clone(), read_mongo_cell(v)))
                .collect(),
        })
        .collect())
}

struct MongoCheckRunner<'a> {
    client: &'a MongoClient,
    default_db: &'a str,
}

#[async_trait]
impl CheckQueryRunner for MongoCheckRunner<'_> {
    async fn run_check_query(
        &mut self,
        sql: &str,
        _params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, String> {
        run_mongo_check_query(self.client, self.default_db, sql).await
    }
}

pub(super) async fn collect_mongodb(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let (client, _relay, databases) = open_mongo_client(connection_string, policy).await?;
    let collected_at = Utc::now();
    let excluded = read_exclusions(&work.exclusions);
    let mut warnings = Vec::new();
    let mut tables = Vec::new();
    let mut columns = Vec::new();
    let mut view_edges = Vec::new();

    for db_name in &databases {
        if excluded.contains(&db_name.to_ascii_lowercase()) || tables.len() >= work.max_tables {
            continue;
        }
        let db = client.database(db_name);
        match read_mongo_database(
            &db,
            work.max_tables.saturating_sub(tables.len()),
            work.max_columns.saturating_sub(columns.len()),
            &excluded,
            collected_at,
        )
        .await
        {
            Ok((t, c, e)) => {
                tables.extend(t);
                columns.extend(c);
                view_edges.extend(e);
            }
            Err(err) => warnings.push(format!(
                "The collections of {db_name} were left out: {}",
                utf16_prefix(&err, 200)
            )),
        }
    }

    let default_db = databases.first().map(String::as_str).unwrap_or("test");
    let mut runner = MongoCheckRunner {
        client: &client,
        default_db,
    };
    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut runner).await;

    let lineage = (work.query_history_lookback_in_seconds > 0).then_some(LineageRead {
        edges: view_edges,
        is_view_lineage_complete: true,
        warnings: Vec::new(),
    });
    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "mongodb",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
