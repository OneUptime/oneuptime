//! dSYM upload (`POST /dsyms/v1/upload`), as Node's `DsymIngestService` takes it.
//!
//! The OneUptime CLI reads each binary's function symbols out of its dSYM and
//! sends `{ appName?, symbolFiles: [{ debugId, binaryName, architecture,
//! symbols }] }`, `symbols` the table `encodeAppleSymbols` writes (Node's
//! `Common/Utils/Telemetry/AppleSymbols.ts`). Each binary is kept by its UUID,
//! replacing what the project held for that UUID, as
//! `TelemetryDsymService.replaceSymbolFile` does, and found again by it
//! (`findSymbolTables`) when a crash's frames are named.
//!
//! Node also reads a dSYM's DWARF file, or a zip of `.dSYM` bundles, sent as
//! multipart file parts. This port does not read those yet, and says so.

use crate::auth::TelemetryKeyPolicy;
use crate::wire::UNEXPLAINED_SERVER_ERROR_MESSAGE;
use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt::Write as _;
use thiserror::Error;
use uuid::Uuid;

/// The first line of every symbol table.
pub const APPLE_SYMBOLS_HEADER: &str = "oneuptime-apple-symbols 1";
/// The most symbols a table holds.
pub const MAX_APPLE_SYMBOLS: usize = 2_000_000;
/// The most UTF-16 code units of a symbol's name that are kept.
pub const MAX_APPLE_SYMBOL_NAME_LENGTH: usize = 4096;
/// The most symbol files one request may send.
pub const MAX_DSYM_FILES_PER_REQUEST: usize = 200;
/// Node's `ColumnLength.ShortText`: binary, architecture and app names are cut to it.
const SHORT_TEXT: usize = 100;
/// JavaScript's `Number.MAX_SAFE_INTEGER`: an offset past it ends a table.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
/// `parseInt` reads past 256 significant hex digits as `Infinity`.
const MAX_FINITE_HEX_DIGITS: usize = 256;

/// Node's `PINNED_KEY_DSYM_REFUSAL`.
pub const PINNED_KEY_DSYM_REFUSAL: &str = "This telemetry ingestion key is pinned to a single service, so it cannot upload dSYMs: a dSYM names the frames of every app in the project that ships its binary. Upload with an unpinned server ingestion key, your build's, not the key your app ships with.";
/// What an upload with no symbol files is told to send.
pub const NO_SYMBOL_FILES_MESSAGE: &str = "Send symbolFiles, as the OneUptime CLI reads them from your dSYMs, or the dSYMs themselves as multipart file parts.";
/// Why dSYM files sent as multipart parts are refused here, where Node reads them.
pub const DSYM_PARTS_NOT_READ_MESSAGE: &str = "This server does not read a dSYM's DWARF file or a zip of .dSYM bundles yet. Upload with the OneUptime CLI (oneuptime dsym upload), which sends the symbols it reads from your dSYMs.";
/// Node's `REQUEST_BODY_REFUSAL_MESSAGES.invalidJson`.
pub const INVALID_JSON_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// A binary's symbol table: its symbols' offsets from the start of the binary,
/// rising, their names, and where its text ends (`0` when unknown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolTable {
    /// Each symbol's offset, rising.
    pub offsets: Vec<u64>,
    /// Each symbol's name, beside its offset.
    pub names: Vec<String>,
    /// Where the binary's text ends; no frame at or past it is named.
    pub text_end_offset: u64,
}

/// The symbol a frame's offset falls in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolMatch {
    /// The symbol's name.
    pub name: String,
    /// How far into the symbol the offset is.
    pub symbol_offset: u64,
}

/// One binary's symbols as an upload is kept: Node's `StoredAppleSymbolFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAppleSymbolFile {
    /// The binary's UUID, upper-case and dashed.
    pub debug_id: String,
    /// The binary's architecture (`arm64`).
    pub architecture: String,
    /// The binary's name.
    pub binary_name: String,
    /// The table `encode_apple_symbols` writes.
    pub symbols: String,
    /// How many symbols the table holds.
    pub symbol_count: usize,
}

/// A binary's symbols as the project keeps them: Node's `TelemetryDsym` row.
#[derive(Clone, PartialEq, Eq)]
pub struct TelemetryDsym {
    /// The row's id.
    pub id: String,
    /// The project that uploaded it.
    pub project_id: String,
    /// The binary's UUID, upper-case and dashed.
    pub debug_id: String,
    /// The binary's name.
    pub binary_name: String,
    /// The binary's architecture.
    pub architecture: String,
    /// The app the upload named, if it named one.
    pub app_name: Option<String>,
    /// The symbol table, as `encode_apple_symbols` writes it.
    pub symbols: String,
    /// The table's size in bytes.
    pub size_in_bytes: usize,
    /// How many symbols the table holds.
    pub symbol_count: usize,
    /// When it was uploaded.
    pub created_at: DateTime<Utc>,
}

/// A table can run to megabytes: its size is printed, not its symbols.
impl std::fmt::Debug for TelemetryDsym {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryDsym")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("debug_id", &self.debug_id)
            .field("binary_name", &self.binary_name)
            .field("architecture", &self.architecture)
            .field("app_name", &self.app_name)
            .field("size_in_bytes", &self.size_in_bytes)
            .field("symbol_count", &self.symbol_count)
            .finish_non_exhaustive()
    }
}

/// The dSYMs each project uploaded, one per binary UUID.
#[derive(Default)]
pub struct DsymStore {
    rows: RwLock<HashMap<(String, String), TelemetryDsym>>,
}

impl std::fmt::Debug for DsymStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DsymStore")
            .field("dsyms", &self.rows.read().len())
            .finish()
    }
}

impl DsymStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps `file` as the project's only table for its UUID, as Node's
    /// `TelemetryDsymService.replaceSymbolFile` does.
    pub fn replace_symbol_file(
        &self,
        project_id: &str,
        file: &StoredAppleSymbolFile,
        app_name: Option<&str>,
    ) -> TelemetryDsym {
        // Node refuses a table past 64 MiB here: a body is held to 50 MiB and
        // a table is never written longer than it was sent, so none comes here.
        let row = TelemetryDsym {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            debug_id: file.debug_id.clone(),
            binary_name: js_slice(js_trim(&file.binary_name), SHORT_TEXT),
            architecture: js_slice(js_trim(&file.architecture), SHORT_TEXT),
            app_name: app_name.map(|name| js_slice(js_trim(name), SHORT_TEXT)),
            symbols: file.symbols.clone(),
            size_in_bytes: file.symbols.len(),
            symbol_count: count_stored_apple_symbols(&file.symbols),
            created_at: Utc::now(),
        };
        self.rows
            .write()
            .insert((project_id.to_string(), file.debug_id.clone()), row.clone());
        row
    }

    /// The project's table for a binary's UUID, written any way Node reads one.
    pub fn find(&self, project_id: &str, debug_id: &str) -> Option<TelemetryDsym> {
        let debug_id = normalize_apple_debug_id(debug_id)?;
        self.rows
            .read()
            .get(&(project_id.to_string(), debug_id))
            .cloned()
    }

    /// The tables the project holds for these UUIDs, keyed by UUID, as Node's
    /// `TelemetryDsymService.findSymbolTables` gives them to name a crash's frames.
    pub fn find_symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[&str],
    ) -> HashMap<String, AppleSymbolTable> {
        debug_ids
            .iter()
            .filter_map(|debug_id| self.find(project_id, debug_id))
            .filter_map(|row| Some((row.debug_id, decode_apple_symbols(&row.symbols)?)))
            .collect()
    }
}

/// Error returned by a [`DsymStoreBackend`] implementation.
#[derive(Debug, Error)]
pub enum DsymStoreError {
    /// Underlying database failure.
    #[error("dSYM database error: {0}")]
    Database(String),
}

impl From<sqlx::Error> for DsymStoreError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

/// Async persistence backend for Apple dSYM symbol tables (`TelemetryDsym`).
#[async_trait]
pub trait DsymStoreBackend: Send + Sync + std::fmt::Debug {
    /// Replaces any existing dSYM rows for `(project_id, file.debug_id)` with `file`.
    async fn replace_symbol_file(
        &self,
        project_id: &str,
        file: &StoredAppleSymbolFile,
        app_name: Option<&str>,
    ) -> Result<TelemetryDsym, DsymStoreError>;

    /// Looks up the latest dSYM row for `(project_id, debug_id)`.
    async fn find(
        &self,
        project_id: &str,
        debug_id: &str,
    ) -> Result<Option<TelemetryDsym>, DsymStoreError>;

    /// Loads decoded [`AppleSymbolTable`]s for a batch of binary UUIDs.
    async fn find_symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[&str],
    ) -> Result<HashMap<String, AppleSymbolTable>, DsymStoreError>;
}

#[async_trait]
impl DsymStoreBackend for DsymStore {
    async fn replace_symbol_file(
        &self,
        project_id: &str,
        file: &StoredAppleSymbolFile,
        app_name: Option<&str>,
    ) -> Result<TelemetryDsym, DsymStoreError> {
        Ok(DsymStore::replace_symbol_file(
            self, project_id, file, app_name,
        ))
    }

    async fn find(
        &self,
        project_id: &str,
        debug_id: &str,
    ) -> Result<Option<TelemetryDsym>, DsymStoreError> {
        Ok(DsymStore::find(self, project_id, debug_id))
    }

    async fn find_symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[&str],
    ) -> Result<HashMap<String, AppleSymbolTable>, DsymStoreError> {
        Ok(DsymStore::find_symbol_tables(self, project_id, debug_ids))
    }
}

/// Production PostgreSQL implementation of [`DsymStoreBackend`] reading and
/// writing `"TelemetryDsym"` (matching Node's `TelemetryDsymService`).
#[derive(Debug, Clone)]
pub struct PgDsymStore {
    pool: PgPool,
}

impl PgDsymStore {
    /// Creates a new PostgreSQL dSYM store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns a reference to the PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl DsymStoreBackend for PgDsymStore {
    async fn replace_symbol_file(
        &self,
        project_id: &str,
        file: &StoredAppleSymbolFile,
        app_name: Option<&str>,
    ) -> Result<TelemetryDsym, DsymStoreError> {
        let debug_id =
            normalize_apple_debug_id(&file.debug_id).unwrap_or_else(|| file.debug_id.clone());
        let binary_name = js_slice(js_trim(&file.binary_name), SHORT_TEXT);
        let architecture = js_slice(js_trim(&file.architecture), SHORT_TEXT);
        let app_name_trimmed = app_name
            .map(|name| js_slice(js_trim(name), SHORT_TEXT))
            .filter(|name| !name.is_empty());
        let size_in_bytes = file.symbols.len();
        let symbol_count = count_stored_apple_symbols(&file.symbols);
        let row_id = Uuid::new_v4();
        let now = Utc::now();

        let mut tx = self.pool.begin().await?;
        // Hard-delete replaced rows so CI re-runs converge on one row (matching Node).
        sqlx::query(
            r#"DELETE FROM "TelemetryDsym"
               WHERE "projectId" = $1::uuid AND "debugId" = $2"#,
        )
        .bind(project_id)
        .bind(&debug_id)
        .execute(&mut *tx)
        .await?;

        let size_i32 = i32::try_from(size_in_bytes).unwrap_or(i32::MAX);
        let count_i32 = i32::try_from(symbol_count).unwrap_or(i32::MAX);

        sqlx::query(
            r#"INSERT INTO "TelemetryDsym"
                 ("_id", "createdAt", "updatedAt", "version", "projectId", "debugId", "binaryName", "architecture", "appName", "symbols", "symbolCount", "sizeInBytes", "createdByActorType")
               VALUES ($1, $2, $2, 1, $3::uuid, $4, $5, $6, $7, $8, $9, $10, 'System')"#,
        )
        .bind(row_id)
        .bind(now)
        .bind(project_id)
        .bind(&debug_id)
        .bind(&binary_name)
        .bind(&architecture)
        .bind(&app_name_trimmed)
        .bind(&file.symbols)
        .bind(count_i32)
        .bind(size_i32)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(TelemetryDsym {
            id: row_id.to_string(),
            project_id: project_id.to_string(),
            debug_id,
            binary_name,
            architecture,
            app_name: app_name_trimmed,
            symbols: file.symbols.clone(),
            size_in_bytes,
            symbol_count,
            created_at: now,
        })
    }

    async fn find(
        &self,
        project_id: &str,
        debug_id: &str,
    ) -> Result<Option<TelemetryDsym>, DsymStoreError> {
        let Some(normalized) = normalize_apple_debug_id(debug_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id"::text AS id,
                      "projectId"::text AS project_id,
                      "debugId" AS debug_id,
                      "binaryName" AS binary_name,
                      "architecture" AS architecture,
                      "appName" AS app_name,
                      "symbols" AS symbols,
                      "symbolCount" AS symbol_count,
                      "sizeInBytes" AS size_in_bytes,
                      "createdAt" AS created_at
               FROM "TelemetryDsym"
               WHERE "projectId" = $1::uuid
                 AND "debugId" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&normalized)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let symbols: String = row.try_get("symbols")?;
        let size_in_bytes: Option<i32> = row.try_get("size_in_bytes")?;
        let symbol_count: Option<i32> = row.try_get("symbol_count")?;
        Ok(Some(TelemetryDsym {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            debug_id: row.try_get("debug_id")?,
            binary_name: row.try_get("binary_name")?,
            architecture: row.try_get("architecture")?,
            app_name: row.try_get("app_name")?,
            size_in_bytes: size_in_bytes
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(symbols.len()),
            symbol_count: symbol_count
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or_else(|| count_stored_apple_symbols(&symbols)),
            symbols,
            created_at: row.try_get("created_at")?,
        }))
    }

    async fn find_symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[&str],
    ) -> Result<HashMap<String, AppleSymbolTable>, DsymStoreError> {
        let mut normalized: Vec<String> = Vec::new();
        for id in debug_ids {
            if let Some(norm) = normalize_apple_debug_id(id) {
                if !normalized.contains(&norm) {
                    normalized.push(norm);
                }
            }
        }
        if normalized.is_empty() {
            return Ok(HashMap::new());
        }

        let limit = i64::try_from(normalized.len().saturating_mul(2)).unwrap_or(i64::MAX);
        let rows = sqlx::query(
            r#"SELECT "debugId" AS debug_id, "symbols" AS symbols
               FROM "TelemetryDsym"
               WHERE "projectId" = $1::uuid
                 AND "debugId" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&normalized)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut tables = HashMap::new();
        for row in rows {
            let raw_id: String = row.try_get("debug_id")?;
            let Some(debug_id) = normalize_apple_debug_id(&raw_id) else {
                continue;
            };
            if tables.contains_key(&debug_id) {
                continue;
            }
            let symbols: String = row.try_get("symbols")?;
            if let Some(table) = decode_apple_symbols(&symbols) {
                tables.insert(debug_id, table);
            }
        }
        Ok(tables)
    }
}

/// What a dSYM upload asked for, once its body is read.
#[derive(Debug)]
pub enum DsymUpload {
    /// A JSON body, or nothing that reads as one (`Value::Null`).
    Json(Value),
    /// Multipart file parts: dSYMs to read.
    Parts,
}

/// A refusal of the upload, answered as Node's `next(err)` answers: `{ error }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DsymRefusal {
    /// The answer's status.
    pub status: StatusCode,
    /// Why.
    pub message: String,
}

impl DsymRefusal {
    fn bad_data(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl IntoResponse for DsymRefusal {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

/// Reads the upload and keeps each binary it names, as Node's
/// `DsymIngestService.uploadDsyms` does, and gives the answer:
/// `{ appName, dsyms: [{ _id, debugId, architecture, binaryName, symbolCount }] }`.
pub fn upload_dsyms(
    store: &DsymStore,
    key: &TelemetryKeyPolicy,
    upload: &DsymUpload,
) -> Result<Value, DsymRefusal> {
    if key.pinned_service_name.is_some() {
        return Err(DsymRefusal {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: PINNED_KEY_DSYM_REFUSAL.to_string(),
        });
    }
    let body = match upload {
        DsymUpload::Json(body) => body,
        DsymUpload::Parts => {
            return Err(DsymRefusal {
                status: StatusCode::NOT_IMPLEMENTED,
                message: DSYM_PARTS_NOT_READ_MESSAGE.to_string(),
            })
        }
    };
    let app_name = js_slice(
        js_trim(body.get("appName").and_then(Value::as_str).unwrap_or("")),
        SHORT_TEXT,
    );
    let files = read_symbol_files_from_json(body).map_err(DsymRefusal::bad_data)?;
    let dsyms: Vec<Value> = files
        .iter()
        .map(|file| {
            let row = store.replace_symbol_file(
                &key.project_id,
                file,
                Some(app_name.as_str()).filter(|name| !name.is_empty()),
            );
            json!({
                "_id": row.id,
                "debugId": file.debug_id,
                "architecture": file.architecture,
                "binaryName": file.binary_name,
                "symbolCount": row.symbol_count,
            })
        })
        .collect();
    Ok(json!({ "appName": app_name, "dsyms": dsyms }))
}

/// Async variant of [`upload_dsyms`] persisting uploaded symbol files to any
/// [`DsymStoreBackend`] (such as [`PgDsymStore`]).
pub async fn upload_dsyms_async(
    store: &dyn DsymStoreBackend,
    key: &TelemetryKeyPolicy,
    upload: &DsymUpload,
) -> Result<Value, DsymRefusal> {
    if key.pinned_service_name.is_some() {
        return Err(DsymRefusal {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: PINNED_KEY_DSYM_REFUSAL.to_string(),
        });
    }
    let body = match upload {
        DsymUpload::Json(body) => body,
        DsymUpload::Parts => {
            return Err(DsymRefusal {
                status: StatusCode::NOT_IMPLEMENTED,
                message: DSYM_PARTS_NOT_READ_MESSAGE.to_string(),
            })
        }
    };
    let app_name = js_slice(
        js_trim(body.get("appName").and_then(Value::as_str).unwrap_or("")),
        SHORT_TEXT,
    );
    let files = read_symbol_files_from_json(body).map_err(DsymRefusal::bad_data)?;
    let mut dsyms = Vec::with_capacity(files.len());
    for file in &files {
        let row = store
            .replace_symbol_file(
                &key.project_id,
                file,
                Some(app_name.as_str()).filter(|name| !name.is_empty()),
            )
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %key.project_id,
                    debug_id = %file.debug_id,
                    error = %err,
                    "failed to store dSYM symbol file"
                );
                DsymRefusal {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: UNEXPLAINED_SERVER_ERROR_MESSAGE.to_string(),
                }
            })?;
        dsyms.push(json!({
            "_id": row.id,
            "debugId": file.debug_id,
            "architecture": file.architecture,
            "binaryName": file.binary_name,
            "symbolCount": row.symbol_count,
        }));
    }
    Ok(json!({ "appName": app_name, "dsyms": dsyms }))
}

/// One binary as an upload names it: Node's `AppleSymbolFile`.
struct SymbolFile {
    debug_id: String,
    binary_name: String,
    architecture: String,
    table: AppleSymbolTable,
}

/// Reads a body that is not multipart as Node's JSON reader does: a JSON
/// object or array when the Content-Type names JSON, else nothing.
pub fn read_json_upload(content_type: &str, body: &[u8]) -> Result<DsymUpload, DsymRefusal> {
    if !is_json_content_type(content_type) || body.is_empty() {
        return Ok(DsymUpload::Json(Value::Null));
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(json @ (Value::Object(_) | Value::Array(_))) => Ok(DsymUpload::Json(json)),
        _ => Err(DsymRefusal::bad_data(INVALID_JSON_MESSAGE)),
    }
}

/// Node's `isJsonContentType`: `application/json`, or `application/*+json`.
fn is_json_content_type(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media_type == "application/json"
        || (media_type.starts_with("application/") && media_type.ends_with("+json"))
}

/// The symbol files a JSON upload sends, read and checked as Node's
/// `DsymUploadReader` reads them, ready to be kept.
pub fn read_symbol_files_from_json(body: &Value) -> Result<Vec<StoredAppleSymbolFile>, String> {
    let symbol_files = match body.get("symbolFiles") {
        Some(Value::Array(files)) if !files.is_empty() => files,
        _ => return Err(NO_SYMBOL_FILES_MESSAGE.to_string()),
    };
    if symbol_files.len() > MAX_DSYM_FILES_PER_REQUEST {
        return Err(format!(
            "At most {MAX_DSYM_FILES_PER_REQUEST} symbol files can be uploaded in one request."
        ));
    }
    let mut files = Vec::with_capacity(symbol_files.len());
    for (index, raw) in symbol_files.iter().enumerate() {
        let text = |field: &str| raw.get(field).and_then(Value::as_str);
        let number = index + 1;
        let debug_id = text("debugId")
            .and_then(normalize_apple_debug_id)
            .ok_or_else(|| {
                format!("Symbol file {number} has no binary UUID: 32 hexadecimal digits, with or without dashes.")
            })?;
        let binary_name = js_trim(text("binaryName").unwrap_or(""));
        let architecture = js_trim(text("architecture").unwrap_or(""));
        if binary_name.is_empty() || architecture.is_empty() {
            return Err(format!(
                "Symbol file {number} needs its binaryName and architecture."
            ));
        }
        let table = text("symbols").and_then(decode_apple_symbols).ok_or_else(|| {
            format!("The symbols of {binary_name} ({debug_id}) are not a table the OneUptime CLI writes. Upload them again with the CLI, or upload the dSYM itself.")
        })?;
        files.push(SymbolFile {
            debug_id,
            binary_name: binary_name.to_string(),
            architecture: architecture.to_string(),
            table,
        });
    }
    Ok(normalize_symbol_files(files)?
        .into_iter()
        .map(|file| {
            let symbols = encode_apple_symbols(
                file.table.text_end_offset,
                file.table
                    .offsets
                    .iter()
                    .copied()
                    .zip(file.table.names.iter().map(String::as_str)),
            );
            StoredAppleSymbolFile {
                symbol_count: count_stored_apple_symbols(&symbols),
                debug_id: file.debug_id,
                architecture: file.architecture,
                binary_name: file.binary_name,
                symbols,
            }
        })
        .collect())
}

/// One file per UUID, the last given; a binary without symbols left out, and
/// refused when it is all there is: Node's `normalizeSymbolFiles`.
fn normalize_symbol_files(files: Vec<SymbolFile>) -> Result<Vec<SymbolFile>, String> {
    let mut kept: Vec<SymbolFile> = Vec::with_capacity(files.len());
    let mut without_symbols: Option<(String, String)> = None;
    for file in files {
        if file.table.offsets.is_empty() {
            without_symbols.get_or_insert((file.binary_name, file.debug_id));
            continue;
        }
        kept.retain(|other| other.debug_id != file.debug_id);
        kept.push(SymbolFile {
            binary_name: js_slice(&file.binary_name, SHORT_TEXT),
            architecture: js_slice(&file.architecture, SHORT_TEXT),
            ..file
        });
    }
    match without_symbols {
        Some((binary_name, debug_id)) if kept.is_empty() => Err(format!(
            "There are no function symbols in {binary_name} ({debug_id}): a binary stripped before its dSYM is made leaves none."
        )),
        _ => Ok(kept),
    }
}

/// A binary UUID as Node keeps it: 32 hex digits, upper-case, dashed 8-4-4-4-12;
/// dashes, braces and white space around them are read past. `None` when it is no UUID.
pub fn normalize_apple_debug_id(value: &str) -> Option<String> {
    let hex: String = value
        .chars()
        .filter(|&c| !matches!(c, '-' | '{' | '}') && !is_js_space(c))
        .collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_uppercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Writes a symbol table as Node's `encodeAppleSymbols` does: the header, where
/// the text ends, then each symbol by rising offset, as its distance from the
/// one before (hex) and its name. One symbol per offset, the first given.
pub fn encode_apple_symbols<'a>(
    text_end_offset: u64,
    symbols: impl IntoIterator<Item = (u64, &'a str)>,
) -> String {
    write_symbols(
        text_end_offset,
        symbols
            .into_iter()
            .filter(|(offset, name)| *offset <= MAX_SAFE_INTEGER && !name.is_empty())
            .collect(),
    )
}

/// `encode_apple_symbols` past the iterator it is given: one copy, whatever it reads.
fn write_symbols(text_end_offset: u64, mut sorted: Vec<(u64, &str)>) -> String {
    sorted.sort_by_key(|(offset, _)| *offset);
    let mut text = format!("{APPLE_SYMBOLS_HEADER}\n{text_end_offset:x}");
    let mut previous = 0;
    let mut count = 0;
    for (offset, name) in sorted {
        if count > 0 && offset == previous {
            continue;
        }
        if count >= MAX_APPLE_SYMBOLS {
            break;
        }
        let _ = write!(text, "\n{:x} {}", offset - previous, stored_name(name));
        previous = offset;
        count += 1;
    }
    text
}

/// A name on one line, cut to what is kept.
fn stored_name(name: &str) -> String {
    let mut one_line = String::with_capacity(name.len());
    let mut in_break = false;
    for c in name.chars() {
        let line_break = matches!(c, '\r' | '\n');
        if !line_break {
            one_line.push(c);
        } else if !in_break {
            one_line.push(' ');
        }
        in_break = line_break;
    }
    js_slice(&one_line, MAX_APPLE_SYMBOL_NAME_LENGTH)
}

/// How many symbols a stored table holds: Node's `countStoredAppleSymbols`.
pub fn count_stored_apple_symbols(text: &str) -> usize {
    if !text.starts_with(APPLE_SYMBOLS_HEADER) {
        return 0;
    }
    text.matches('\n').count().saturating_sub(1)
}

/// Reads a symbol table as Node's `decodeAppleSymbols` does: `None` when it is
/// not one; reading stops at the first line that is not a symbol.
pub fn decode_apple_symbols(text: &str) -> Option<AppleSymbolTable> {
    let mut lines = text.split('\n');
    if lines.next() != Some(APPLE_SYMBOLS_HEADER) {
        return None;
    }
    let (negative, text_end_offset) = parse_int_hex(lines.next()?)?;
    if negative && text_end_offset > 0 {
        return None;
    }
    let mut table = AppleSymbolTable {
        offsets: Vec::new(),
        names: Vec::new(),
        text_end_offset,
    };
    let mut offset: u64 = 0;
    for (index, line) in lines.enumerate() {
        let Some(space) = line.find(' ').filter(|&at| at > 0 && at + 1 < line.len()) else {
            if line.is_empty() {
                continue;
            }
            break;
        };
        let Some((negative, delta)) = parse_int_hex(&line[..space]) else {
            break;
        };
        if (negative && delta > 0) || (index > 0 && delta == 0) {
            break;
        }
        offset = offset.saturating_add(delta);
        if offset > MAX_SAFE_INTEGER {
            break;
        }
        table.offsets.push(offset);
        table.names.push(line[space + 1..].to_string());
        if table.offsets.len() >= MAX_APPLE_SYMBOLS {
            break;
        }
    }
    Some(table)
}

/// The symbol an offset into the binary falls in: Node's `lookupAppleSymbol`.
pub fn lookup_apple_symbol(table: &AppleSymbolTable, offset: u64) -> Option<AppleSymbolMatch> {
    if table.text_end_offset > 0 && offset >= table.text_end_offset {
        return None;
    }
    let index = table
        .offsets
        .partition_point(|&start| start <= offset)
        .checked_sub(1)?;
    Some(AppleSymbolMatch {
        name: table.names.get(index)?.clone(),
        symbol_offset: offset - table.offsets.get(index)?,
    })
}

/// What JavaScript's `parseInt(text, 16)` reads: white space, a sign, an
/// optional `0x`, then hex digits up to the first that is not one. `None`
/// where it reads `NaN` or `Infinity`; the sign beside the value, which
/// saturates past `u64::MAX`.
fn parse_int_hex(text: &str) -> Option<(bool, u64)> {
    let text = text.trim_start_matches(is_js_space);
    let (negative, text) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    let digits = text.bytes().take_while(u8::is_ascii_hexdigit).count();
    let significant = text[..digits].trim_start_matches('0').len();
    if digits == 0 || significant > MAX_FINITE_HEX_DIGITS {
        return None;
    }
    let value = text[..digits]
        .chars()
        .filter_map(|c| c.to_digit(16))
        .fold(0u64, |value, digit| {
            value.saturating_mul(16).saturating_add(u64::from(digit))
        });
    Some((negative, value))
}

/// JavaScript's white space and line terminators, which `trim`, `parseInt` and `\s` read past.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// JavaScript's `trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// JavaScript's `slice(0, units)`, which counts UTF-16 code units. Where it
/// would cut a character in two, the half it keeps is stored as U+FFFD, as
/// writing it as UTF-8 does.
fn js_slice(text: &str, units: usize) -> String {
    let mut sliced = String::with_capacity(text.len().min(units * 4));
    let mut taken = 0;
    for c in text.chars() {
        let width = c.len_utf16();
        if taken + width > units {
            if taken < units {
                sliced.push('\u{fffd}');
            }
            break;
        }
        taken += width;
        sliced.push(c);
    }
    sliced
}
