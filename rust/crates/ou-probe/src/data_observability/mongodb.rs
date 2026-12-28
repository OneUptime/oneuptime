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
use ou_data_source_reader::http::EngineError;
use ou_data_source_reader::warehouse::{
    contains_forbidden_mongo_probe_key, read_mongo_collection_stats, read_mongo_field_type,
    read_mongo_time_series_fields,
};
use ou_database_agent::check_types::MAX_SEGMENTS_PER_CHECK;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use ou_mongodb_relay::{describe_mongo_error, read_connection_string, MongoRelay};

const DEFAULT_PORT: u16 = 27017;
const MONGO_FIELD_SAMPLE_SIZE: i64 = 100;
const MONGO_COLLECTION_CONCURRENCY: usize = 4;
const MAX_COLUMNS_PER_COLLECTION_SAMPLE: usize = 500;
const MAX_COLUMN_NAME_LEN: usize = 240;
const SYSTEM_DATABASES: [&str; 3] = ["admin", "local", "config"];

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
/// operator key (case-insensitive) or exceeds the nesting depth limit. Allows `$lookup`,
/// `$graphLookup`, and `$unionWith` (used by Orphan Count and custom read-only pipelines).
pub(super) fn contains_forbidden_mongo_key(value: &Value) -> bool {
    contains_forbidden_mongo_probe_key(value, 1)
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
    for (name, val) in props.iter().filter(|(k, _)| !k.is_empty()) {
        if out.len() >= MAX_COLUMNS_PER_COLLECTION_SAMPLE {
            break;
        }
        let declared = val
            .as_document()
            .and_then(|d| d.get("bsonType").or_else(|| d.get("type")));
        let types: Vec<String> = match declared {
            Some(Bson::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            Some(Bson::String(s)) => vec![s.clone()],
            _ => vec!["mixed".to_string()],
        };
        let allows_null = types.iter().any(|t| t.trim().eq_ignore_ascii_case("null"));
        let position = (out.len() + 1) as u64;
        out.push(DatabaseAgentColumn {
            name: utf16_prefix(name, MAX_COLUMN_NAME_LEN).to_string(),
            data_type: read_mongo_field_type(&types),
            is_nullable: !required.contains(name) || allows_null,
            position,
        });
    }
    (!out.is_empty()).then_some(out)
}

/// Converts `$facet` sampled field documents (`{ _id: name, types: [...] }`) into sorted
/// [`DatabaseAgentColumn`]s (`readMongoSampledFields`), matching the server engine.
fn read_mongo_sampled_fields(field_docs: &[Document]) -> Vec<DatabaseAgentColumn> {
    let mut fields: Vec<(String, Vec<String>)> = field_docs
        .iter()
        .filter_map(|doc| {
            let name = doc
                .get_str("_id")
                .ok()
                .map(|s| utf16_prefix(s, MAX_COLUMN_NAME_LEN).to_string())
                .unwrap_or_default();
            if name.is_empty() {
                return None;
            }
            let types: Vec<String> = doc
                .get_array("types")
                .ok()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|b| b.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Some((name, types))
        })
        .collect();

    fields.sort_by(|a, b| {
        if a.0 == b.0 {
            std::cmp::Ordering::Equal
        } else if a.0 == "_id" {
            std::cmp::Ordering::Less
        } else if b.0 == "_id" {
            std::cmp::Ordering::Greater
        } else {
            a.0.cmp(&b.0)
        }
    });
    fields.truncate(MAX_COLUMNS_PER_COLLECTION_SAMPLE);

    fields
        .into_iter()
        .enumerate()
        .map(|(idx, (name, types))| DatabaseAgentColumn {
            is_nullable: name != "_id",
            name,
            data_type: read_mongo_field_type(&types),
            position: (idx + 1) as u64,
        })
        .collect()
}

fn build_mongo_sample_pipeline() -> Vec<Document> {
    vec![
        doc! { "$sort": { "_id": -1 } },
        doc! { "$limit": MONGO_FIELD_SAMPLE_SIZE },
        doc! {
            "$facet": {
                "newest": [{ "$limit": 1 }, { "$project": { "_id": 1 } }],
                "fields": [
                    { "$project": { "_id": 0, "field": { "$objectToArray": "$$ROOT" } } },
                    { "$unwind": "$field" },
                    { "$group": { "_id": "$field.k", "types": { "$addToSet": { "$type": "$field.v" } } } },
                    { "$sort": { "_id": 1 } },
                    { "$limit": MAX_COLUMNS_PER_COLLECTION_SAMPLE as i64 },
                ],
            }
        },
    ]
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
        .map_err(|e| describe_mongo_error(&e))?;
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

async fn read_mongo_stats(
    collection: &Collection<Document>,
    with_counters: bool,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    let coll_stats_stage = if with_counters {
        doc! { "$collStats": { "storageStats": { "scale": 1 }, "latencyStats": {} } }
    } else {
        doc! { "$collStats": { "storageStats": { "scale": 1 } } }
    };
    let pipeline = vec![
        coll_stats_stage,
        doc! {
            "$project": {
                "storageStats.count": 1,
                "storageStats.size": 1,
                "storageStats.storageSize": 1,
                "storageStats.totalIndexSize": 1,
                "storageStats.totalSize": 1,
                "latencyStats.writes.ops": 1,
            }
        },
    ];
    if let Ok(mut cursor) = collection
        .aggregate(pipeline)
        .max_time(STATEMENT_TIMEOUT)
        .selection_criteria(SelectionCriteria::ReadPreference(
            ReadPreference::PrimaryPreferred { options: None },
        ))
        .await
    {
        let mut docs = Vec::new();
        let mut ok = true;
        loop {
            match cursor.try_next().await {
                Ok(Some(d)) => {
                    if let Ok(v) = serde_json::to_value(&d) {
                        docs.push(v);
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return read_mongo_collection_stats(&docs);
        }
    }
    let rows = if with_counters {
        collection
            .estimated_document_count()
            .max_time(STATEMENT_TIMEOUT)
            .await
            .ok()
    } else {
        None
    };
    (rows, None, None)
}

async fn read_mongo_sample(
    collection: &Collection<Document>,
) -> Option<(Option<DateTime<Utc>>, Vec<DatabaseAgentColumn>)> {
    let mut cursor = collection
        .aggregate(build_mongo_sample_pipeline())
        .max_time(STATEMENT_TIMEOUT)
        .await
        .ok()?;
    let sample = cursor.try_next().await.ok()??;
    let newest_at = sample
        .get_array("newest")
        .ok()
        .and_then(|arr| arr.first())
        .and_then(Bson::as_document)
        .and_then(|d| d.get("_id"))
        .and_then(Bson::as_object_id)
        .and_then(|oid| DateTime::from_timestamp_millis(oid.timestamp().timestamp_millis()));
    let field_docs: Vec<Document> = sample
        .get_array("fields")
        .ok()
        .map(|arr| {
            arr.iter()
                .filter_map(|b| b.as_document().cloned())
                .collect()
        })
        .unwrap_or_default();
    Some((newest_at, read_mongo_sampled_fields(&field_docs)))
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
                last_error = Some(describe_mongo_error(&e));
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

struct MongoCollectionSpec {
    name: String,
    collection_type: CollectionType,
    view_on: Option<String>,
    validator: Option<Document>,
    options_json: Value,
}

async fn list_mongo_collections(database: &Database) -> Result<Vec<MongoCollectionSpec>, String> {
    let mut specs = Vec::new();
    match database.list_collections().await {
        Ok(mut cursor) => {
            while let Some(spec) = cursor
                .try_next()
                .await
                .map_err(|e| describe_mongo_error(&e))?
            {
                let name = utf16_prefix(&spec.name, MAX_IDENTIFIER_LENGTH).to_string();
                if name.is_empty() || name.starts_with("system.") {
                    continue;
                }
                let view_on = spec
                    .options
                    .view_on
                    .as_deref()
                    .map(|v| utf16_prefix(v.trim(), MAX_IDENTIFIER_LENGTH).to_string())
                    .filter(|v| !v.is_empty());
                let validator = spec.options.validator.clone();
                let options_json =
                    serde_json::to_value(&spec.options).unwrap_or(Value::Object(Map::new()));
                specs.push(MongoCollectionSpec {
                    name,
                    collection_type: spec.collection_type,
                    view_on,
                    validator,
                    options_json,
                });
            }
        }
        Err(_) => {
            let names = database
                .list_collection_names()
                .authorized_collections(true)
                .await
                .map_err(|e| describe_mongo_error(&e))?;
            for raw_name in names {
                let name = utf16_prefix(&raw_name, MAX_IDENTIFIER_LENGTH).to_string();
                if name.is_empty() || name.starts_with("system.") {
                    continue;
                }
                specs.push(MongoCollectionSpec {
                    name,
                    collection_type: CollectionType::Collection,
                    view_on: None,
                    validator: None,
                    options_json: Value::Object(Map::new()),
                });
            }
        }
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(specs)
}

struct MongoCollectionRead {
    table: RawTable,
    columns: Option<Vec<DatabaseAgentColumn>>,
    view_on: Option<String>,
}

async fn read_mongo_collection(
    database: Database,
    spec: MongoCollectionSpec,
    collected_at: DateTime<Utc>,
) -> MongoCollectionRead {
    let db_name = database.name().to_string();
    let mut table = RawTable {
        schema: db_name.clone(),
        name: spec.name.clone(),
        kind: if matches!(spec.collection_type, CollectionType::View) {
            asset_kind::VIEW.to_string()
        } else {
            asset_kind::TABLE.to_string()
        },
        estimated_rows: None,
        size_in_bytes: None,
        write_count: None,
        seconds_since_change: None,
        read_count: None,
        seconds_since_read: None,
        columns: None,
        columns_are_inferred: None,
        is_change_time_from_data: None,
        columns_not_read: None,
        entity_set_name: None,
    };

    if matches!(spec.collection_type, CollectionType::View) {
        return MongoCollectionRead {
            table,
            columns: None,
            view_on: spec.view_on,
        };
    }

    let coll = database.collection::<Document>(&spec.name);
    if matches!(spec.collection_type, CollectionType::Timeseries) {
        let (_, size, _) = read_mongo_stats(&coll, false).await;
        table.size_in_bytes = size;
        return MongoCollectionRead {
            table,
            columns: read_mongo_time_series_fields(Some(&spec.options_json)),
            view_on: None,
        };
    }

    let ((rows, size, writes), sample) =
        tokio::join!(read_mongo_stats(&coll, true), read_mongo_sample(&coll),);
    let declared = read_mongo_schema_fields(spec.validator.as_ref());
    let newest_at = sample.as_ref().and_then(|(dt, _)| *dt);
    table.estimated_rows = rows;
    table.size_in_bytes = size;
    table.write_count = writes;
    table.columns_are_inferred = declared.is_none().then_some(true);
    table.seconds_since_change = newest_at.map(|dt| {
        let secs = (collected_at - dt).num_seconds();
        if secs > 0 {
            secs as u64
        } else {
            0
        }
    });
    let cols = declared.or_else(|| sample.map(|(_, c)| c));
    MongoCollectionRead {
        table,
        columns: cols,
        view_on: None,
    }
}

struct MongoDatabaseRead {
    tables: Vec<RawTable>,
    columns: Vec<ColumnRow>,
    edges: Vec<CollectedLineageEdge>,
    columns_unknown: HashSet<String>,
}

async fn read_mongo_database(
    database: &Database,
    remaining_tables: usize,
    max_columns: usize,
    excluded: &HashSet<String>,
    collected_at: DateTime<Utc>,
) -> Result<MongoDatabaseRead, String> {
    let db_name = database.name().to_string();
    let specs: Vec<MongoCollectionSpec> = list_mongo_collections(database)
        .await?
        .into_iter()
        .filter(|spec| !is_table_excluded(&db_name, &spec.name, excluded))
        .take(remaining_tables)
        .collect();

    let mut tables = Vec::new();
    let mut columns = Vec::new();
    let mut edges = Vec::new();
    let mut columns_unknown = HashSet::new();

    let mut batch_iter = specs.into_iter();
    loop {
        let batch: Vec<MongoCollectionSpec> = batch_iter
            .by_ref()
            .take(MONGO_COLLECTION_CONCURRENCY)
            .collect();
        if batch.is_empty() {
            break;
        }
        let reads = futures::future::join_all(
            batch
                .into_iter()
                .map(|spec| read_mongo_collection(database.clone(), spec, collected_at)),
        )
        .await;
        for read in reads {
            let table_name = read.table.name.clone();
            tables.push(read.table);
            match read.columns {
                None => {
                    columns_unknown.insert(catalog_key(&db_name, &table_name));
                }
                Some(cols) => {
                    for col in cols {
                        if columns.len() < max_columns {
                            columns.push(ColumnRow {
                                schema: db_name.clone(),
                                table: table_name.clone(),
                                column: col,
                            });
                        }
                    }
                }
            }
            if let Some(view_on) = read.view_on {
                if !view_on.eq_ignore_ascii_case(&table_name) {
                    edges.push(CollectedLineageEdge {
                        source: VIEW_DEFINITION_SOURCE.to_string(),
                        upstream_database: None,
                        upstream_schema: db_name.clone(),
                        upstream_table: view_on,
                        downstream_schema: db_name.clone(),
                        downstream_table: table_name,
                        seconds_since_seen: None,
                        seen_by: None,
                        column_mappings: Vec::new(),
                    });
                }
            }
        }
    }
    Ok(MongoDatabaseRead {
        tables,
        columns,
        edges,
        columns_unknown,
    })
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
        .map_err(|e| describe_mongo_error(&e))?;
    let mut docs = Vec::new();
    while let Some(d) = cursor
        .try_next()
        .await
        .map_err(|e| describe_mongo_error(&e))?
    {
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
    ) -> Result<Vec<Row>, EngineError> {
        run_mongo_check_query(self.client, self.default_db, sql)
            .await
            .map_err(EngineError::plain)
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
    let mut columns_unknown = HashSet::new();
    let mut is_complete = true;
    let mut attempted_databases = 0usize;
    let mut listed_databases = 0usize;
    let mut last_list_error: Option<String> = None;

    for db_name in &databases {
        if excluded.contains(&db_name.to_ascii_lowercase()) {
            continue;
        }
        if tables.len() >= work.max_tables {
            is_complete = false;
            break;
        }
        attempted_databases += 1;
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
            Ok(read) => {
                listed_databases += 1;
                tables.extend(read.tables);
                columns.extend(read.columns);
                view_edges.extend(read.edges);
                columns_unknown.extend(read.columns_unknown);
            }
            Err(err) => {
                is_complete = false;
                last_list_error = Some(err.clone());
                warnings.push(format!(
                    "The collections of {db_name} were left out: {}",
                    utf16_prefix(&err, 200)
                ));
            }
        }
    }

    if attempted_databases > 0 && listed_databases == 0 {
        let reason = last_list_error.unwrap_or_else(|| "no database could be listed".to_string());
        return Err(format!(
            "Could not list collections of any database: {reason}"
        ));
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
        is_view_lineage_complete: is_complete,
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
        spend: None,
        columns_unknown,
        is_table_list_partial: !is_complete,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mongodb::bson::{oid::ObjectId, spec::BinarySubtype, Binary};
    use std::io::Cursor;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    #[test]
    fn system_databases_and_cell_conversions_cover_all_bson_variants() {
        assert!(is_mongo_system_database("admin"));
        assert!(is_mongo_system_database(" LOCAL "));
        assert!(is_mongo_system_database("Config"));
        assert!(!is_mongo_system_database("orders"));

        assert_eq!(read_mongo_cell(&Bson::Null), Cell::Null);
        assert_eq!(read_mongo_cell(&Bson::Undefined), Cell::Null);
        assert_eq!(read_mongo_cell(&Bson::Boolean(true)), Cell::Bool(true));
        assert_eq!(read_mongo_cell(&Bson::Int32(42)), Cell::Int(42));
        assert_eq!(
            read_mongo_cell(&Bson::Int64(9_000_000_000)),
            Cell::Int(9_000_000_000)
        );
        assert_eq!(read_mongo_cell(&Bson::Double(3.5)), Cell::Float(3.5));
        assert_eq!(
            read_mongo_cell(&Bson::String("ok".to_string())),
            Cell::Text("ok".to_string())
        );
        let dt = ::mongodb::bson::DateTime::from_millis(1_700_000_000_000);
        assert!(matches!(
            read_mongo_cell(&Bson::DateTime(dt)),
            Cell::Time(_)
        ));
        let oid = ObjectId::new();
        assert_eq!(
            read_mongo_cell(&Bson::ObjectId(oid)),
            Cell::Text(oid.to_hex())
        );
        let uuid = uuid::Uuid::new_v4();
        let uuid_bin = Binary {
            subtype: BinarySubtype::Uuid,
            bytes: uuid.as_bytes().to_vec(),
        };
        assert_eq!(
            read_mongo_cell(&Bson::Binary(uuid_bin)),
            Cell::Text(uuid.to_string())
        );
        let raw_bin = Binary {
            subtype: BinarySubtype::Generic,
            bytes: vec![1, 2, 3],
        };
        assert_eq!(
            read_mongo_cell(&Bson::Binary(raw_bin)),
            Cell::Bytes(vec![1, 2, 3])
        );
        assert!(matches!(
            read_mongo_cell(&Bson::Array(vec![Bson::Int32(1)])),
            Cell::Text(_)
        ));
    }

    #[test]
    fn json_schema_fields_handle_array_bson_types_numeric_normalization_and_nullability(
    ) -> Result<(), &'static str> {
        let validator = doc! {
            "$jsonSchema": {
                "required": ["email", "age"],
                "properties": {
                    "": { "bsonType": "string" },
                    "email": { "bsonType": "string" },
                    "age": { "bsonType": ["int", "null"] },
                    "amount": { "bsonType": ["decimal", "double"] },
                    "note": { "type": ["string", "date"] },
                    "opaque": {}
                }
            }
        };
        let cols = read_mongo_schema_fields(Some(&validator)).ok_or("expected columns")?;
        assert_eq!(cols.len(), 5);
        assert_eq!(cols[0].name, "email");
        assert_eq!(cols[0].data_type, "string");
        assert!(!cols[0].is_nullable);
        assert_eq!(cols[0].position, 1);

        // Required field whose bsonType includes "null" is still nullable, and "int" normalizes to "number".
        assert_eq!(cols[1].name, "age");
        assert_eq!(cols[1].data_type, "number");
        assert!(cols[1].is_nullable);
        assert_eq!(cols[1].position, 2);

        // Multiple numeric BSON types collapse to a single "number".
        assert_eq!(cols[2].name, "amount");
        assert_eq!(cols[2].data_type, "number");
        assert!(cols[2].is_nullable);

        // Multiple distinct non-null types join alphabetically with "|".
        assert_eq!(cols[3].name, "note");
        assert_eq!(cols[3].data_type, "date|string");
        assert!(cols[3].is_nullable);

        assert_eq!(cols[4].name, "opaque");
        assert_eq!(cols[4].data_type, "mixed");

        assert!(read_mongo_schema_fields(Some(&doc! { "status": { "$in": ["a"] } })).is_none());
        assert!(read_mongo_schema_fields(None).is_none());
        Ok(())
    }

    #[test]
    fn sampled_fields_sort_id_first_normalize_types_and_mark_non_id_nullable() {
        let field_docs = vec![
            doc! { "_id": "ts", "types": ["timestamp"] },
            doc! { "_id": "raw", "types": ["binData"] },
            doc! { "_id": "optional", "types": ["bool", "missing"] },
            doc! { "_id": "only_null", "types": ["null"] },
            doc! { "_id": "mixed", "types": ["string", "date"] },
            doc! { "_id": "Amount", "types": ["decimal", "int"] },
            doc! { "_id": "_id", "types": ["objectId"] },
        ];
        let cols = read_mongo_sampled_fields(&field_docs);
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        // `_id` must come before uppercase `"Amount"`.
        assert_eq!(
            names,
            vec![
                "_id",
                "Amount",
                "mixed",
                "only_null",
                "optional",
                "raw",
                "ts"
            ]
        );
        assert_eq!(cols[0].data_type, "objectid");
        assert!(!cols[0].is_nullable);
        assert_eq!(cols[1].data_type, "number");
        assert!(cols[1].is_nullable);
        assert_eq!(cols[2].data_type, "date|string");
        assert!(cols[2].is_nullable);
        assert_eq!(cols[3].data_type, "null");
        assert!(cols[3].is_nullable);
        assert_eq!(cols[4].data_type, "bool");
        assert!(cols[4].is_nullable);
        assert_eq!(cols[5].data_type, "bindata");
        assert_eq!(cols[6].data_type, "timestamp");
    }

    #[test]
    fn probe_mongo_check_guard_allows_orphan_count_and_joins_while_forbidding_writes_and_admin() {
        let orphan_stmt = json!({
            "database": "shop",
            "collection": "orders",
            "isSegmented": false,
            "emptyValue": 0,
            "pipeline": [
                { "$match": { "customer_id": { "$ne": null } } },
                {
                    "$lookup": {
                        "from": "customers",
                        "localField": "customer_id",
                        "foreignField": "_id",
                        "as": "oneuptime_referenced"
                    }
                },
                { "$match": { "oneuptime_referenced": { "$size": 0 } } },
                { "$group": { "_id": null, "value": { "$sum": 1 }, "size": { "$sum": 1 } } },
                { "$project": { "_id": 0, "value": "$value" } }
            ]
        })
        .to_string();
        assert!(read_mongo_check_statement(&orphan_stmt).is_ok());

        let union_stmt = json!({
            "database": "shop",
            "collection": "orders",
            "pipeline": [
                { "$unionWith": "orders_archive" },
                { "$count": "value" }
            ]
        })
        .to_string();
        assert!(read_mongo_check_statement(&union_stmt).is_ok());

        for forbidden_stage in [
            json!({ "$out": "stolen" }),
            json!({ "$merge": "stolen" }),
            json!({ "$where": "this.a == 1" }),
            json!({ "$function": { "body": "function(){return 1}", "args": [], "lang": "js" } }),
            json!({ "$collStats": {} }),
            json!({ "$currentOp": {} }),
        ] {
            let stmt = json!({
                "database": "shop",
                "collection": "orders",
                "pipeline": [forbidden_stage]
            })
            .to_string();
            assert!(
                read_mongo_check_statement(&stmt).is_err(),
                "expected refusal for {stmt}"
            );
        }
    }

    async fn spawn_fake_probe_mongo() -> Option<(u16, tokio::task::JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
        let port = listener.local_addr().ok()?.port();
        let handle = tokio::spawn(async move {
            let mut next_id: i32 = 10;
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut hdr = [0u8; 16];
                    while sock.read_exact(&mut hdr).await.is_ok() {
                        let msg_len = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                        let req_id = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                        let op_code = i32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
                        if !(16..=8 * 1024 * 1024).contains(&msg_len) {
                            break;
                        }
                        let mut body = vec![0u8; msg_len - 16];
                        if sock.read_exact(&mut body).await.is_err() {
                            break;
                        }
                        let (is_op_query, cmd_doc) = if op_code == 2004 {
                            let Some(nul) = body.iter().skip(4).position(|&b| b == 0) else {
                                break;
                            };
                            let doc_start = 4 + nul + 1 + 8;
                            if doc_start >= body.len() {
                                break;
                            }
                            let Ok(d) = Document::from_reader(&mut Cursor::new(&body[doc_start..]))
                            else {
                                break;
                            };
                            (true, d)
                        } else if op_code == 2013 {
                            if body.len() < 6 || body[4] != 0 {
                                break;
                            }
                            let Ok(d) = Document::from_reader(&mut Cursor::new(&body[5..])) else {
                                break;
                            };
                            (false, d)
                        } else {
                            break;
                        };

                        let db_name = cmd_doc.get_str("$db").unwrap_or("admin").to_string();
                        let reply_doc = if cmd_doc.contains_key("hello")
                            || cmd_doc.contains_key("isMaster")
                            || cmd_doc.contains_key("ismaster")
                        {
                            doc! {
                                "ismaster": true,
                                "isWritablePrimary": true,
                                "maxBsonObjectSize": 16_777_216_i32,
                                "maxMessageSizeBytes": 48_000_000_i32,
                                "maxWriteBatchSize": 100_000_i32,
                                "minWireVersion": 0_i32,
                                "maxWireVersion": 21_i32,
                                "ok": 1.0
                            }
                        } else if cmd_doc.contains_key("ping")
                            || cmd_doc.contains_key("endSessions")
                        {
                            doc! { "ok": 1.0 }
                        } else if cmd_doc.contains_key("listDatabases") {
                            doc! {
                                "databases": [
                                    { "name": "shop" },
                                    { "name": "broken_db" }
                                ],
                                "ok": 1.0
                            }
                        } else if cmd_doc.contains_key("listCollections") {
                            if db_name == "broken_db" {
                                doc! { "ok": 0.0, "errmsg": "not authorized on broken_db", "code": 13_i32 }
                            } else {
                                doc! {
                                    "cursor": {
                                        "id": 0_i64,
                                        "ns": "shop.$cmd.listCollections",
                                        "firstBatch": [
                                            {
                                                "name": "orders",
                                                "type": "collection",
                                                "info": { "readOnly": false },
                                                "options": {
                                                    "validator": {
                                                        "$jsonSchema": {
                                                            "required": ["_id"],
                                                            "properties": {
                                                                "_id": { "bsonType": "objectId" },
                                                                "total": { "bsonType": "double" }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "name": "events",
                                                "type": "collection",
                                                "info": { "readOnly": false },
                                                "options": {}
                                            },
                                            {
                                                "name": "metrics_ts",
                                                "type": "timeseries",
                                                "info": { "readOnly": false },
                                                "options": { "timeseries": { "timeField": "ts", "metaField": "host" } }
                                            },
                                            {
                                                "name": "active_orders",
                                                "type": "view",
                                                "info": { "readOnly": true },
                                                "options": { "viewOn": "orders" }
                                            }
                                        ]
                                    },
                                    "ok": 1.0
                                }
                            }
                        } else if let Ok(coll) = cmd_doc.get_str("aggregate") {
                            let pipeline = cmd_doc.get_array("pipeline").ok();
                            let first_stage = pipeline
                                .and_then(|arr| arr.first())
                                .and_then(Bson::as_document);
                            if first_stage.is_some_and(|d| d.contains_key("$collStats")) {
                                doc! {
                                    "cursor": {
                                        "id": 0_i64,
                                        "ns": format!("{db_name}.{coll}"),
                                        "firstBatch": [
                                            {
                                                "storageStats": { "count": 10_i64, "size": 99999_i64, "totalSize": 1024_i64 },
                                                "latencyStats": { "writes": { "ops": 3_i64 } }
                                            },
                                            {
                                                "storageStats": { "count": 15_i64, "size": 88888_i64, "totalSize": 3072_i64 },
                                                "latencyStats": { "writes": { "ops": 4_i64 } }
                                            }
                                        ]
                                    },
                                    "ok": 1.0
                                }
                            } else if first_stage.is_some_and(|d| d.contains_key("$sort")) {
                                assert_ne!(
                                    coll, "metrics_ts",
                                    "probe must never sort a time-series collection"
                                );
                                let oid = ObjectId::new();
                                doc! {
                                    "cursor": {
                                        "id": 0_i64,
                                        "ns": format!("{db_name}.{coll}"),
                                        "firstBatch": [{
                                            "newest": [{ "_id": oid }],
                                            "fields": [
                                                { "_id": "_id", "types": ["objectId"] },
                                                { "_id": "kind", "types": ["string"] }
                                            ]
                                        }]
                                    },
                                    "ok": 1.0
                                }
                            } else {
                                doc! {
                                    "cursor": {
                                        "id": 0_i64,
                                        "ns": format!("{db_name}.{coll}"),
                                        "firstBatch": [{ "value": 3_i64 }]
                                    },
                                    "ok": 1.0
                                }
                            }
                        } else {
                            doc! { "ok": 1.0 }
                        };

                        let mut bson_bytes = Vec::new();
                        if reply_doc.to_writer(&mut bson_bytes).is_err() {
                            break;
                        }
                        next_id += 1;
                        let mut out = Vec::new();
                        if is_op_query {
                            let total = (16 + 20 + bson_bytes.len()) as i32;
                            out.extend_from_slice(&total.to_le_bytes());
                            out.extend_from_slice(&next_id.to_le_bytes());
                            out.extend_from_slice(&req_id.to_le_bytes());
                            out.extend_from_slice(&1_i32.to_le_bytes());
                            out.extend_from_slice(&0_i32.to_le_bytes());
                            out.extend_from_slice(&0_i64.to_le_bytes());
                            out.extend_from_slice(&0_i32.to_le_bytes());
                            out.extend_from_slice(&1_i32.to_le_bytes());
                            out.extend_from_slice(&bson_bytes);
                        } else {
                            let total = (16 + 4 + 1 + bson_bytes.len()) as i32;
                            out.extend_from_slice(&total.to_le_bytes());
                            out.extend_from_slice(&next_id.to_le_bytes());
                            out.extend_from_slice(&req_id.to_le_bytes());
                            out.extend_from_slice(&2013_i32.to_le_bytes());
                            out.extend_from_slice(&0_i32.to_le_bytes());
                            out.push(0_u8);
                            out.extend_from_slice(&bson_bytes);
                        }
                        if sock.write_all(&out).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Some((port, handle))
    }

    #[tokio::test]
    async fn probe_mongodb_collector_sums_shards_handles_timeseries_partial_db_failure_and_orphan_count_check(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (port, handle) = spawn_fake_probe_mongo()
            .await
            .ok_or("failed to start fake mongo")?;
        let policy = default_data_observability_ssrf_policy();

        let orphan_sql = json!({
            "database": "shop",
            "collection": "orders",
            "isSegmented": false,
            "emptyValue": 0,
            "pipeline": [
                { "$match": { "customer_id": { "$ne": null } } },
                { "$lookup": { "from": "customers", "localField": "customer_id", "foreignField": "_id", "as": "oneuptime_referenced" } },
                { "$match": { "oneuptime_referenced": { "$size": 0 } } },
                { "$group": { "_id": null, "value": { "$sum": 1 }, "size": { "$sum": 1 } } },
                { "$project": { "_id": 0, "value": "$value" } }
            ]
        })
        .to_string();

        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-mongo".to_string(),
            engine: Some("mongodb".to_string()),
            probe_connection_variable: "MONGO_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![PlannedDataCheck {
                check_id: "chk-orphan".to_string(),
                check_type: "Orphan Count".to_string(),
                is_segmented: false,
                sql: orphan_sql,
                params: Vec::new(),
                sample: None,
                limits: None,
            }],
            freshness_reads: Vec::new(),
            wait_when_busy: false,
            query_history_lookback_in_seconds: 3600,
            watched_tables: Vec::new(),
            skipped_tables: None,
        };

        // 1. Multi-DB collection where `broken_db` fails listing -> partial snapshot (`is_complete: false`).
        let snap = collect_mongodb(&format!("mongodb://127.0.0.1:{port}"), &work, &[], &policy)
            .await
            .map_err(|e| format!("collect_mongodb failed: {e}"))?;

        assert!(
            !snap.is_complete,
            "broken_db error must mark snapshot partial"
        );
        assert!(snap.warnings.iter().any(|w| w.contains("broken_db")));

        let orders = snap
            .tables
            .iter()
            .find(|t| t.name == "orders")
            .ok_or("orders missing")?;
        assert_eq!(orders.estimated_rows, Some(25));
        assert_eq!(orders.size_in_bytes, Some(4096));
        assert_eq!(orders.write_count, Some(7));
        assert_eq!(orders.columns_are_inferred, None);

        let events = snap
            .tables
            .iter()
            .find(|t| t.name == "events")
            .ok_or("events missing")?;
        assert_eq!(events.columns_are_inferred, Some(true));
        assert!(events
            .columns
            .as_ref()
            .is_some_and(|cols| cols.iter().any(|c| c.name == "kind")));

        let metrics_ts = snap
            .tables
            .iter()
            .find(|t| t.name == "metrics_ts")
            .ok_or("metrics_ts missing")?;
        assert_eq!(metrics_ts.size_in_bytes, Some(4096));
        let ts_cols = metrics_ts.columns.as_ref().ok_or("ts columns missing")?;
        assert!(ts_cols
            .iter()
            .any(|c| c.name == "ts" && c.data_type == "date"));
        assert!(ts_cols.iter().any(|c| c.name == "host"));

        let active_orders = snap
            .tables
            .iter()
            .find(|t| t.name == "active_orders")
            .ok_or("active_orders missing")?;
        assert_eq!(active_orders.columns, None);

        let checks = snap.check_results.as_ref().ok_or("check_results missing")?;
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].error, None);
        assert_eq!(checks[0].values[0].value, 3.0);

        let lineage = snap.lineage.as_ref().ok_or("lineage missing")?;
        assert_eq!(lineage.len(), 1);
        assert_eq!(lineage[0].upstream_table, "orders");
        assert_eq!(lineage[0].downstream_table, "active_orders");

        // 2. Single-DB collection targeting `broken_db` -> fails instead of returning 0 tables.
        let err = collect_mongodb(
            &format!("mongodb://127.0.0.1:{port}/broken_db"),
            &work,
            &[],
            &policy,
        )
        .await
        .err()
        .ok_or("expected error when no database can be listed")?;
        assert!(
            err.contains("Could not list collections of any database"),
            "{err}"
        );

        handle.abort();
        Ok(())
    }
}
