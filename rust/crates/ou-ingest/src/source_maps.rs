//! Phase 3.4 (#13718): Source Map Upload (`POST /source-maps/v1/upload`),
//! `ou-blob` Storage with Legacy DB Blob Fallback, and Pure-Rust Zero-Unsafe
//! Source Map v3 VLQ Decoder & Binary-Search JS Stack-Trace Symbolicator
//! matching `@jridgewell/trace-mapping` output byte-for-byte.

use crate::auth::{
    authenticate_telemetry_token, bearer_as_sent, check_telemetry_token,
    ingestion_disabled_ok_response, read_token_or, stamp_key_use, TelemetryIngestSurface,
    TelemetryKeyStore,
};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{
    capture_request_id, decode_http_body, header_str, json_refusal, parse_multipart_form,
    sha256_hex, WireCodecError, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use ou_blob::{BlobError, BlobStore};
use ou_db_pg::Slug;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_runtime::app_metrics::telemetry_ingest::IngestRoute;
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

/// Maximum length for `serviceName` and `serviceVersion` (`ShortText`).
pub const MAX_SHORT_TEXT_LEN: usize = 100;
/// Maximum length for `bundlePath` (`LongText`).
pub const MAX_BUNDLE_PATH_LEN: usize = 500;
/// Default maximum size of a single source map file (50 MiB,
/// `SOURCE_MAP_MAX_FILE_SIZE_BYTES`).
pub const DEFAULT_MAX_SOURCE_MAP_FILE_BYTES: usize =
    ou_config::limits::SOURCE_MAP_FILE_SIZE_CEILING;
/// Default maximum source map files per upload request (50,
/// `SOURCE_MAP_MAX_FILES_PER_REQUEST`).
pub const DEFAULT_MAX_FILES_PER_REQUEST: usize =
    ou_config::limits::SOURCE_MAP_FILES_PER_REQUEST_CEILING;
/// Default maximum source maps stored per `(projectId, serviceId, serviceVersion)`
/// release (1000, `SOURCE_MAP_MAX_MAPS_PER_RELEASE`).
pub const DEFAULT_MAX_MAPS_PER_RELEASE: usize = 1000;
/// Context lines included before and after the resolved line.
pub const SNIPPET_CONTEXT_LINES: usize = 3;
/// Maximum line length included in a snippet before appending `…`.
pub const MAX_SNIPPET_LINE_LENGTH: usize = 512;
/// Maximum stack frames resolved in one call.
pub const MAX_FRAMES_TO_RESOLVE: usize = 500;

mod vlq_symbolicator;
pub use vlq_symbolicator::*;

// ============================================================================
// 2. Source Map `ou-blob` Storage & Upload Route (`POST /source-maps/v1/upload`)
// ============================================================================

/// Stored metadata record for an uploaded source map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSourceMapMeta {
    /// Owning project ID.
    pub project_id: String,
    /// Service ID.
    pub service_id: String,
    /// Service name.
    pub service_name: String,
    /// Release / service version.
    pub service_version: String,
    /// Minified bundle path (e.g. `main.abc123.js`).
    pub bundle_path: String,
    /// `ou-blob` object key where the raw map JSON is stored.
    pub blob_key: String,
    /// Size in bytes.
    pub size_bytes: usize,
    /// Optional legacy DB JSON string fallback (for pre-blob maps).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_db_content: Option<String>,
}

/// Computes canonical `ou-blob` storage key for a source map.
pub fn source_map_blob_key(
    project_id: &str,
    service_id: &str,
    service_version: &str,
    bundle_path: &str,
) -> String {
    let safe_ver = sha256_hex(service_version.as_bytes());
    let safe_bundle = sha256_hex(bundle_path.as_bytes());
    format!("source-maps/{project_id}/{service_id}/{safe_ver}/{safe_bundle}.map")
}

/// Computes an immutable content-addressed `ou-blob` key for a source map (`#14396`).
pub fn source_map_content_blob_key(
    project_id: &str,
    service_id: &str,
    content_hash: &str,
) -> String {
    format!("source-maps/{project_id}/{service_id}/content/{content_hash}.map")
}

/// Brotli compression quality matching Node's `SOURCE_MAP_BROTLI_QUALITY`.
pub const SOURCE_MAP_BROTLI_QUALITY: u32 = 5;

/// Compresses source map JSON with Brotli quality 5 (matching Node's `SourceMapStorage.compress`).
pub fn compress_source_map_brotli(content: &str) -> Result<Vec<u8>, std::io::Error> {
    let mut out = Vec::with_capacity(content.len() / 4);
    let mut writer = brotli::CompressorWriter::new(
        &mut out,
        4096,
        SOURCE_MAP_BROTLI_QUALITY,
        22, // default Brotli window bits (lgwin)
    );
    writer.write_all(content.as_bytes())?;
    writer.flush()?;
    drop(writer);
    Ok(out)
}

/// Inflates Brotli-compressed source map JSON, enforcing the exact stored byte length
/// (matching Node's `SourceMapStorage.inflate`).
pub fn inflate_source_map_brotli(
    compressed: &[u8],
    expected_size_bytes: usize,
) -> Result<String, std::io::Error> {
    let limit = expected_size_bytes.saturating_add(1) as u64;
    let mut decoder = brotli::Decompressor::new(compressed, 4096).take(limit);
    let mut out = Vec::with_capacity(expected_size_bytes.min(1024 * 1024));
    decoder.read_to_end(&mut out)?;
    if out.len() != expected_size_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "stored source map inflated to {} bytes, not the {} bytes it was stored with",
                out.len(),
                expected_size_bytes
            ),
        ));
    }
    String::from_utf8(out).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// Error returned by a [`SourceMapsStore`] backend.
#[derive(Debug, Error)]
pub enum SourceMapStoreError {
    /// Underlying PostgreSQL failure.
    #[error("source map database error: {0}")]
    Database(String),
    /// Underlying `ou-blob` object store failure.
    #[error("source map blob error: {0}")]
    Blob(#[from] BlobError),
    /// Compression or decompression failure.
    #[error("source map compression error: {0}")]
    Compression(String),
}

impl From<sqlx::Error> for SourceMapStoreError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

/// A persisted source map record returned by [`SourceMapsStore::replace_source_map`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSourceMapRecord {
    /// Persisted row ID (`TelemetrySourceMap._id`, or empty string for in-memory fallback).
    pub id: String,
    /// Stored metadata record.
    pub meta: StoredSourceMapMeta,
}

/// Inputs for storing or replacing a single uploaded source map bundle.
#[derive(Debug, Clone, Copy)]
pub struct ReplaceSourceMapInput<'a> {
    /// Owning project ID.
    pub project_id: &'a str,
    /// Owning service ID.
    pub service_id: &'a str,
    /// Human-readable service name.
    pub service_name: &'a str,
    /// Release version string.
    pub service_version: &'a str,
    /// Normalized bundle path.
    pub bundle_path: &'a str,
    /// Raw JSON source map content.
    pub content: &'a str,
    /// Target `ou-blob` key for the uploaded source map.
    pub blob_key: &'a str,
}

/// Pluggable persistence backend for source maps and service resolution.
#[async_trait]
pub trait SourceMapsStore: Send + Sync + std::fmt::Debug {
    /// Resolves an existing service ID for `(project_id, service_name)` or creates one.
    async fn resolve_or_create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<String, SourceMapStoreError>;

    /// Lists bundle paths currently stored for `(project_id, service_id, service_version)`.
    async fn list_release_bundle_paths(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<String>, SourceMapStoreError>;

    /// Stores a source map, replacing any previous upload for the same `(project, service, version, bundle)`.
    async fn replace_source_map(
        &self,
        input: &ReplaceSourceMapInput<'_>,
    ) -> Result<StoredSourceMapRecord, SourceMapStoreError>;

    /// Loads all source map bundles for `(project_id, service_id, service_version)` from `ou-blob`,
    /// falling back to `TelemetrySourceMapContent` (Brotli) or legacy DB content when no blob object exists.
    async fn load_release_bundles(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError>;

    /// Inserts a legacy DB-only metadata entry (used in unit tests to verify fallback).
    fn insert_legacy_map(&self, _meta: StoredSourceMapMeta) {}
}

type ReleaseKey = (String, String, String);
type ReleaseMapStore = HashMap<ReleaseKey, Vec<StoredSourceMapMeta>>;

/// In-memory [`SourceMapsStore`] for unit tests and local single-node dev.
#[derive(Debug)]
pub struct InMemorySourceMapsStore {
    blob_store: BlobStore,
    services: RwLock<HashMap<(String, String), String>>,
    releases: RwLock<ReleaseMapStore>,
}

impl InMemorySourceMapsStore {
    /// Creates an empty in-memory store writing payloads into `blob_store`.
    pub fn new(blob_store: BlobStore) -> Self {
        Self {
            blob_store,
            services: RwLock::new(HashMap::new()),
            releases: RwLock::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl SourceMapsStore for InMemorySourceMapsStore {
    async fn resolve_or_create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<String, SourceMapStoreError> {
        let key = (project_id.to_string(), service_name.to_ascii_lowercase());
        let mut guard = self.services.write();
        Ok(guard
            .entry(key)
            .or_insert_with(|| Uuid::new_v4().to_string())
            .clone())
    }

    async fn list_release_bundle_paths(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<String>, SourceMapStoreError> {
        let key = (
            project_id.to_string(),
            service_id.to_string(),
            service_version.to_string(),
        );
        Ok(self
            .releases
            .read()
            .get(&key)
            .map(|list| list.iter().map(|m| m.bundle_path.clone()).collect())
            .unwrap_or_default())
    }

    async fn replace_source_map(
        &self,
        input: &ReplaceSourceMapInput<'_>,
    ) -> Result<StoredSourceMapRecord, SourceMapStoreError> {
        let ReplaceSourceMapInput {
            project_id,
            service_id,
            service_name,
            service_version,
            bundle_path,
            content,
            blob_key,
        } = *input;
        let size_bytes = content.len();
        self.blob_store
            .put(blob_key, Bytes::from(content.as_bytes().to_vec()))
            .await?;
        let meta = StoredSourceMapMeta {
            project_id: project_id.to_string(),
            service_id: service_id.to_string(),
            service_name: service_name.to_string(),
            service_version: service_version.to_string(),
            bundle_path: bundle_path.to_string(),
            blob_key: blob_key.to_string(),
            size_bytes,
            legacy_db_content: None,
        };
        let key = (
            project_id.to_string(),
            service_id.to_string(),
            service_version.to_string(),
        );
        {
            let mut releases = self.releases.write();
            let list = releases.entry(key).or_default();
            list.retain(|existing| existing.bundle_path != bundle_path);
            list.push(meta.clone());
        }
        // In-memory store keeps no DB row, so `_id` is empty (matching Node for an unsaved row).
        Ok(StoredSourceMapRecord {
            id: String::new(),
            meta,
        })
    }

    async fn load_release_bundles(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError> {
        let metas = self
            .releases
            .read()
            .get(&(
                project_id.to_string(),
                service_id.to_string(),
                service_version.to_string(),
            ))
            .cloned()
            .unwrap_or_default();

        let mut bundles = Vec::with_capacity(metas.len());
        for meta in metas {
            let content = match self.blob_store.get(&meta.blob_key).await {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(BlobError::NotFound(_)) => {
                    if let Some(legacy) = meta.legacy_db_content {
                        legacy
                    } else {
                        continue;
                    }
                }
                Err(err) => return Err(SourceMapStoreError::Blob(err)),
            };
            bundles.push(SourceMapBundle {
                bundle_path: meta.bundle_path,
                content,
            });
        }
        Ok(bundles)
    }

    fn insert_legacy_map(&self, meta: StoredSourceMapMeta) {
        let key = (
            meta.project_id.clone(),
            meta.service_id.clone(),
            meta.service_version.clone(),
        );
        self.releases.write().entry(key).or_default().push(meta);
    }
}

/// Production PostgreSQL + `ou-blob` implementation of [`SourceMapsStore`].
///
/// Resolves or creates services in `"Service"`, persists release rows in
/// `"TelemetrySourceMap"` and deduplicated Brotli-compressed map JSON in
/// `"TelemetrySourceMapContent"` (matching Node's `TelemetrySourceMapService`
/// and `TelemetrySourceMapContentService`), and stores raw map payloads in
/// `ou-blob` for fast zero-decompression reads. On read, falls back transparently
/// from `ou-blob` to `"TelemetrySourceMapContent"` (Brotli) and legacy
/// `"TelemetrySourceMap"."content"`.
#[derive(Debug, Clone)]
pub struct PgSourceMapsStore {
    pool: PgPool,
    blob_store: BlobStore,
}

impl PgSourceMapsStore {
    /// Creates a new PostgreSQL + `ou-blob` source maps store.
    pub fn new(pool: PgPool, blob_store: BlobStore) -> Self {
        Self { pool, blob_store }
    }

    /// Returns a reference to the PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns a reference to the `ou-blob` store.
    pub fn blob_store(&self) -> &BlobStore {
        &self.blob_store
    }

    async fn find_service_id(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Service"
               WHERE "projectId" = $1::uuid
                 AND "deletedAt" IS NULL
                 AND (LOWER("name") = LOWER($2) OR LOWER("telemetryServiceName") = LOWER($2))
               ORDER BY "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(service_name)
        .fetch_optional(&self.pool)
        .await
    }

    async fn keep_content(
        &self,
        project_id: &str,
        service_id: &str,
        content_hash: &str,
        content: &str,
    ) -> Result<(), SourceMapStoreError> {
        let new_id = Uuid::new_v4();
        let updated: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "TelemetrySourceMapContent"
               SET "_id" = $4, "updatedAt" = now(), "version" = "version" + 1
               WHERE "projectId" = $1::uuid
                 AND "serviceId" = $2::uuid
                 AND "contentHash" = $3
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(content_hash)
        .bind(new_id)
        .fetch_optional(&self.pool)
        .await?;

        if updated.is_some() {
            return Ok(());
        }

        let compressed = compress_source_map_brotli(content)
            .map_err(|err| SourceMapStoreError::Compression(err.to_string()))?;
        let size_i32 = i32::try_from(content.len()).unwrap_or(i32::MAX);
        let insert_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMapContent"
                 ("_id", "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent", "version", "createdByActorType")
               VALUES ($4, $1::uuid, $2::uuid, $3, $5, $6, 1, 'System')
               ON CONFLICT ("projectId", "serviceId", "contentHash")
               DO UPDATE SET
                 "_id" = EXCLUDED."_id",
                 "updatedAt" = now(),
                 "version" = "TelemetrySourceMapContent"."version" + 1"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(content_hash)
        .bind(insert_id)
        .bind(size_i32)
        .bind(compressed)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    async fn forget_unnamed_hashes(
        &self,
        project_id: &str,
        service_id: &str,
        hashes: &[String],
    ) -> Result<u64, sqlx::Error> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        let _locked: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "TelemetrySourceMapContent"
               WHERE "projectId" = $1::uuid
                 AND "serviceId" = $2::uuid
                 AND "contentHash" = ANY($3)
               ORDER BY "_id"
               FOR UPDATE"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(hashes)
        .fetch_all(&mut *tx)
        .await?;

        let result = sqlx::query(
            r#"DELETE FROM "TelemetrySourceMapContent" "c"
               WHERE "c"."projectId" = $1::uuid
                 AND "c"."serviceId" = $2::uuid
                 AND "c"."contentHash" = ANY($3)
                 AND NOT EXISTS (
                   SELECT 1 FROM "TelemetrySourceMap" "m"
                   WHERE "m"."projectId" = "c"."projectId"
                     AND "m"."serviceId" = "c"."serviceId"
                     AND "m"."contentHash" = "c"."contentHash"
                 )"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(hashes)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(result.rows_affected())
    }
}

#[async_trait]
impl SourceMapsStore for PgSourceMapsStore {
    async fn resolve_or_create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<String, SourceMapStoreError> {
        if let Some(id) = self.find_service_id(project_id, service_name).await? {
            return Ok(id);
        }

        let new_id = Uuid::new_v4();
        let slug = Slug::get_slug(service_name, Some(MAX_SHORT_TEXT_LEN));
        let now = Utc::now();
        // Described by its name, as ingest's `telemetryServiceFromName` makes one.
        let insert_res = sqlx::query(
            r#"INSERT INTO "Service"
                 ("_id", "projectId", "name", "slug", "description", "telemetryServiceName", "lastSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $3, $3, $5, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(service_name)
        .bind(&slug)
        .bind(now)
        .execute(&self.pool)
        .await;

        match insert_res {
            Ok(_) => {
                let id = new_id.to_string();
                // Its feed says how it came, as `ServiceService` wrote it, and its project's
                // label and owner rules are applied (`onCreateSuccess`).
                write_discovered_line_in(&self.pool, "Service", &id).await;
                apply_rules_to_discovered_resource(&self.pool, "Service", project_id, &id).await;
                Ok(id)
            }
            Err(err) => {
                // Concurrent upload may have created the service simultaneously.
                if let Some(existing) = self.find_service_id(project_id, service_name).await? {
                    return Ok(existing);
                }
                Err(SourceMapStoreError::from(err))
            }
        }
    }

    async fn list_release_bundle_paths(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<String>, SourceMapStoreError> {
        let paths: Vec<String> = sqlx::query_scalar(
            r#"SELECT "bundlePath" FROM "TelemetrySourceMap"
               WHERE "projectId" = $1::uuid
                 AND "serviceId" = $2::uuid
                 AND "serviceVersion" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(service_version)
        .fetch_all(&self.pool)
        .await?;
        Ok(paths)
    }

    async fn replace_source_map(
        &self,
        input: &ReplaceSourceMapInput<'_>,
    ) -> Result<StoredSourceMapRecord, SourceMapStoreError> {
        let ReplaceSourceMapInput {
            project_id,
            service_id,
            service_name,
            service_version,
            bundle_path,
            content,
            blob_key: _blob_key,
        } = *input;
        let size_bytes = content.len();
        let content_hash = sha256_hex(content.as_bytes());
        let content_blob_key = source_map_content_blob_key(project_id, service_id, &content_hash);

        // Collect content hashes of replaced rows so orphaned content rows can be freed after save.
        let replaced_hashes: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "contentHash" FROM "TelemetrySourceMap"
               WHERE "projectId" = $1::uuid
                 AND "serviceId" = $2::uuid
                 AND "serviceVersion" = $3
                 AND "bundlePath" = $4
                 AND "contentHash" IS NOT NULL"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(service_version)
        .bind(bundle_path)
        .fetch_all(&self.pool)
        .await?;

        // Hard-delete replaced rows (matching Node's `replaceSourceMap`).
        sqlx::query(
            r#"DELETE FROM "TelemetrySourceMap"
               WHERE "projectId" = $1::uuid
                 AND "serviceId" = $2::uuid
                 AND "serviceVersion" = $3
                 AND "bundlePath" = $4"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(service_version)
        .bind(bundle_path)
        .execute(&self.pool)
        .await?;

        let row_id = Uuid::new_v4();
        let size_i32 = i32::try_from(size_bytes).unwrap_or(i32::MAX);

        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMap"
                 ("_id", "projectId", "serviceId", "serviceVersion", "bundlePath", "sizeInBytes", "contentHash", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3::uuid, $4, $5, $6, $7, 1, 'System')"#,
        )
        .bind(row_id)
        .bind(project_id)
        .bind(service_id)
        .bind(service_version)
        .bind(bundle_path)
        .bind(size_i32)
        .bind(&content_hash)
        .execute(&self.pool)
        .await?;

        // PostgreSQL `TelemetrySourceMapContent` is the canonical, cross-replica
        // source of truth (`#14396`).
        if let Err(err) = self
            .keep_content(project_id, service_id, &content_hash, content)
            .await
        {
            // Roll back the map row if its deduplicated content could not be stored.
            if let Err(rb_err) = sqlx::query(
                r#"DELETE FROM "TelemetrySourceMap" WHERE "_id" = $1 AND "projectId" = $2::uuid"#,
            )
            .bind(row_id)
            .bind(project_id)
            .execute(&self.pool)
            .await
            {
                tracing::error!(
                    project_id,
                    service_id,
                    %row_id,
                    error = %rb_err,
                    "failed to roll back TelemetrySourceMap row after content write error"
                );
            }
            return Err(err);
        }

        // Best-effort immutable content-addressed blob cache; never blocks uploads
        // when the local container temp directory is read-only or ephemeral (`#14396`).
        if let Err(err) = self
            .blob_store
            .put(&content_blob_key, Bytes::from(content.as_bytes().to_vec()))
            .await
        {
            tracing::debug!(
                project_id,
                service_id,
                content_blob_key,
                error = %err,
                "best-effort source map blob cache write failed; PostgreSQL TelemetrySourceMapContent remains authoritative"
            );
        }

        // Best-effort cleanup of replaced content hashes no longer referenced by any map row.
        let orphan_candidates: Vec<String> = replaced_hashes
            .into_iter()
            .filter(|h| h != &content_hash)
            .collect();
        if !orphan_candidates.is_empty() {
            if let Err(err) = self
                .forget_unnamed_hashes(project_id, service_id, &orphan_candidates)
                .await
            {
                tracing::warn!(
                    project_id,
                    service_id,
                    error = %err,
                    "failed to purge replaced source map content rows; daily retention sweep will collect them"
                );
            }
            for orphan_hash in &orphan_candidates {
                let orphan_key = source_map_content_blob_key(project_id, service_id, orphan_hash);
                if let Err(err) = self.blob_store.delete(&orphan_key).await {
                    if !matches!(err, BlobError::NotFound(_)) {
                        tracing::debug!(
                            project_id,
                            service_id,
                            orphan_key,
                            error = %err,
                            "failed to remove orphaned source map blob cache entry"
                        );
                    }
                }
            }
        }

        Ok(StoredSourceMapRecord {
            id: row_id.to_string(),
            meta: StoredSourceMapMeta {
                project_id: project_id.to_string(),
                service_id: service_id.to_string(),
                service_name: service_name.to_string(),
                service_version: service_version.to_string(),
                bundle_path: bundle_path.to_string(),
                blob_key: content_blob_key,
                size_bytes,
                legacy_db_content: None,
            },
        })
    }

    async fn load_release_bundles(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError> {
        let rows = sqlx::query(
            r#"SELECT m."bundlePath" AS bundle_path,
                      m."contentHash" AS content_hash,
                      m."content" AS legacy_content,
                      c."compressedContent" AS compressed_content,
                      c."sizeInBytes" AS content_size
               FROM "TelemetrySourceMap" m
               LEFT JOIN "TelemetrySourceMapContent" c
                 ON c."projectId" = m."projectId"
                AND c."serviceId" = m."serviceId"
                AND c."contentHash" = m."contentHash"
                AND c."deletedAt" IS NULL
               WHERE m."projectId" = $1::uuid
                 AND m."serviceId" = $2::uuid
                 AND m."serviceVersion" = $3
                 AND m."deletedAt" IS NULL
               ORDER BY m."createdAt" DESC"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(service_version)
        .fetch_all(&self.pool)
        .await?;

        let mut seen = HashSet::new();
        let mut bundles = Vec::with_capacity(rows.len());

        for row in rows {
            let bundle_path: String = row.try_get("bundle_path")?;
            let norm = normalize_path(&bundle_path);
            if !seen.insert(norm) {
                continue;
            }
            let content_hash: Option<String> = row.try_get("content_hash")?;
            let compressed: Option<Vec<u8>> = row.try_get("compressed_content")?;
            let content_size: Option<i32> = row.try_get("content_size")?;
            let legacy: Option<String> = row.try_get("legacy_content")?;

            // 1. Prefer canonical PostgreSQL `TelemetrySourceMapContent` so a
            //    stale local temp blob on one replica never shadows a fresher
            //    upload persisted by another replica (`#14396`).
            let mut resolved: Option<String> = None;
            if let (Some(bytes), Some(sz)) = (compressed, content_size) {
                let expected = usize::try_from(sz).unwrap_or(0);
                match inflate_source_map_brotli(&bytes, expected) {
                    Ok(json) => resolved = Some(json),
                    Err(err) => {
                        tracing::warn!(
                            project_id,
                            service_id,
                            bundle_path,
                            error = %err,
                            "failed to inflate compressed source map content from PostgreSQL"
                        );
                    }
                }
            }

            // 2. Fallback to legacy inline column on `TelemetrySourceMap`.
            if resolved.is_none() {
                if let Some(legacy_json) = legacy {
                    resolved = Some(legacy_json);
                }
            }

            // 3. Fallback to content-addressed blob cache (verified against `contentHash`).
            if resolved.is_none() {
                if let Some(ref hash) = content_hash {
                    let content_key = source_map_content_blob_key(project_id, service_id, hash);
                    match self.blob_store.get(&content_key).await {
                        Ok(bytes) if sha256_hex(&bytes) == *hash => {
                            resolved = Some(String::from_utf8_lossy(&bytes).into_owned());
                        }
                        Ok(_) => {
                            tracing::warn!(
                                project_id,
                                service_id,
                                bundle_path,
                                content_key,
                                "content-addressed source map blob failed SHA-256 verification; ignoring"
                            );
                        }
                        Err(BlobError::NotFound(_)) => {}
                        Err(err) => return Err(SourceMapStoreError::Blob(err)),
                    }
                }
            }

            // 4. Final legacy unhashed blob fallback: ONLY accept if `contentHash`
            //    is absent or matches SHA-256 so stale local temp files are never served.
            if resolved.is_none() {
                let legacy_key =
                    source_map_blob_key(project_id, service_id, service_version, &bundle_path);
                match self.blob_store.get(&legacy_key).await {
                    Ok(bytes) => {
                        let matches_hash = content_hash
                            .as_deref()
                            .is_none_or(|expected| sha256_hex(&bytes) == expected);
                        if matches_hash {
                            resolved = Some(String::from_utf8_lossy(&bytes).into_owned());
                        } else {
                            tracing::warn!(
                                project_id,
                                service_id,
                                bundle_path,
                                legacy_key,
                                "ignoring stale legacy source map blob whose SHA-256 does not match PostgreSQL contentHash"
                            );
                        }
                    }
                    Err(BlobError::NotFound(_)) => {}
                    Err(err) => return Err(SourceMapStoreError::Blob(err)),
                }
            }

            if let Some(content) = resolved {
                bundles.push(SourceMapBundle {
                    bundle_path,
                    content,
                });
            }
        }
        Ok(bundles)
    }
}

/// State backing `POST /source-maps/v1/upload` and symbolication lookups.
#[derive(Debug, Clone)]
pub struct SourceMapState {
    /// Telemetry key store (Server keys only).
    pub key_store: Arc<dyn TelemetryKeyStore>,
    /// Blob storage backend (`ou-blob`).
    pub blob_store: BlobStore,
    /// Maximum single source map file bytes.
    pub max_file_size_bytes: usize,
    /// Maximum files per single upload request.
    pub max_files_per_request: usize,
    /// Maximum source maps retained per release.
    pub max_maps_per_release: usize,
    /// Whether `DISABLE_TELEMETRY_INGESTION` is active (answers `200 {}` before auth).
    pub ingestion_disabled: bool,
    /// Persistence store (`PgSourceMapsStore` in production, `InMemorySourceMapsStore` in tests).
    store: Arc<dyn SourceMapsStore>,
}

impl SourceMapState {
    /// Creates a new `SourceMapState` with an in-memory metadata store and default production limits.
    pub fn new(key_store: Arc<dyn TelemetryKeyStore>, blob_store: BlobStore) -> Self {
        let store = Arc::new(InMemorySourceMapsStore::new(blob_store.clone()));
        Self::with_store(key_store, blob_store, store)
    }

    /// Creates a production `SourceMapState` backed by PostgreSQL (`Service`, `TelemetrySourceMap`,
    /// `TelemetrySourceMapContent`) and `ou-blob`.
    pub fn postgres(
        key_store: Arc<dyn TelemetryKeyStore>,
        blob_store: BlobStore,
        pool: PgPool,
    ) -> Self {
        let store = Arc::new(PgSourceMapsStore::new(pool, blob_store.clone()));
        Self::with_store(key_store, blob_store, store)
    }

    /// Creates a `SourceMapState` with an explicit [`SourceMapsStore`] backend.
    pub fn with_store(
        key_store: Arc<dyn TelemetryKeyStore>,
        blob_store: BlobStore,
        store: Arc<dyn SourceMapsStore>,
    ) -> Self {
        Self {
            key_store,
            blob_store,
            max_file_size_bytes: DEFAULT_MAX_SOURCE_MAP_FILE_BYTES,
            max_files_per_request: DEFAULT_MAX_FILES_PER_REQUEST,
            max_maps_per_release: DEFAULT_MAX_MAPS_PER_RELEASE,
            ingestion_disabled: false,
            store,
        }
    }

    /// Configures whether `DISABLE_TELEMETRY_INGESTION` short-circuits uploads with `200 {}`.
    pub fn with_ingestion_disabled(mut self, disabled: bool) -> Self {
        self.ingestion_disabled = disabled;
        self
    }

    /// Holds uploads to `limits` (`SOURCE_MAP_MAX_FILES_PER_REQUEST`,
    /// `SOURCE_MAP_MAX_FILE_SIZE_BYTES`, `SOURCE_MAP_MAX_MAPS_PER_RELEASE`).
    pub fn with_limits(mut self, limits: ou_config::SourceMapLimits) -> Self {
        self.max_files_per_request = limits.max_files_per_request;
        self.max_file_size_bytes = limits.max_file_size_bytes;
        self.max_maps_per_release = limits.max_maps_per_release;
        self
    }

    /// Returns the configured source maps persistence store.
    pub fn store(&self) -> &Arc<dyn SourceMapsStore> {
        &self.store
    }

    /// Inserts a legacy DB-backed source map entry (without `ou-blob` object) to verify fallback.
    pub fn insert_legacy_map(&self, meta: StoredSourceMapMeta) {
        self.store.insert_legacy_map(meta);
    }

    /// Loads all `SourceMapBundle`s for a release from `ou-blob`, transparently falling back
    /// to PostgreSQL `TelemetrySourceMapContent` or `legacy_db_content` when no blob object exists.
    pub async fn load_release_bundles(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, BlobError> {
        self.store
            .load_release_bundles(project_id, service_id, service_version)
            .await
            .map_err(|err| match err {
                SourceMapStoreError::Blob(blob_err) => blob_err,
                other => BlobError::Storage(other.to_string()),
            })
    }

    /// Typed variant of [`Self::load_release_bundles`] preserving database and compression errors.
    pub async fn load_release_bundles_checked(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError> {
        self.store
            .load_release_bundles(project_id, service_id, service_version)
            .await
    }
}

/// Builds the Axum router mounting `POST /source-maps/v1/upload` under `["/telemetry", "/"]`.
pub fn router(state: SourceMapState) -> Router {
    let prefixed = Router::new()
        .route("/source-maps/v1/upload", post(upload_source_maps))
        .with_state(state.clone());

    Router::new()
        .nest("/telemetry", prefixed.clone())
        .merge(prefixed)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            key_before_body,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            source_map_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

/// An upload is counted in the telemetry ingestion metrics as Node counted it
/// (`ingestMetricsMiddleware("symbols", SourceMap)`).
fn source_map_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
    if method != Method::POST {
        return None;
    }
    route_ending(
        path,
        &[(
            "/source-maps/v1/upload",
            IngestRoute::new("symbols", TelemetryIngestSurface::SourceMap.as_slug()),
        )],
    )
}

/// A source map upload is read only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication.readUpload`): the key the upload route reads - one of
/// OneUptime's headers, else `Authorization: Bearer` - is checked before a byte of the upload is
/// read, and refused in the guard's own words. A key accepted goes on to the route, which reads
/// the upload and checks the key again, counting it against the key's requests a minute.
async fn key_before_body(
    State(state): State<SourceMapState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let path = path.strip_prefix("/telemetry").unwrap_or(path);
    let is_upload = path.trim_end_matches('/') == "/source-maps/v1/upload"
        && matches!(*request.method(), Method::POST | Method::PUT);
    if !is_upload || state.ingestion_disabled {
        return next.run(request).await;
    }
    let headers = request.headers();
    let token = read_token_or(headers, bearer_as_sent(headers));
    let checked = check_telemetry_token(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SourceMap,
    )
    .await;
    match checked {
        Ok(_) => next.run(request).await,
        Err(refusal) => refusal.into_response(),
    }
}

async fn upload_source_maps(
    State(state): State<SourceMapState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.ingestion_disabled {
        return ingestion_disabled_ok_response();
    }
    let token = read_token_or(&headers, bearer_as_sent(&headers));
    let policy = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SourceMap,
    )
    .await
    {
        Ok(p) => p,
        Err(refusal) => return refusal.into_response(),
    };

    let decoded = match decode_http_body(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)
    {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { max_bytes }) => {
            return json_refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Upload exceeds {max_bytes} bytes."),
            )
        }
        Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let ct = header_str(&headers, "content-type").unwrap_or("");
    let parsed = match parse_multipart_form(ct, &decoded, state.max_files_per_request) {
        Ok(mp) => mp,
        Err(WireCodecError::TooLarge { .. }) => {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "At most {} source maps can be uploaded in one request. Split the upload across requests — up to {} maps are kept per release.",
                    state.max_files_per_request, state.max_maps_per_release
                ),
            )
        }
        Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let service_name = parsed.field("serviceName").unwrap_or("").trim().to_string();
    let service_version = parsed
        .field("serviceVersion")
        .unwrap_or("")
        .trim()
        .to_string();
    if service_name.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "serviceName is required. Send the same value as the service.name OpenTelemetry resource attribute.",
        );
    }
    if service_version.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "serviceVersion is required. Send the same value as the service.version OpenTelemetry resource attribute.",
        );
    }
    // Lengths count UTF-16 units, as Node's `.length` does.
    if service_name.encode_utf16().count() > MAX_SHORT_TEXT_LEN {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("serviceName must be at most {MAX_SHORT_TEXT_LEN} characters."),
        );
    }
    if service_version.encode_utf16().count() > MAX_SHORT_TEXT_LEN {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("serviceVersion must be at most {MAX_SHORT_TEXT_LEN} characters."),
        );
    }

    if parsed.files.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "No source map files were uploaded. Attach at least one .map file as a multipart file part.",
        );
    }

    let explicit_bundle = parsed.field("bundlePath").unwrap_or("").trim().to_string();
    if !explicit_bundle.is_empty() && parsed.files.len() > 1 {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "bundlePath can only be used when uploading a single file. For multiple files, name each file after its bundle (for example main.a8f1b2.js.map).",
        );
    }

    // Validate every file before storing any (atomic release guarantee)
    let mut validated: Vec<(String, String)> = Vec::with_capacity(parsed.files.len());
    let max_megabytes = js_megabytes(state.max_file_size_bytes);

    for file in &parsed.files {
        let bundle_path = if !explicit_bundle.is_empty() {
            explicit_bundle.clone()
        } else {
            bundle_path_from_filename(&file.file_name)
        };
        if bundle_path.is_empty() {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                "Could not determine the bundle path for an uploaded file. Name the file after its bundle (for example main.a8f1b2.js.map) or pass a bundlePath field.",
            );
        }
        if bundle_path.encode_utf16().count() > MAX_BUNDLE_PATH_LEN {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("Bundle path must be at most {MAX_BUNDLE_PATH_LEN} characters."),
            );
        }
        if file.bytes.is_empty() {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("Uploaded file for bundle {bundle_path} is empty."),
            );
        }
        if file.bytes.len() > state.max_file_size_bytes {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "Source map for bundle {bundle_path} is too large. The maximum size is {max_megabytes} MB."
                ),
            );
        }
        let content = String::from_utf8_lossy(&file.bytes).into_owned();
        if content.len() > state.max_file_size_bytes {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "Source map for bundle {bundle_path} is too large after decoding. The maximum size is {max_megabytes} MB."
                ),
            );
        }
        if let Err(msg) = validate_source_map_content(&content) {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("File for bundle {bundle_path} is not a valid source map: {msg}"),
            );
        }
        validated.push((bundle_path, content));
    }
    // Node checks for a repeated bundle once every file is valid.
    let mut seen_paths = HashSet::new();
    if let Some((bundle_path, _)) = validated.iter().find(|(p, _)| !seen_paths.insert(p)) {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("Bundle {bundle_path} appears more than once in this request."),
        );
    }

    let service_id = match state
        .store
        .resolve_or_create_service(&policy.project_id, &service_name)
        .await
    {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(
                project_id = %policy.project_id,
                service_name = %service_name,
                error = %err,
                "source map upload failed to resolve or create service"
            );
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            );
        }
    };

    // Check per-release ceiling against existing stored bundle paths.
    let existing_paths = match state
        .store
        .list_release_bundle_paths(&policy.project_id, &service_id, &service_version)
        .await
    {
        Ok(paths) => paths,
        Err(err) => {
            tracing::warn!(
                project_id = %policy.project_id,
                service_id = %service_id,
                error = %err,
                "source map upload failed to read existing release bundle paths"
            );
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            );
        }
    };

    let existing_count = existing_paths.len();
    let mut combined: HashSet<String> = existing_paths.into_iter().collect();
    for (bp, _) in &validated {
        combined.insert(bp.clone());
    }
    if combined.len() > state.max_maps_per_release {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!(
                "This release already has {existing_count} source maps and this upload would take it past the limit of {} per release. Delete unused maps, use a new serviceVersion, or raise SOURCE_MAP_MAX_MAPS_PER_RELEASE.",
                state.max_maps_per_release
            ),
        );
    }

    let mut saved_records = Vec::with_capacity(validated.len());
    for (bundle_path, content) in validated {
        let blob_key = source_map_blob_key(
            &policy.project_id,
            &service_id,
            &service_version,
            &bundle_path,
        );
        match state
            .store
            .replace_source_map(&ReplaceSourceMapInput {
                project_id: &policy.project_id,
                service_id: &service_id,
                service_name: &service_name,
                service_version: &service_version,
                bundle_path: &bundle_path,
                content: &content,
                blob_key: &blob_key,
            })
            .await
        {
            Ok(rec) => saved_records.push(rec),
            Err(err) => {
                tracing::warn!(
                    project_id = %policy.project_id,
                    service_id = %service_id,
                    bundle_path = %bundle_path,
                    error = %err,
                    "source map upload failed to persist bundle"
                );
                return json_refusal(
                    StatusCode::SERVICE_UNAVAILABLE,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                );
            }
        }
    }

    let summary: Vec<Value> = saved_records
        .iter()
        .map(|rec| {
            json!({
                "_id": rec.id,
                "bundlePath": rec.meta.bundle_path,
                "serviceVersion": rec.meta.service_version,
                "sizeInBytes": rec.meta.size_bytes,
            })
        })
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "serviceId": service_id,
            "serviceName": service_name,
            "serviceVersion": service_version,
            "sourceMaps": summary,
        })),
    )
        .into_response()
}

/// Node's bundlePathFromFileName: the trimmed name without a `.map` ending
/// in any case.
fn bundle_path_from_filename(filename: &str) -> String {
    let trimmed = filename.trim();
    let stem_len = trimmed.len().saturating_sub(4);
    let has_map_ending = trimmed
        .get(stem_len..)
        .is_some_and(|ending| ending.eq_ignore_ascii_case(".map"));
    let stem = if has_map_ending {
        &trimmed[..stem_len]
    } else {
        trimmed
    };
    stem.to_string()
}

/// Bytes as megabytes, written as JavaScript writes the number (`50`,
/// `0.001953125`).
fn js_megabytes(bytes: usize) -> String {
    (bytes as f64 / 1_048_576.0).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{InMemoryTelemetryKeyStore, KeyType, TelemetryKeyPolicy};
    use axum::body::Body;
    use axum::http::{Method, Request};
    use ou_blob::BlobBackendConfig;
    use tower::ServiceExt;

    #[derive(Debug)]
    struct FailingSourceMapsStore {
        fail_stage: u8,
        existing_paths: Vec<String>,
    }

    #[async_trait]
    impl SourceMapsStore for FailingSourceMapsStore {
        async fn resolve_or_create_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<String, SourceMapStoreError> {
            if self.fail_stage == 1 {
                return Err(SourceMapStoreError::Database("svc err".to_string()));
            }
            Ok("svc-1".to_string())
        }
        async fn list_release_bundle_paths(
            &self,
            _project_id: &str,
            _service_id: &str,
            _service_version: &str,
        ) -> Result<Vec<String>, SourceMapStoreError> {
            if self.fail_stage == 2 {
                return Err(SourceMapStoreError::Database("list err".to_string()));
            }
            Ok(self.existing_paths.clone())
        }
        async fn replace_source_map(
            &self,
            _input: &ReplaceSourceMapInput<'_>,
        ) -> Result<StoredSourceMapRecord, SourceMapStoreError> {
            Err(SourceMapStoreError::Database("replace err".to_string()))
        }
        async fn load_release_bundles(
            &self,
            _project_id: &str,
            _service_id: &str,
            _service_version: &str,
        ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn source_maps_upload_store_errors_and_release_limit(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let keys = Arc::new(InMemoryTelemetryKeyStore::new());
        keys.upsert_key(TelemetryKeyPolicy {
            id: "k-sm".to_string(),
            project_id: "p-sm".to_string(),
            secret_key: "sm-secret".to_string(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: vec![],
            requests_per_minute_limit: None,
            vercel_webhook_secret: None,
        });

        let boundary = "----ou-test-sm-boundary";
        let payload = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"serviceName\"\r\n\r\n\
             web\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n\
             1.0.0\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"files\"; filename=\"app.js.map\"\r\n\
             Content-Type: application/json\r\n\r\n\
             {{\"version\":3,\"sources\":[\"a.ts\"],\"names\":[],\"mappings\":\"AAAA\"}}\r\n\
             --{boundary}--\r\n"
        );

        let dir = tempfile::tempdir()?;
        let blob = BlobStore::from_config(&BlobBackendConfig::LocalFs {
            root_dir: dir.path().to_path_buf(),
        })?;
        for (stage, existing, max_maps, expected) in [
            (1u8, vec![], 10usize, StatusCode::SERVICE_UNAVAILABLE),
            (2, vec![], 10, StatusCode::SERVICE_UNAVAILABLE),
            (0, vec!["other.js".to_string()], 1, StatusCode::BAD_REQUEST),
            (3, vec![], 10, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let store = Arc::new(FailingSourceMapsStore {
                fail_stage: stage,
                existing_paths: existing,
            });
            let mut st = SourceMapState::with_store(keys.clone(), blob.clone(), store);
            st.max_maps_per_release = max_maps;
            let app = router(st);
            let req = Request::builder()
                .method(Method::POST)
                .uri("/telemetry/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-secret")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(payload.clone()))?;
            let resp = app.oneshot(req).await?;
            assert_eq!(resp.status(), expected, "stage={stage}");
        }
        assert_eq!(bundle_path_from_filename("app.js.MAP "), "app.js");
        assert_eq!(bundle_path_from_filename("app.js"), "app.js");
        assert_eq!(js_megabytes(1_048_576), "1");
        Ok(())
    }
}
