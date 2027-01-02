//! Hooks for `TelemetrySourceMap` (Node's `TelemetrySourceMapService`).
//!
//! - On create: requires non-empty `content` <= `MAX_SOURCE_MAP_SIZE_IN_BYTES` (50 MiB, matching
//!   Node's `SourceMapMaxFileSizeInBytes`), validates Source Map v3 JSON (`version == 3`, `mappings`
//!   string or `sections` array), requires non-empty trimmed `bundlePath`, `serviceVersion`, and
//!   `serviceId`, enforces per-release source map count ceiling (`MAX_SOURCE_MAPS_PER_RELEASE`),
//!   computes `sizeInBytes` and SHA-256 hex `contentHash`, and strips inline `content` from the
//!   `TelemetrySourceMap` insert payload.
//! - On create success: compresses `content` with Brotli and upserts it into
//!   `"TelemetrySourceMapContent"` (rolling back the created `TelemetrySourceMap` row if content
//!   storage fails), then re-attaches `content` onto the returned row.
//! - On find success: when `content` was requested and inline `content` is absent/null, loads and
//!   inflates `"compressedContent"` from `"TelemetrySourceMapContent"`.
//! - On delete: cleans up unreferenced `"TelemetrySourceMapContent"` rows.

use crate::common::{read_too, reads};
use crate::js;
use async_trait::async_trait;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnFind, PgRow,
};
use ou_runtime::faults::blocking;
use ou_security::http_guards::{count_json_values, RequestBodyLimit};
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::sync::Arc;
use uuid::Uuid;

/// Hard size limit per source map matching Node's `MAX_SOURCE_MAP_SIZE_IN_BYTES`
/// (`SourceMapMaxFileSizeInBytes` default = 50 MiB).
pub const MAX_SOURCE_MAP_SIZE_IN_BYTES: usize = 50 * 1024 * 1024;

/// Maximum distinct source maps per `(projectId, serviceId, serviceVersion)` matching Node's
/// `MAX_SOURCE_MAPS_PER_RELEASE` (`SourceMapMaxMapsPerRelease` default = 1000).
pub const MAX_SOURCE_MAPS_PER_RELEASE: u64 = 1000;

/// Model hooks for `TelemetrySourceMap`.
#[derive(Debug, Clone, Default)]
pub struct TelemetrySourceMapHooks {
    postgres: Option<PgPool>,
    max_file_size_bytes: usize,
    max_maps_per_release: u64,
}

impl TelemetrySourceMapHooks {
    /// Creates `TelemetrySourceMapHooks` with default Node limits (`50 MiB`, `1000` per release).
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self {
            postgres,
            max_file_size_bytes: MAX_SOURCE_MAP_SIZE_IN_BYTES,
            max_maps_per_release: MAX_SOURCE_MAPS_PER_RELEASE,
        }
    }

    /// Creates `TelemetrySourceMapHooks` with custom limits (useful in tests).
    pub fn with_limits(
        postgres: Option<PgPool>,
        max_file_size_bytes: usize,
        max_maps_per_release: u64,
    ) -> Self {
        Self {
            postgres,
            max_file_size_bytes,
            max_maps_per_release,
        }
    }

    async fn cleanup_unreferenced_content(&self, refs: &[(String, String, String)]) {
        let Some(pool) = self.postgres.as_ref() else {
            return;
        };
        let unique: BTreeSet<&(String, String, String)> = refs.iter().collect();
        for (project_id, service_id, content_hash) in unique {
            let res = sqlx::query(
                r#"
                DELETE FROM "TelemetrySourceMapContent" c
                WHERE c."projectId" = $1::uuid
                  AND c."serviceId" = $2::uuid
                  AND c."contentHash" = $3
                  AND NOT EXISTS (
                      SELECT 1 FROM "TelemetrySourceMap" m
                      WHERE m."projectId" = c."projectId"
                        AND m."serviceId" = c."serviceId"
                        AND m."contentHash" = c."contentHash"
                        AND m."deletedAt" IS NULL
                  )
                "#,
            )
            .bind(project_id)
            .bind(service_id)
            .bind(content_hash)
            .execute(pool)
            .await;

            if let Err(err) = res {
                tracing::warn!(
                    project_id,
                    service_id,
                    content_hash,
                    error = %err,
                    "failed to clean up unreferenced TelemetrySourceMapContent row"
                );
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SourceMapCreateCarry {
    content: Arc<String>,
    project_id: String,
    service_id: String,
    content_hash: String,
    size_in_bytes: i32,
}

#[derive(Debug, Clone)]
struct SourceMapFindCarry {
    wants_content: bool,
    added_project_id: bool,
    added_service_id: bool,
    added_content_hash: bool,
}

#[derive(Debug, Clone)]
struct SourceMapDeleteCarry {
    refs: Vec<(String, String, String)>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    ou_crypto::sha256_hex(bytes)
}

/// Brotli compression quality matching Node's `SOURCE_MAP_BROTLI_QUALITY`.
const SOURCE_MAP_BROTLI_QUALITY: u32 = 5;

/// Compresses source map JSON as `TelemetrySourceMapContent` keeps it (Node's
/// `SourceMapStorage.compress`): with Brotli, whoever stores it.
pub fn compress_source_map_brotli(content: &str) -> Result<Vec<u8>, io::Error> {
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
) -> Result<String, io::Error> {
    let limit = expected_size_bytes.saturating_add(1) as u64;
    let mut decoder = brotli::Decompressor::new(compressed, 4096).take(limit);
    let mut out = Vec::with_capacity(expected_size_bytes.min(1024 * 1024));
    decoder.read_to_end(&mut out)?;
    if out.len() != expected_size_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "stored source map inflated to {} bytes, not the {} bytes it was stored with",
                out.len(),
                expected_size_bytes
            ),
        ));
    }
    String::from_utf8(out).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Does `work` with the text of a source map on a thread that it may block: a map of 50 MB takes
/// more than half a second to compress, and the server answers others meanwhile.
pub async fn with_source_map<T: Send + 'static>(
    content: &Arc<String>,
    work: impl FnOnce(&str) -> T + Send + 'static,
) -> Result<T, io::Error> {
    let content = Arc::clone(content);
    let done = blocking(move || work(&content)).await;
    done.map_err(io::Error::other)
}

/// What a source map is checked for, each field as it is written. The rest is skipped: made into
/// values, a map can take a hundred times its size.
#[derive(Debug, Deserialize)]
pub struct SourceMapFields {
    pub version: Option<Box<RawValue>>,
    mappings: Option<Box<RawValue>>,
    sections: Option<Box<RawValue>>,
}

impl SourceMapFields {
    /// Whether the map has a string of `mappings`, or a list of `sections` that have them.
    pub fn has_mappings(&self) -> bool {
        let begins = |field: &Option<Box<RawValue>>, with: char| {
            let written = field.as_ref().map(|field| field.get());
            written.is_some_and(|written| written.starts_with(with))
        };
        begins(&self.mappings, '"') || begins(&self.sections, '[')
    }
}

/// Refuses a source map of more JSON values than are read when a stack is resolved with it. The
/// maps of large bundles hold fewer than 5,000 in each MB, nearly all of them names.
pub fn hold_source_map_values(content: &str) -> Result<(), String> {
    match count_json_values(content.as_bytes(), RequestBodyLimit::large()) {
        Ok(_) => Ok(()),
        Err(_) => Err("Source map must hold at most 1,000,000 JSON values. Build the code into smaller bundles, and upload the map of each.".to_string()),
    }
}

/// Validates Source Map v3 JSON structure: must be a JSON object with `version == 3` and
/// either a string `mappings` field or an array `sections` field (indexed source map).
fn validate_source_map_v3(content: &str) -> Result<(), DbError> {
    let not_json = |_| DbError::BadData("Source map content must be valid JSON.".to_string());
    serde_json::from_str::<IgnoredAny>(content).map_err(not_json)?;
    if !content.trim_start().starts_with('{') {
        return Err(DbError::BadData(
            "Source map content must be a JSON object.".to_string(),
        ));
    }
    hold_source_map_values(content).map_err(DbError::BadData)?;
    let map: SourceMapFields = serde_json::from_str(content).map_err(not_json)?;
    if map.version.as_deref().map(RawValue::get) != Some("3") {
        return Err(DbError::BadData(
            "Only Source Map v3 (\"version\": 3) is supported.".to_string(),
        ));
    }
    if !map.has_mappings() {
        return Err(DbError::BadData(
            "Source map v3 must contain a string 'mappings' field or an array 'sections' field."
                .to_string(),
        ));
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for TelemetrySourceMapHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(content) = create_by
            .data
            .get("content")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        else {
            return Err(DbError::BadData(
                "Source map content is required.".to_string(),
            ));
        };
        if js::trim(&content).is_empty() {
            return Err(DbError::BadData(
                "Source map content cannot be empty.".to_string(),
            ));
        }
        let byte_len = content.len();
        if byte_len > self.max_file_size_bytes {
            let limit_mib = self.max_file_size_bytes / (1024 * 1024);
            return Err(DbError::BadData(format!(
                "Source map content exceeds maximum allowed size of {limit_mib} MiB."
            )));
        }

        let content = Arc::new(content);
        let unread =
            |e: io::Error| DbError::Database(format!("Failed to read source map content: {e}"));
        with_source_map(&content, validate_source_map_v3)
            .await
            .map_err(unread)??;

        let Some(bundle_path) = create_by
            .data
            .get("bundlePath")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
        else {
            return Err(DbError::BadData("bundlePath is required.".to_string()));
        };
        let Some(service_version) = create_by
            .data
            .get("serviceVersion")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
        else {
            return Err(DbError::BadData("serviceVersion is required.".to_string()));
        };

        let Some(service_id) =
            read_consistent(&create_by.data, &["serviceId", "service"], "Service")?
        else {
            return Err(DbError::BadData("serviceId is required.".to_string()));
        };
        let Some(project_id) =
            read_consistent(&create_by.data, &["projectId", "project"], "Project")?
                .or_else(|| create_by.props.normalized_tenant_id())
        else {
            return Err(DbError::BadData("projectId is required.".to_string()));
        };

        create_by
            .data
            .insert("bundlePath".to_string(), Value::String(bundle_path.clone()));
        create_by.data.insert(
            "serviceVersion".to_string(),
            Value::String(service_version.clone()),
        );

        // Enforce per-release source map count ceiling.
        let mut count_query = Map::new();
        count_query.insert("projectId".to_string(), Value::String(project_id.clone()));
        count_query.insert("serviceId".to_string(), Value::String(service_id.clone()));
        count_query.insert(
            "serviceVersion".to_string(),
            Value::String(service_version.clone()),
        );
        let existing_count = ctx
            .service
            .count_by(
                ctx.table,
                count_query.clone(),
                None,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .count;

        if existing_count >= self.max_maps_per_release {
            // Check distinct bundlePaths; updating an already-uploaded bundlePath is allowed.
            let select = Map::from_iter([("bundlePath".to_string(), Value::Bool(true))]);
            let found = ctx
                .service
                .find_by(
                    ctx.table,
                    count_query,
                    Some(&select),
                    None,
                    0,
                    ou_wire::LIMIT_MAX,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?;
            let distinct: BTreeSet<&str> = found
                .rows
                .iter()
                .filter_map(|r| r.get("bundlePath").and_then(Value::as_str))
                .collect();
            if !distinct.contains(bundle_path.as_str())
                && (distinct.len() as u64) >= self.max_maps_per_release
            {
                return Err(DbError::BadData(format!(
                    "This release already holds {} source maps, which is the limit of {} per release. Delete unused maps, use a new serviceVersion, or raise SOURCE_MAP_MAX_MAPS_PER_RELEASE.",
                    distinct.len(),
                    self.max_maps_per_release
                )));
            }
        }

        let content_hash = with_source_map(&content, |text| sha256_hex(text.as_bytes()))
            .await
            .map_err(unread)?;
        let size_in_bytes = i32::try_from(byte_len).map_err(|_| {
            DbError::BadData("Source map size exceeds supported integer bounds.".to_string())
        })?;

        create_by
            .data
            .insert("sizeInBytes".to_string(), Value::from(size_in_bytes));
        create_by.data.insert(
            "contentHash".to_string(),
            Value::String(content_hash.clone()),
        );
        // Strip inline content when postgres pool is configured for blob storage.
        if self.postgres.is_some() {
            create_by.data.remove("content");
        }

        let carry = SourceMapCreateCarry {
            content,
            project_id,
            service_id,
            content_hash,
            size_in_bytes,
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(carry) = on_create.carry_forward.take::<SourceMapCreateCarry>() else {
            return Ok(created);
        };

        if let Some(pool) = self.postgres.as_ref() {
            let store_result: Result<(), DbError> = async {
                let compressed = with_source_map(&carry.content, compress_source_map_brotli)
                    .await
                    .and_then(|compressed| compressed)
                    .map_err(|e| {
                        DbError::Database(format!("Failed to compress source map content: {e}"))
                    })?;
                sqlx::query(
                    r#"
                    INSERT INTO "TelemetrySourceMapContent"
                        (_id, version, "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent",
                        "createdByActorType")
                    VALUES ($1, 1, $2::uuid, $3::uuid, $4, $5, $6, 'System')
                    ON CONFLICT ("projectId", "serviceId", "contentHash")
                    DO UPDATE SET
                        "sizeInBytes" = EXCLUDED."sizeInBytes",
                        "compressedContent" = EXCLUDED."compressedContent",
                        "deletedAt" = NULL,
                        "updatedAt" = CURRENT_TIMESTAMP
                    "#,
                )
                .bind(Uuid::new_v4())
                .bind(&carry.project_id)
                .bind(&carry.service_id)
                .bind(&carry.content_hash)
                .bind(carry.size_in_bytes)
                .bind(&compressed)
                .execute(pool)
                .await
                .map_err(|e| {
                    DbError::Database(format!("Failed to store compressed source map content: {e}"))
                })?;
                Ok(())
            }
            .await;

            if let Err(err) = store_result {
                if let Some(id_str) = created.get("_id").and_then(Value::as_str) {
                    if let Ok(id) = Uuid::parse_str(id_str) {
                        let _ = ctx
                            .service
                            .hard_delete_by(
                                ctx.table,
                                DeleteBy::by_id(id, InteractionProps::root_no_hooks()),
                            )
                            .await;
                    }
                }
                return Err(err);
            }
        }

        let content = Arc::unwrap_or_clone(carry.content);
        created.insert("content".to_string(), Value::String(content));
        Ok(created)
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let wants_content = match find_by.select.as_ref() {
            None => true,
            Some(select) => reads(select, "content"),
        };

        let mut added_project_id = false;
        let mut added_service_id = false;
        let mut added_content_hash = false;

        if wants_content {
            if let Some(select) = find_by.select.as_mut() {
                added_project_id = read_too(select, "projectId");
                added_service_id = read_too(select, "serviceId");
                added_content_hash = read_too(select, "contentHash");
            }
        }

        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(SourceMapFindCarry {
                wants_content,
                added_project_id,
                added_service_id,
                added_content_hash,
            }),
        ))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(carry) = on_find.carry_forward.get::<SourceMapFindCarry>().cloned() else {
            return Ok(rows);
        };

        if carry.wants_content {
            if let Some(pool) = self.postgres.as_ref() {
                for row in &mut rows {
                    let has_inline = row
                        .get("content")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_inline {
                        if let (Some(pid), Some(sid), Some(hash)) = (
                            row.get("projectId").and_then(Value::as_str),
                            row.get("serviceId").and_then(Value::as_str),
                            row.get("contentHash").and_then(Value::as_str),
                        ) {
                            let loaded: Option<(Vec<u8>, i32)> = sqlx::query_as(
                                r#"
                                SELECT "compressedContent", "sizeInBytes"
                                FROM "TelemetrySourceMapContent"
                                WHERE "projectId" = $1::uuid
                                  AND "serviceId" = $2::uuid
                                  AND "contentHash" = $3
                                  AND "deletedAt" IS NULL
                                LIMIT 1
                                "#,
                            )
                            .bind(pid)
                            .bind(sid)
                            .bind(hash)
                            .fetch_optional(pool)
                            .await
                            .map_err(|e| {
                                DbError::Database(format!(
                                    "Failed to load source map content blob: {e}"
                                ))
                            })?;

                            if let Some((compressed, size_in_bytes)) = loaded {
                                let size = usize::try_from(size_in_bytes).unwrap_or_default();
                                let content =
                                    blocking(move || inflate_source_map_brotli(&compressed, size))
                                        .await
                                        .map_err(io::Error::other)
                                        .and_then(|content| content)
                                        .map_err(|e| {
                                            DbError::Database(format!(
                                                "Failed to decompress source map content: {e}"
                                            ))
                                        })?;
                                row.insert("content".to_string(), Value::String(content));
                            }
                        }
                    }

                    if carry.added_project_id {
                        row.remove("projectId");
                    }
                    if carry.added_service_id {
                        row.remove("serviceId");
                    }
                    if carry.added_content_hash {
                        row.remove("contentHash");
                    }
                }
            }
        }

        Ok(rows)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("serviceId".to_string(), Value::Bool(true)),
            ("contentHash".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let refs: Vec<(String, String, String)> = rows
            .iter()
            .filter_map(|row| {
                Some((
                    row.get("projectId").and_then(Value::as_str)?.to_string(),
                    row.get("serviceId").and_then(Value::as_str)?.to_string(),
                    row.get("contentHash").and_then(Value::as_str)?.to_string(),
                ))
            })
            .collect();

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(SourceMapDeleteCarry { refs }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carry) = on_delete.carry_forward.get::<SourceMapDeleteCarry>() {
            self.cleanup_unreferenced_content(&carry.refs).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn source_map_validation_storage_and_empty_cleanup_paths_work() -> io::Result<()> {
        let hooks = TelemetrySourceMapHooks::new(None);
        hooks
            .cleanup_unreferenced_content(&[("p".to_string(), "s".to_string(), "h".to_string())])
            .await;

        assert!(validate_source_map_v3("not-json").is_err());
        assert!(validate_source_map_v3("[]").is_err());
        assert!(validate_source_map_v3(r#"{"version":2,"mappings":""}"#).is_err());
        assert!(validate_source_map_v3(r#"{"version":3}"#).is_err());
        assert!(validate_source_map_v3(r#"{"version":3,"mappings":"AAAA"}"#).is_ok());
        assert!(validate_source_map_v3(r#"{"version":3,"sections":[]}"#).is_ok());
        for refused in [
            r#"[3,"AAAA",[]]"#,
            r#"{"version":"3","mappings":""}"#,
            r#"{"version":3,"mappings":["AAAA"],"sections":"[]"}"#,
            r#"{"version":3,"mappings":null}"#,
        ] {
            assert!(validate_source_map_v3(refused).is_err(), "{refused}");
        }

        let content = r#"{"version":3,"mappings":"AAAA"}"#;
        let compressed = compress_source_map_brotli(content)?;
        assert_eq!(
            inflate_source_map_brotli(&compressed, content.len())?,
            content
        );
        for size in [0, content.len() - 1, content.len() + 1] {
            assert!(inflate_source_map_brotli(&compressed, size).is_err());
        }
        assert!(inflate_source_map_brotli(content.as_bytes(), content.len()).is_err());
        assert_eq!(sha256_hex(b"abc").len(), 64);
        Ok(())
    }
}
