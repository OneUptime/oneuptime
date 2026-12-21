//! MongoDB collector over the official pure-Rust `mongodb` driver (Node's `MongoUri.ts`,
//! `MongoDbChecks.ts` check reader, and `MongoCatalog` in `TableHealthCollector.ts`, at
//! `9d77202ce4e`).
//!
//! Lists databases and collections, reads `$collStats` (with `estimated_document_count` fallback),
//! infers document fields from the 100 newest documents when no `$jsonSchema` validator is
//! declared, reads `ObjectId` creation timestamps for freshness, extracts view `viewOn` lineage,
//! and executes read-only aggregation check pipelines with forbidden-stage rejection.

use crate::data_observability::asset_facts::{
    asset_kind, data_table_key, DataAssetColumn, MAX_COLUMNS_PER_DATA_ASSET,
};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::check_rules::contains_forbidden_mongo_key;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_count_json, read_lineage_row, read_text_json, CatalogRead, CatalogSession, LineageRead,
    RawColumn, RawTable, APPLICATION_NAME, CONNECT_TIMEOUT, MAX_COLUMN_NAME_LENGTH,
    MAX_COLUMN_TYPE_LENGTH, MAX_IDENTIFIER_LENGTH, STATEMENT_TIMEOUT,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::lineage::VIEW_DEFINITION_SOURCE;
use crate::data_observability::table_health::{
    is_excluded, read_exclusions, CollectedLineageEdge, TableHealthCollectOptions,
    MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use mongodb::bson::{self, doc, Bson, Document};
use mongodb::options::{ClientOptions, ReadPreference, SelectionCriteria, ServerAddress};
use mongodb::{Client as MongoClient, Collection, Database};
use ou_database_agent::check_types::MAX_SEGMENTS_PER_CHECK;
use ou_database_agent::rows::{Cell, Row};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

const DEFAULT_PORT: u16 = 27017;
const MONGO_FIELD_SAMPLE_SIZE: i64 = 100;
const MONGO_COLLECTION_CONCURRENCY: usize = 4;

const SYSTEM_DATABASES: [&str; 3] = ["admin", "local", "config"];
const MONGO_NUMBER_TYPES: [&str; 6] = ["int", "long", "double", "decimal", "integer", "number"];
const MONGO_ABSENT_TYPES: [&str; 3] = ["null", "missing", "undefined"];

/// One host parsed from a MongoDB URI (`MongoUriHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoUriHost {
    pub host: String,
    pub port: Option<u16>,
}

/// Parsed MongoDB URI (`MongoUri`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoUri {
    pub hosts: Vec<MongoUriHost>,
    pub is_srv: bool,
    pub database: Option<String>,
}

/// Whether `name` is one of MongoDB's system databases (`isMongoSystemDatabase`).
pub fn is_mongo_system_database(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    SYSTEM_DATABASES.contains(&lower.as_str())
}

fn read_host_part(part: &str, is_srv: bool) -> Option<MongoUriHost> {
    let text = part.trim();
    if text.is_empty() {
        return None;
    }
    let (host, port_text) = if let Some(after_bracket) = text.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        let host = &after_bracket[..close];
        let after = &after_bracket[close + 1..];
        let port = after.strip_prefix(':');
        (host, port)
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
        host: host.to_lowercase(),
        port,
    })
}

/// Parses a `mongodb://` or `mongodb+srv://` URI without keeping credentials (`readMongoUri`).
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
        .filter_map(|part| read_host_part(part, is_srv))
        .collect();
    if hosts.is_empty() {
        return None;
    }
    let database = path_raw
        .map(|p| percent_decode_str(p).decode_utf8_lossy().trim().to_string())
        .filter(|db| !db.is_empty() && !is_mongo_system_database(db));

    Some(MongoUri {
        hosts,
        is_srv,
        database,
    })
}

/// Parsed MongoDB aggregation check statement (`MongoCheckStatement`).
#[derive(Debug, Clone)]
pub struct MongoCheckStatement {
    pub database: String,
    pub collection: String,
    pub pipeline: Vec<Value>,
    pub is_segmented: bool,
    pub empty_value: Option<f64>,
}

/// Parses and validates a planned MongoDB check statement (`readMongoCheckStatement`).
pub fn read_mongo_check_statement(sql: &str) -> Result<MongoCheckStatement, EngineError> {
    let parsed: Value =
        serde_json::from_str(sql).map_err(|_| EngineError::plain("Not a MongoDB check."))?;
    let Some(obj) = parsed.as_object() else {
        return Err(EngineError::plain("Not a MongoDB check."));
    };
    let Some(collection) = obj.get("collection").and_then(Value::as_str) else {
        return Err(EngineError::plain("Not a MongoDB check."));
    };
    let Some(pipeline_arr) = obj.get("pipeline").and_then(Value::as_array) else {
        return Err(EngineError::plain("Not a MongoDB check."));
    };
    if contains_forbidden_mongo_key(&Value::Array(pipeline_arr.clone()), 0) {
        return Err(EngineError::plain("Not a MongoDB check."));
    }
    let database = obj
        .get("database")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let is_segmented = obj.get("isSegmented").and_then(Value::as_bool) == Some(true);
    let empty_value = obj.get("emptyValue").and_then(Value::as_f64);
    Ok(MongoCheckStatement {
        database,
        collection: collection.to_string(),
        pipeline: pipeline_arr.clone(),
        is_segmented,
        empty_value,
    })
}

/// Collapses BSON/JSON Schema types into a sorted column type string (`readMongoFieldType`).
pub fn read_mongo_field_type(types: &[String]) -> String {
    let mut names = BTreeSet::new();
    for raw in types {
        let lower = raw.trim().to_lowercase();
        if !lower.is_empty() && !MONGO_ABSENT_TYPES.contains(&lower.as_str()) {
            let mapped = if MONGO_NUMBER_TYPES.contains(&lower.as_str()) {
                "number".to_string()
            } else {
                lower
            };
            names.insert(mapped);
        }
    }
    let joined = if names.is_empty() {
        "null".to_string()
    } else {
        names.into_iter().collect::<Vec<_>>().join("|")
    };
    clamp_utf16(&joined, MAX_COLUMN_TYPE_LENGTH).into_owned()
}

/// Extracts fields declared by a collection validator's `$jsonSchema` (`readMongoSchemaFields`).
pub fn read_mongo_schema_fields(validator: Option<&Value>) -> Option<Vec<DataAssetColumn>> {
    let schema = validator?.get("$jsonSchema")?.as_object()?;
    let properties = schema.get("properties")?.as_object()?;
    let required: HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut columns = Vec::new();
    for (idx, (name, def_val)) in properties
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .take(MAX_COLUMNS_PER_DATA_ASSET)
        .enumerate()
    {
        let def = def_val.as_object();
        let declared = def.and_then(|d| d.get("bsonType").or_else(|| d.get("type")));
        let types: Vec<String> = match declared {
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Some(Value::String(s)) => vec![s.clone()],
            _ => vec!["mixed".to_string()],
        };
        let allows_null = types.iter().any(|t| t == "null");
        columns.push(DataAssetColumn {
            name: clamp_utf16(name, MAX_COLUMN_NAME_LENGTH).into_owned(),
            data_type: read_mongo_field_type(&types),
            is_nullable: !required.contains(name.as_str()) || allows_null,
            position: (idx + 1) as u64,
        });
    }
    (!columns.is_empty()).then_some(columns)
}

/// Converts `$facet` sampled field documents into sorted [`DataAssetColumn`]s (`readMongoSampledFields`).
pub fn read_mongo_sampled_fields(docs: &[Document]) -> Vec<DataAssetColumn> {
    let mut fields: Vec<(String, Vec<String>)> = docs
        .iter()
        .filter_map(|doc| {
            let name = doc
                .get_str("_id")
                .ok()
                .map(|s| clamp_utf16(s, MAX_COLUMN_NAME_LENGTH).into_owned())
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
    fields.truncate(MAX_COLUMNS_PER_DATA_ASSET);

    fields
        .into_iter()
        .enumerate()
        .map(|(idx, (name, types))| DataAssetColumn {
            is_nullable: name != "_id",
            name,
            data_type: read_mongo_field_type(&types),
            position: (idx + 1) as u64,
        })
        .collect()
}

/// Extracts fields declared by a time-series collection's options (`readMongoTimeSeriesFields`).
pub fn read_mongo_time_series_fields(options: Option<&Value>) -> Option<Vec<DataAssetColumn>> {
    let ts = options?.get("timeseries")?;
    let time_field = read_text_json(ts.get("timeField"), MAX_COLUMN_NAME_LENGTH);
    if time_field.is_empty() {
        return None;
    }
    let meta_field = read_text_json(ts.get("metaField"), MAX_COLUMN_NAME_LENGTH);
    let mut cols = vec![DataAssetColumn {
        name: time_field,
        data_type: "date".to_string(),
        is_nullable: false,
        position: 1,
    }];
    if !meta_field.is_empty() {
        cols.push(DataAssetColumn {
            name: meta_field,
            data_type: "mixed".to_string(),
            is_nullable: true,
            position: 2,
        });
    }
    Some(cols)
}

/// Builds the `$sort`/`$limit`/`$facet` pipeline for sampling the newest 100 documents
/// (`buildMongoSamplePipeline`).
pub fn build_mongo_sample_pipeline() -> Vec<Document> {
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
                    { "$limit": MAX_COLUMNS_PER_DATA_ASSET as i64 },
                ],
            }
        },
    ]
}

/// Sums `$collStats` documents across shards (`readMongoCollectionStats`).
pub fn read_mongo_collection_stats(docs: &[Value]) -> (Option<u64>, Option<u64>, Option<u64>) {
    let add = |total: Option<u64>, val: Option<u64>| match val {
        None => total,
        Some(v) => Some(total.unwrap_or(0).saturating_add(v)),
    };
    let mut rows = None;
    let mut size = None;
    let mut writes = None;
    for doc in docs {
        let storage = doc.get("storageStats");
        let storage_size = read_count_json(storage.and_then(|s| s.get("storageSize")));
        rows = add(rows, read_count_json(storage.and_then(|s| s.get("count"))));
        let doc_size = read_count_json(storage.and_then(|s| s.get("totalSize"))).or_else(|| {
            storage_size.map(|ss| {
                ss.saturating_add(
                    read_count_json(storage.and_then(|s| s.get("totalIndexSize"))).unwrap_or(0),
                )
            })
        });
        size = add(size, doc_size);
        let write_ops = read_count_json(
            doc.get("latencyStats")
                .and_then(|l| l.get("writes"))
                .and_then(|w| w.get("ops")),
        );
        writes = add(writes, write_ops);
    }
    (rows, size, writes)
}

/// Converts a BSON value to [`ou_database_agent::rows::Cell`] (`readMongoCell`).
pub fn read_mongo_cell(value: &Bson) -> Cell {
    match value {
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
        Bson::Decimal128(d) => Cell::Decimal(d.to_string()),
        Bson::Binary(bin) => Cell::Bytes(bin.bytes.clone()),
        other => {
            let json = serde_json::to_string(other).unwrap_or_else(|_| other.to_string());
            Cell::Text(clamp_utf16(&json, MAX_IDENTIFIER_LENGTH).into_owned())
        }
    }
}

fn mongo_server_version_by_wire(wire: u32) -> Option<&'static str> {
    match wire {
        1 | 2 => Some("2.6"),
        3 => Some("3.0"),
        4 => Some("3.2"),
        5 => Some("3.4"),
        6 => Some("3.6"),
        7 => Some("4.0"),
        8 => Some("4.2"),
        9 => Some("4.4"),
        13 => Some("5.0"),
        17 => Some("6.0"),
        21 => Some("7.0"),
        25 => Some("8.0"),
        27 => Some("8.2"),
        29 => Some("9.0"),
        _ => None,
    }
}

/// Rewrites MongoDB driver wire-version errors into plain English (`describeMongoWireVersionError`).
/// Handles both the Node.js driver wording and the Rust `mongodb` driver wording.
pub fn describe_mongo_wire_version_error(message: &str) -> Option<String> {
    let lower = message.to_lowercase();
    let wire_idx = lower.find("wire version ")?;
    let after_wire = &message[wire_idx + "wire version ".len()..];
    let wire_digits: String = after_wire
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let wire: u32 = wire_digits.parse().ok()?;

    let host = message
        .split("Server at ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("")
        .trim_end_matches('.');
    let subject = if host.is_empty() {
        "This MongoDB server".to_string()
    } else {
        format!("MongoDB server at {host}")
    };

    let after_first = &after_wire[wire_digits.len()..];
    let mongo_ver = after_first
        .split("(MongoDB ")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if lower.contains("requires at least") || lower.contains("minimum wire version is") {
        let min_wire = after_first
            .split(|c: char| !c.is_ascii_digit())
            .find_map(|s| s.parse::<u32>().ok());
        let min_ver = mongo_ver
            .or_else(|| min_wire.and_then(mongo_server_version_by_wire))
            .unwrap_or("4.2");
        let runs = match mongo_server_version_by_wire(wire) {
            Some(ver) => format!("runs MongoDB {ver} (wire version {wire})"),
            None => format!("reports wire version {wire}"),
        };
        return Some(format!(
            "{subject} {runs}, which is not supported. OneUptime requires MongoDB {min_ver} or later."
        ));
    }
    if lower.contains("only supports up to") || lower.contains("requires at most") {
        let max_wire = after_first
            .split(|c: char| !c.is_ascii_digit())
            .find_map(|s| s.parse::<u32>().ok());
        let max_ver = mongo_ver
            .or_else(|| max_wire.and_then(mongo_server_version_by_wire))
            .unwrap_or("8.0");
        return Some(format!(
            "{subject} requires wire version {wire}, which is newer than OneUptime supports (up to MongoDB {max_ver})."
        ));
    }
    None
}

fn format_mongo_error(message: &str) -> EngineError {
    if let Some(friendly) = describe_mongo_wire_version_error(message) {
        EngineError::plain(friendly)
    } else {
        EngineError::plain(message.to_string())
    }
}

struct MongoCollectionInfo {
    name: String,
    kind_type: String,
    options: Value,
}

struct MongoCollectionRead {
    table: RawTable,
    columns: Option<Vec<DataAssetColumn>>,
    view_on: Option<String>,
}

/// MongoDB catalog session (`MongoCatalog`).
pub struct MongoCatalog {
    client: MongoClient,
    databases: Vec<String>,
    view_edges: Vec<CollectedLineageEdge>,
    is_complete: bool,
}

/// Builds single-host pinned `ClientOptions` candidates from `base` and `approved`:
/// - fails closed if `base.hosts` is empty, contains any Unix socket address, or names any host
///   without approved IP addresses in `approved`;
/// - rewrites every `ServerAddress::Tcp` to its guard-approved IP literal (preventing TOCTOU
///   DNS rebinding);
/// - enforces `direct_connection = Some(true)` (with `repl_set_name = None`) unless
///   `load_balanced == Some(true)` (which itself connects only to its single seed), preventing
///   attacker-controlled replica-set `hello`/`ismaster` responses from redirecting the driver to
///   internal addresses.
fn pin_mongo_client_options(
    base: &ClientOptions,
    approved: &ApprovedHosts,
) -> Result<Vec<ClientOptions>, EngineError> {
    if base.hosts.is_empty() {
        return Err(EngineError::plain(
            "MongoDB connection string has no hosts.",
        ));
    }
    let mut pinned = Vec::new();
    for addr in &base.hosts {
        match addr {
            ServerAddress::Tcp { host, port } => {
                let addrs = approved
                    .addresses_of(host)
                    .filter(|list| !list.is_empty())
                    .ok_or_else(|| {
                        EngineError::plain(format!("Database host {host} could not be reached."))
                    })?;
                for ip in addrs {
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
                    pinned.push(candidate);
                }
            }
            #[cfg(unix)]
            ServerAddress::Unix { .. } => {
                return Err(EngineError::plain(
                    "A database reached through a local socket cannot be connected from OneUptime's servers. Connect it through a probe.",
                ));
            }
            _ => {
                return Err(EngineError::plain(
                    "Unsupported MongoDB server address type.",
                ));
            }
        }
    }
    if pinned.is_empty() {
        return Err(EngineError::plain(
            "No approved MongoDB addresses to connect to.",
        ));
    }
    Ok(pinned)
}

impl MongoCatalog {
    pub async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, EngineError> {
        let parsed_uri = read_mongo_uri(connection_string)
            .ok_or_else(|| EngineError::plain("Not a valid MongoDB connection string."))?;
        // Fail closed before ClientOptions::parse (which performs SRV lookups for mongodb+srv://)
        // if any seed host in the URI lacks approved addresses.
        for seed in &parsed_uri.hosts {
            if approved
                .addresses_of(&seed.host)
                .is_none_or(<[std::net::IpAddr]>::is_empty)
            {
                return Err(EngineError::plain(format!(
                    "Database host {} could not be reached.",
                    seed.host
                )));
            }
        }

        let mut base_options = ClientOptions::parse(connection_string.trim())
            .await
            .map_err(|e| format_mongo_error(&e.to_string()))?;
        base_options.app_name = Some(APPLICATION_NAME.to_string());
        base_options.connect_timeout = Some(CONNECT_TIMEOUT);
        base_options.server_selection_timeout = Some(CONNECT_TIMEOUT);
        base_options.max_pool_size = Some(MONGO_COLLECTION_CONCURRENCY as u32);
        base_options.selection_criteria = Some(SelectionCriteria::ReadPreference(
            ReadPreference::SecondaryPreferred { options: None },
        ));
        base_options.retry_writes = Some(false);

        let candidates = pin_mongo_client_options(&base_options, approved)?;
        let named = parsed_uri.database;
        let mut last_error: Option<EngineError> = None;

        for candidate in candidates {
            let client = match MongoClient::with_options(candidate) {
                Ok(c) => c,
                Err(e) => {
                    last_error = Some(format_mongo_error(&e.to_string()));
                    continue;
                }
            };
            let connected = if let Some(ref db) = named {
                // Verify connectivity on open just like Node's `await client.connect()`.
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
                Ok(databases) => {
                    return Ok(Self {
                        client,
                        databases,
                        view_edges: Vec::new(),
                        is_complete: false,
                    });
                }
                Err(e) => {
                    last_error = Some(format_mongo_error(&e.to_string()));
                }
            }
        }

        Err(last_error.unwrap_or_else(|| EngineError::plain("No database address to connect to.")))
    }

    async fn list_collections(
        database: &Database,
    ) -> Result<Vec<MongoCollectionInfo>, EngineError> {
        let mut infos = Vec::new();
        match database.list_collections().await {
            Ok(mut cursor) => {
                while let Some(spec) = cursor
                    .try_next()
                    .await
                    .map_err(|e| format_mongo_error(&e.to_string()))?
                {
                    let name = clamp_utf16(&spec.name, MAX_IDENTIFIER_LENGTH).into_owned();
                    if name.is_empty() || name.starts_with("system.") {
                        continue;
                    }
                    let kind_type = format!("{:?}", spec.collection_type).to_lowercase();
                    let options =
                        serde_json::to_value(&spec.options).unwrap_or(Value::Object(Map::new()));
                    infos.push(MongoCollectionInfo {
                        name,
                        kind_type,
                        options,
                    });
                }
            }
            Err(_) => {
                let names = database
                    .list_collection_names()
                    .authorized_collections(true)
                    .await
                    .map_err(|e| format_mongo_error(&e.to_string()))?;
                for raw_name in names {
                    let name = clamp_utf16(&raw_name, MAX_IDENTIFIER_LENGTH).into_owned();
                    if name.is_empty() || name.starts_with("system.") {
                        continue;
                    }
                    infos.push(MongoCollectionInfo {
                        name,
                        kind_type: "collection".to_string(),
                        options: Value::Object(Map::new()),
                    });
                }
            }
        }
        infos.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(infos)
    }

    async fn read_stats(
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

    async fn read_sample(
        collection: &Collection<Document>,
    ) -> Option<(Option<DateTime<Utc>>, Vec<DataAssetColumn>)> {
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

    async fn read_collection(
        database: Database,
        info: MongoCollectionInfo,
        now: DateTime<Utc>,
    ) -> MongoCollectionRead {
        let db_name = database.name().to_string();
        let collection = database.collection::<Document>(&info.name);
        let mut table = RawTable {
            schema: db_name,
            name: info.name.clone(),
            kind: if info.kind_type == "view" {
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
            columns_are_inferred: false,
            is_change_time_from_data: false,
            columns_not_read: false,
            entity_set_name: None,
        };

        if info.kind_type == "view" {
            let view_on = read_text_json(info.options.get("viewOn"), MAX_IDENTIFIER_LENGTH);
            return MongoCollectionRead {
                table,
                columns: None,
                view_on: (!view_on.is_empty()).then_some(view_on),
            };
        }

        if info.kind_type == "timeseries" {
            let (_, size, _) = Self::read_stats(&collection, false).await;
            table.size_in_bytes = size;
            return MongoCollectionRead {
                table,
                columns: read_mongo_time_series_fields(Some(&info.options)),
                view_on: None,
            };
        }

        let ((rows, size, writes), sample) = tokio::join!(
            Self::read_stats(&collection, true),
            Self::read_sample(&collection),
        );
        let declared = read_mongo_schema_fields(info.options.get("validator"));
        let newest_at = sample.as_ref().and_then(|(dt, _)| *dt);
        table.estimated_rows = rows;
        table.size_in_bytes = size;
        table.write_count = writes;
        table.columns_are_inferred = declared.is_none();
        table.seconds_since_change = newest_at.map(|dt| {
            let diff = (now - dt).num_seconds();
            if diff > 0 {
                diff as u64
            } else {
                0
            }
        });
        let columns = declared.or_else(|| sample.map(|(_, cols)| cols));
        MongoCollectionRead {
            table,
            columns,
            view_on: None,
        }
    }
}

#[async_trait]
impl CatalogSession for MongoCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let excluded = read_exclusions(&options.exclusions);
        let mut warnings = Vec::new();
        let mut tables = Vec::new();
        let mut columns = Vec::new();
        let mut columns_unknown = HashSet::new();
        let now = Utc::now();
        let mut is_complete = true;
        self.view_edges.clear();

        let databases = self.databases.clone();
        for db_name in databases {
            if excluded.contains(&db_name.to_lowercase()) {
                continue;
            }
            if tables.len() >= options.max_tables {
                is_complete = false;
                break;
            }
            let database = self.client.database(&db_name);
            let infos = match Self::list_collections(&database).await {
                Ok(list) => list
                    .into_iter()
                    .filter(|info| !is_excluded(&db_name, &info.name, &excluded))
                    .collect::<Vec<_>>(),
                Err(err) => {
                    is_complete = false;
                    warnings.push(format!(
                        "The collections of {db_name} were left out: {}",
                        clamp_utf16(&err.message, 200)
                    ));
                    continue;
                }
            };

            let remaining = options.max_tables.saturating_sub(tables.len());
            let wanted: Vec<MongoCollectionInfo> = infos.into_iter().take(remaining).collect();
            let mut batch_iter = wanted.into_iter();
            loop {
                let batch: Vec<MongoCollectionInfo> = batch_iter
                    .by_ref()
                    .take(MONGO_COLLECTION_CONCURRENCY)
                    .collect();
                if batch.is_empty() {
                    break;
                }
                let futs = batch
                    .into_iter()
                    .map(|info| Self::read_collection(database.clone(), info, now));
                let reads = futures::future::join_all(futs).await;
                for read in reads {
                    let table_name = read.table.name.clone();
                    tables.push(read.table);
                    match read.columns {
                        None => {
                            columns_unknown.insert(data_table_key(&db_name, &table_name));
                        }
                        Some(cols) => {
                            for column in cols {
                                if columns.len() < options.max_columns {
                                    columns.push(RawColumn {
                                        schema: db_name.clone(),
                                        table: table_name.clone(),
                                        column,
                                    });
                                }
                            }
                        }
                    }
                    if let Some(view_on) = read.view_on {
                        let row = Row {
                            cells: vec![
                                ("upstream_schema".to_string(), Cell::Text(db_name.clone())),
                                ("upstream_table".to_string(), Cell::Text(view_on)),
                                ("downstream_schema".to_string(), Cell::Text(db_name.clone())),
                                ("downstream_table".to_string(), Cell::Text(table_name)),
                            ],
                        };
                        if let Some(edge) = read_lineage_row(&row, VIEW_DEFINITION_SOURCE) {
                            self.view_edges.push(edge);
                        }
                    }
                }
            }
        }

        self.is_complete = is_complete;
        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            seconds_since_stats_reset: None,
            columns_unknown,
            ..CatalogRead::default()
        })
    }

    async fn read_lineage(
        &mut self,
        _options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        Ok(LineageRead {
            edges: self
                .view_edges
                .iter()
                .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
                .cloned()
                .collect(),
            is_view_lineage_complete: self.is_complete,
            warnings: Vec::new(),
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        _params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let statement = read_mongo_check_statement(sql)?;
        let db_name = if !statement.database.is_empty() {
            statement.database.as_str()
        } else {
            self.databases.first().map(String::as_str).unwrap_or("test")
        };

        let mut pipeline = Vec::with_capacity(statement.pipeline.len() + 1);
        for stage in &statement.pipeline {
            let doc: Document = bson::serialize_to_document(stage)
                .map_err(|e| EngineError::plain(format!("Invalid MongoDB pipeline stage: {e}")))?;
            pipeline.push(doc);
        }
        pipeline.push(doc! { "$limit": MAX_SEGMENTS_PER_CHECK as i64 });

        let mut cursor = self
            .client
            .database(db_name)
            .collection::<Document>(&statement.collection)
            .aggregate(pipeline)
            .max_time(STATEMENT_TIMEOUT)
            .await
            .map_err(|e| format_mongo_error(&e.to_string()))?;

        let mut docs = Vec::new();
        while let Some(d) = cursor
            .try_next()
            .await
            .map_err(|e| format_mongo_error(&e.to_string()))?
        {
            docs.push(d);
        }

        if docs.is_empty() {
            if statement.is_segmented {
                return Ok(Vec::new());
            }
            let cell = statement.empty_value.map_or(Cell::Null, Cell::Float);
            return Ok(vec![Row {
                cells: vec![("value".to_string(), cell)],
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

    async fn close(self: Box<Self>) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.client.shutdown()).await;
    }
}

impl std::fmt::Debug for MongoCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MongoCatalog")
            .field("databases", &self.databases)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_mongo_uri_and_filters_system_databases() {
        let single =
            read_mongo_uri("mongodb://u:p@db1.example.com:27018,db2.example.com/shop?tls=true");
        assert!(single.is_some());
        if let Some(u) = single {
            assert!(!u.is_srv);
            assert_eq!(u.database.as_deref(), Some("shop"));
            assert_eq!(u.hosts.len(), 2);
            assert_eq!(u.hosts[0].port, Some(27018));
            assert_eq!(u.hosts[1].port, Some(27017));
        }

        let srv = read_mongo_uri("mongodb+srv://u:p@cluster0.example.mongodb.net/admin");
        assert!(srv.is_some());
        if let Some(u) = srv {
            assert!(u.is_srv);
            assert_eq!(u.database, None);
            assert_eq!(u.hosts[0].port, None);
        }
    }

    #[test]
    fn rejects_forbidden_mongo_pipeline_stages() {
        assert!(read_mongo_check_statement(
            r#"{"database":"shop","collection":"orders","pipeline":[{"$out":"evil"}]}"#
        )
        .is_err());
        assert!(read_mongo_check_statement(
            r#"{"database":"shop","collection":"orders","pipeline":[{"$match":{"$where":"1==1"}}]}"#
        )
        .is_err());
        assert!(read_mongo_check_statement(
            r#"{"database":"shop","collection":"orders","pipeline":[{"$count":"value"}],"emptyValue":0}"#
        )
        .is_ok());
        // Fail closed when a forbidden operator is buried beyond nesting depth 50.
        for op in ["$out", "$merge", "$function", "$accumulator", "$where"] {
            let mut nested = json!({ op: "evil" });
            for _ in 0..52 {
                nested = json!({ "a": nested });
            }
            let stmt = json!({
                "database": "shop",
                "collection": "orders",
                "pipeline": [{ "$match": nested }],
            })
            .to_string();
            assert!(
                read_mongo_check_statement(&stmt).is_err(),
                "52-level nested {op} must be refused by read_mongo_check_statement"
            );
        }
    }

    #[test]
    fn reads_mongo_schema_sampled_fields_stats_and_wire_errors() {
        let validator = json!({
            "$jsonSchema": {
                "required": ["_id", "amount"],
                "properties": {
                    "_id": { "bsonType": "objectId" },
                    "amount": { "bsonType": ["int", "double"] },
                    "note": { "bsonType": ["string", "null"] }
                }
            }
        });
        let cols = read_mongo_schema_fields(Some(&validator));
        assert!(cols.is_some());
        if let Some(cols) = cols {
            assert_eq!(cols.len(), 3);
            let amount = cols.iter().find(|c| c.name == "amount");
            assert_eq!(amount.map(|c| c.data_type.as_str()), Some("number"));
            assert_eq!(amount.map(|c| c.is_nullable), Some(false));
        }

        let (rows, size, writes) = read_mongo_collection_stats(&[
            json!({"storageStats": {"count": 100, "totalSize": 4096}, "latencyStats": {"writes": {"ops": 12}}}),
            json!({"storageStats": {"count": 50, "storageSize": 1000, "totalIndexSize": 500}, "latencyStats": {"writes": {"ops": 8}}}),
        ]);
        assert_eq!((rows, size, writes), (Some(150), Some(5596), Some(20)));

        let friendly = describe_mongo_wire_version_error(
            "Server at db.internal:27017 reports maximum wire version 6, but this version of the Node.js Driver requires at least 8 (MongoDB 4.2).",
        );
        assert_eq!(
            friendly.as_deref(),
            Some("MongoDB server at db.internal:27017 runs MongoDB 3.6 (wire version 6), which is not supported. OneUptime requires MongoDB 4.2 or later.")
        );
    }

    #[tokio::test]
    async fn mongo_pinning_fails_closed_rewrites_hosts_and_enforces_direct_connection() {
        let empty = ApprovedHosts::default();
        // Unapproved seed host fails closed before ClientOptions::parse or any socket connect.
        let err = MongoCatalog::open("mongodb://u:p@db.test.invalid:27017/shop", &empty)
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(
            err.as_deref(),
            Some("Database host db.test.invalid could not be reached.")
        );
        // Unapproved SRV host also fails closed immediately without DNS lookup.
        let srv_err = MongoCatalog::open("mongodb+srv://u:p@cluster.test.invalid/shop", &empty)
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(
            srv_err.as_deref(),
            Some("Database host cluster.test.invalid could not be reached.")
        );

        // Multi-host options with replicaSet are split into single-host pinned IP candidates
        // with direct_connection = Some(true) and repl_set_name = None.
        let mut base = ClientOptions::default();
        base.hosts = vec![
            ServerAddress::Tcp {
                host: "db1.example.com".to_string(),
                port: Some(27018),
            },
            ServerAddress::Tcp {
                host: "db2.example.com".to_string(),
                port: Some(27019),
            },
        ];
        base.repl_set_name = Some("rs0".to_string());

        // Missing approval for the second host fails closed.
        let mut partial = ApprovedHosts::default();
        partial.approve(
            "db1.example.com",
            vec![std::net::IpAddr::from([198, 51, 100, 1])],
        );
        assert!(pin_mongo_client_options(&base, &partial).is_err());

        // Both hosts approved: produces pinned IP-only candidates with direct_connection=true.
        let mut both = partial;
        both.approve(
            "db2.example.com",
            vec![std::net::IpAddr::from([198, 51, 100, 2])],
        );
        let pinned = pin_mongo_client_options(&base, &both);
        assert!(pinned.is_ok());
        if let Ok(candidates) = pinned {
            assert_eq!(candidates.len(), 2);
            assert_eq!(
                candidates[0].hosts,
                vec![ServerAddress::Tcp {
                    host: "198.51.100.1".to_string(),
                    port: Some(27018),
                }]
            );
            assert_eq!(candidates[0].direct_connection, Some(true));
            assert_eq!(candidates[0].repl_set_name, None);
            assert_eq!(
                candidates[1].hosts,
                vec![ServerAddress::Tcp {
                    host: "198.51.100.2".to_string(),
                    port: Some(27019),
                }]
            );
            assert_eq!(candidates[1].direct_connection, Some(true));
            assert_eq!(candidates[1].repl_set_name, None);
        }

        // Load-balanced options preserve load_balanced=true without conflicting direct_connection=true.
        let mut lb = ClientOptions::default();
        lb.hosts = vec![ServerAddress::Tcp {
            host: "db1.example.com".to_string(),
            port: Some(27017),
        }];
        lb.load_balanced = Some(true);
        let lb_pinned = pin_mongo_client_options(&lb, &both);
        assert!(lb_pinned.is_ok());
        if let Ok(candidates) = lb_pinned {
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].direct_connection, None);
            assert_eq!(candidates[0].load_balanced, Some(true));
        }

        // Unix socket ServerAddress is unconditionally refused.
        #[cfg(unix)]
        {
            let mut unix_opts = ClientOptions::default();
            unix_opts.hosts = vec![ServerAddress::Unix {
                path: std::path::PathBuf::from("/tmp/mongodb-27017.sock"),
            }];
            assert!(pin_mongo_client_options(&unix_opts, &both).is_err());
        }
    }
}
