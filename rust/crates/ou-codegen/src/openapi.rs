//! Deterministic OpenAPI 3.1 (JSON Schema 2020-12) and OpenAPI 3.0.0 parity
//! generator driven directly from `ou-schema-ir`, plus the live `GET /api/openapi/spec`
//! HTTP handler with `?group=` scoping, LRU caching, and deterministic gzip (`#13757`).

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use bytes::Bytes;
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use moka::sync::Cache as SyncCache;
use ou_schema_ir::{
    ChColumnDescriptor, ChTableDescriptor, PgColumnDescriptor, PgTableDescriptor, CH_TABLES,
    PG_TABLES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::sync::Arc;
use thiserror::Error;

/// Maximum uncompressed OpenAPI spec JSON size (`25,000,000` bytes).
pub const OPENAPI_MAX_JSON_BYTES: usize = 25_000_000;

/// Maximum gzipped OpenAPI spec size (`1,250,000` bytes).
pub const OPENAPI_MAX_GZIP_BYTES: usize = 1_250_000;

/// Maximum LRU cache entries for scoped `?group=` specs.
pub const OPENAPI_SPEC_CACHE_MAX_ENTRIES: u64 = 64;

/// Server URL placeholder substituted at request time by `GET /api/openapi/spec`.
pub const SERVER_URL_PLACEHOLDER: &str = "__ONEUPTIME_SERVER_URL__";

/// All 20 valid API resource categories + `"core"` accepted by `GET /api/openapi/spec?group=`.
pub const API_RESOURCE_CATEGORIES: &[&str] = &[
    "core",
    "project",
    "incidents",
    "alerts",
    "monitors",
    "on-call",
    "status-pages",
    "telemetry",
    "slos",
    "services",
    "infrastructure",
    "kubernetes",
    "cloud",
    "cloud-costs",
    "workflows",
    "security",
    "data-security",
    "data-observability",
    "ai",
    "teams",
    "billing",
];

/// OpenAPI target specification version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OpenApiVersion {
    /// OpenAPI 3.1.0 (JSON Schema 2020-12 nullable type arrays).
    V3_1,
    /// OpenAPI 3.0.0 parity mode (`"nullable": true`).
    V3_0,
}

impl OpenApiVersion {
    /// Wire version string (`"3.1.0"` or `"3.0.0"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V3_1 => "3.1.0",
            Self::V3_0 => "3.0.0",
        }
    }
}

/// Errors arising during OpenAPI spec generation or budget enforcement.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OpenApiError {
    /// Uncompressed or compressed spec exceeded `OpenAPISpecBudget` guard limits.
    #[error("OpenAPI spec exceeded budget: json={json_bytes} (max {max_json}), gzip={gzip_bytes} (max {max_gzip})")]
    BudgetExceeded {
        /// Actual JSON byte size.
        json_bytes: usize,
        /// Maximum JSON byte size.
        max_json: usize,
        /// Actual gzip byte size.
        gzip_bytes: usize,
        /// Maximum gzip byte size.
        max_gzip: usize,
    },
    /// Invalid `?group=` category requested.
    #[error("unknown OpenAPI group: {0}")]
    UnknownGroup(String),
    /// Serialization or compression failure.
    #[error("OpenAPI encoding error: {0}")]
    Encoding(String),
}

// ============================================================================
// Query Operator Matrix (Parity with ModelSchema.ts)
// ============================================================================

/// Query operator groups allowed per column logical type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOperatorFamily {
    /// `IsNull`, `NotNull` (`MonitorSteps`, `File`, `Buffer`).
    Presence,
    /// `Presence` + `EqualTo`, `NotEqual`, `EqualToOrNull`.
    Common,
    /// `Common` + `Includes` (`ObjectID`, `Email`, `Phone`, `HashedString`, `Slug`).
    Id,
    /// `Id` + `Search` (`ShortText`, `LongText`, `VeryLongText`, `Name`, `Description`, `Domain`, `Markdown`).
    Text,
    /// `Common` + `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`.
    Range,
    /// `Text` + `Range` (`JSON`).
    Json,
    /// `EqualTo`, `IsNull`, `NotNull`, `Includes` (explicitly NO `NotEqual`!).
    EntityArray,
}

impl QueryOperatorFamily {
    /// Classifies a logical `TableColumnType` string into its exact query operator family.
    pub fn for_column_type(column_type: Option<&str>) -> Self {
        match column_type.unwrap_or("ShortText") {
            "MonitorSteps" | "File" | "Buffer" => Self::Presence,
            "ObjectID" | "Email" | "Phone" | "HashedString" | "Slug" => Self::Id,
            "ShortText" | "LongText" | "VeryLongText" | "Name" | "Description" | "Domain"
            | "Markdown" => Self::Text,
            "Number"
            | "PositiveNumber"
            | "BigPositiveNumber"
            | "BigNumber"
            | "SmallPositiveNumber"
            | "SmallNumber"
            | "Date" => Self::Range,
            "JSON" => Self::Json,
            "EntityArray" => Self::EntityArray,
            _ => Self::Common,
        }
    }

    /// Returns the exact sorted list of supported query operators for this family.
    pub fn operators(self) -> &'static [&'static str] {
        match self {
            Self::Presence => &["IsNull", "NotNull"],
            Self::Common => &["EqualTo", "EqualToOrNull", "IsNull", "NotEqual", "NotNull"],
            Self::Id => &[
                "EqualTo",
                "EqualToOrNull",
                "Includes",
                "IsNull",
                "NotEqual",
                "NotNull",
            ],
            Self::Text => &[
                "EqualTo",
                "EqualToOrNull",
                "Includes",
                "IsNull",
                "NotEqual",
                "NotNull",
                "Search",
            ],
            Self::Range => &[
                "EqualTo",
                "EqualToOrNull",
                "GreaterThan",
                "GreaterThanOrEqual",
                "InBetween",
                "IsNull",
                "LessThan",
                "LessThanOrEqual",
                "NotEqual",
                "NotNull",
            ],
            Self::Json => &[
                "EqualTo",
                "EqualToOrNull",
                "GreaterThan",
                "GreaterThanOrEqual",
                "InBetween",
                "Includes",
                "IsNull",
                "LessThan",
                "LessThanOrEqual",
                "NotEqual",
                "NotNull",
                "Search",
            ],
            // EntityArray explicitly omits `NotEqual`!
            Self::EntityArray => &["EqualTo", "Includes", "IsNull", "NotNull"],
        }
    }
}

// ============================================================================
// Permission Filter, Category Assignment & Deterministic Gzip
// ============================================================================

/// Returns `true` if an operation should be omitted from OpenAPI docs:
/// empty permissions OR every permission is `Public` / `CurrentUser`.
pub fn should_exclude_api_for_permissions(permissions: &[&str]) -> bool {
    permissions.is_empty()
        || permissions
            .iter()
            .all(|&p| p == "Public" || p == "CurrentUser")
}

/// Maps a model's table name to its deterministic API resource category (`?group=`).
pub fn category_for_table(table_name: &str, is_telemetry: bool) -> &'static str {
    if is_telemetry {
        return "telemetry";
    }
    let lc = table_name.to_ascii_lowercase();
    if lc.contains("incident") || lc.contains("postmortem") {
        "incidents"
    } else if lc.contains("alert") {
        "alerts"
    } else if lc.contains("statuspage") || lc.contains("scheduledmaintenance") {
        "status-pages"
    } else if lc.contains("host") || lc.contains("server") || lc.contains("network") {
        "infrastructure"
    } else if lc.contains("monitor") || lc.contains("probe") {
        "monitors"
    } else if lc.contains("oncall") || lc.contains("schedule") {
        "on-call"
    } else if lc.contains("slo") {
        "slos"
    } else if lc.contains("service") {
        "services"
    } else if lc.contains("kubernetes") {
        "kubernetes"
    } else if lc.contains("cloudcost") || lc.contains("billing") || lc.contains("invoice") {
        "billing"
    } else if lc.contains("cloud") {
        "cloud"
    } else if lc.contains("workflow") || lc.contains("runbook") {
        "workflows"
    } else if lc.contains("datasecurity") {
        "data-security"
    } else if lc.contains("dataobservability") {
        "data-observability"
    } else if lc.contains("security") || lc.contains("vulnerability") {
        "security"
    } else if lc.starts_with("ai")
        || table_name.contains("Ai")
        || table_name.contains("AI")
        || lc.contains("copilot")
        || lc.contains("llm")
    {
        "ai"
    } else if lc.contains("team")
        || lc.contains("user")
        || lc.contains("role")
        || lc.contains("scim")
    {
        "teams"
    } else if lc.contains("project") {
        "project"
    } else {
        "core"
    }
}

/// Deterministically compresses `data` with gzip (`mtime = 0`, Unix OS byte `3`, level 6),
/// guaranteeing byte-for-byte identical output across platforms and runs.
pub fn deterministic_gzip(data: &[u8]) -> Result<Vec<u8>, OpenApiError> {
    let mut encoder = GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(Vec::new(), Compression::new(6));
    encoder
        .write_all(data)
        .map_err(|e| OpenApiError::Encoding(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| OpenApiError::Encoding(e.to_string()))
}

/// Computes lowercase SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

// ============================================================================
// OpenAPI Spec Builder
// ============================================================================

/// Configuration options for generating an OpenAPI specification.
#[derive(Debug, Clone)]
pub struct OpenApiBuildOptions {
    /// Target OpenAPI version (`3.1.0` or `3.0.0`).
    pub version: OpenApiVersion,
    /// Product version string embedded in `info.version`.
    pub api_version: String,
    /// Public server base URL (defaults to `SERVER_URL_PLACEHOLDER`).
    pub server_url: String,
    /// Optional subset of resource categories (`None` = all models).
    pub groups: Option<BTreeSet<String>>,
}

impl Default for OpenApiBuildOptions {
    fn default() -> Self {
        Self {
            version: OpenApiVersion::V3_1,
            api_version: "18.8.0".to_string(),
            server_url: SERVER_URL_PLACEHOLDER.to_string(),
            groups: None,
        }
    }
}

/// Generated OpenAPI artifact with deterministic JSON, deterministic `.json.gz`, and digests.
#[derive(Debug, Clone)]
pub struct GeneratedOpenApiSpec {
    /// Parsed JSON document (all keys deterministically ordered via `BTreeMap` / `serde_json::Map`).
    pub document: serde_json::Value,
    /// Compact deterministic UTF-8 JSON bytes.
    pub json_bytes: Bytes,
    /// Deterministic gzipped bytes (`mtime=0, OS=3`).
    pub gzip_bytes: Bytes,
    /// SHA-256 hex digest of `json_bytes`.
    pub json_sha256: String,
    /// SHA-256 hex digest of `gzip_bytes`.
    pub gzip_sha256: String,
    /// Count of Postgres models included.
    pub pg_model_count: usize,
    /// Count of ClickHouse telemetry models included.
    pub ch_model_count: usize,
}

impl GeneratedOpenApiSpec {
    /// Verifies the spec stays within `OPENAPI_MAX_JSON_BYTES` and `OPENAPI_MAX_GZIP_BYTES`.
    pub fn check_budget(&self) -> Result<(), OpenApiError> {
        if self.json_bytes.len() > OPENAPI_MAX_JSON_BYTES
            || self.gzip_bytes.len() > OPENAPI_MAX_GZIP_BYTES
        {
            return Err(OpenApiError::BudgetExceeded {
                json_bytes: self.json_bytes.len(),
                max_json: OPENAPI_MAX_JSON_BYTES,
                gzip_bytes: self.gzip_bytes.len(),
                max_gzip: OPENAPI_MAX_GZIP_BYTES,
            });
        }
        Ok(())
    }
}

const BASE_SHARED_COLUMNS: &[&str] = &[
    "_id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "createdByUserId",
    "createdByActorId",
    "createdByActorType",
    "lastModifiedAt",
    "lastModifiedByUserId",
    "lastModifiedByActorId",
    "lastModifiedByActorType",
];

fn schema_type(version: OpenApiVersion, base_type: &str, nullable: bool) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if nullable {
        match version {
            OpenApiVersion::V3_1 => {
                map.insert("type".to_string(), serde_json::json!([base_type, "null"]));
            }
            OpenApiVersion::V3_0 => {
                map.insert(
                    "type".to_string(),
                    serde_json::Value::String(base_type.to_string()),
                );
                map.insert("nullable".to_string(), serde_json::Value::Bool(true));
            }
        }
    } else {
        map.insert(
            "type".to_string(),
            serde_json::Value::String(base_type.to_string()),
        );
    }
    serde_json::Value::Object(map)
}

fn pg_column_schema(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
    version: OpenApiVersion,
) -> serde_json::Value {
    // Shared base/actor column deduplication!
    if BASE_SHARED_COLUMNS.contains(&col.name) {
        return serde_json::json!({
            "$ref": format!("#/components/schemas/Base_{}", col.name)
        });
    }

    let (base_type, fmt_opt, ou_type) = match col.column_type.unwrap_or(col.sql_type) {
        "ObjectID" | "uuid" => ("string", Some("uuid"), None),
        "Boolean" | "bool" | "boolean" => ("boolean", None, None),
        "Number"
        | "PositiveNumber"
        | "BigPositiveNumber"
        | "BigNumber"
        | "SmallPositiveNumber"
        | "SmallNumber"
        | "int4"
        | "int8"
        | "numeric"
        | "float8" => ("number", None, None),
        "Date" | "timestamptz" => ("string", Some("date-time"), Some("DateTime")),
        "Email" => ("string", Some("email"), None),
        "Phone" => ("string", None, Some("Phone")),
        "MonitorSteps" => ("object", None, Some("MonitorSteps")),
        "Permission" => ("string", None, Some("Permission")),
        "JSON" | "jsonb" => ("object", None, None),
        "EntityArray" => ("array", None, None),
        _ => ("string", None, None),
    };

    let mut obj = match schema_type(version, base_type, col.nullable) {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if base_type == "array" {
        obj.insert(
            "items".to_string(),
            serde_json::json!({ "type": "string", "format": "uuid" }),
        );
    }
    if let Some(fmt) = fmt_opt {
        obj.insert(
            "format".to_string(),
            serde_json::Value::String(fmt.to_string()),
        );
    }
    if let Some(t) = ou_type {
        obj.insert(
            "x-oneuptime-type".to_string(),
            serde_json::Value::String(t.to_string()),
        );
    }
    if col.secret {
        obj.insert(
            "x-oneuptime-secret".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if col.shown_once {
        obj.insert(
            "x-oneuptime-shown-once".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if let Some(so) = col.server_owned {
        obj.insert(
            "x-oneuptime-server-owned".to_string(),
            serde_json::Value::String(so.to_string()),
        );
    }
    // Emit x-oneuptime-relation when column matches a declared relation join column
    if let Some(rel) = table
        .relations()
        .iter()
        .find(|r| r.join_column == Some(col.name) || r.property_name == col.name)
    {
        obj.insert(
            "x-oneuptime-relation".to_string(),
            serde_json::json!({
                "tag": rel.target_table,
                "tableName": rel.target_table
            }),
        );
    }
    serde_json::Value::Object(obj)
}

fn ch_column_schema(col: &ChColumnDescriptor, version: OpenApiVersion) -> serde_json::Value {
    let base_type = match col.column_type {
        "Number" | "LongNumber" | "Decimal" => "number",
        "Boolean" => "boolean",
        "JSON" | "MapStringString" => "object",
        "ArrayText" | "ArrayNumber" => "array",
        _ => "string",
    };
    let mut obj = match schema_type(version, base_type, !col.required) {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if col.column_type == "Date" {
        obj.insert(
            "format".to_string(),
            serde_json::Value::String("date-time".to_string()),
        );
        obj.insert(
            "x-oneuptime-type".to_string(),
            serde_json::Value::String("DateTime".to_string()),
        );
    }
    if base_type == "array" {
        obj.insert("items".to_string(), serde_json::json!({ "type": "string" }));
    }
    serde_json::Value::Object(obj)
}

fn build_shared_components(
    version: OpenApiVersion,
) -> (
    BTreeMap<String, serde_json::Value>,
    BTreeMap<String, serde_json::Value>,
) {
    let mut schemas = BTreeMap::new();
    schemas.insert(
        "ReadableColumnsOnly".to_string(),
        serde_json::json!({ "type": "boolean", "description": "Return only columns readable by caller." }),
    );
    schemas.insert(
        "ListLimit".to_string(),
        serde_json::json!({ "type": "integer", "minimum": 0, "maximum": 1000 }),
    );
    schemas.insert(
        "ListSkip".to_string(),
        serde_json::json!({ "type": "integer", "minimum": 0 }),
    );
    schemas.insert(
        "ListCountUpTo".to_string(),
        serde_json::json!({ "type": "integer", "minimum": 0 }),
    );
    schemas.insert(
        "ListIsCountCapped".to_string(),
        serde_json::json!({ "type": "boolean" }),
    );
    schemas.insert(
        "CountByGroupAnswer".to_string(),
        serde_json::json!({
            "type": "object",
            "properties": {
                "data": { "type": "array", "items": { "type": "object" } },
                "count": { "type": "integer" }
            }
        }),
    );

    for &col_name in BASE_SHARED_COLUMNS {
        let s = match col_name {
            "_id" => {
                serde_json::json!({ "type": "string", "format": "uuid", "x-oneuptime-server-owned": "always" })
            }
            "version" => {
                serde_json::json!({ "type": "integer", "x-oneuptime-server-owned": "always" })
            }
            "createdAt" | "updatedAt" | "deletedAt" | "lastModifiedAt" => {
                let mut m = match schema_type(
                    version,
                    "string",
                    col_name == "deletedAt" || col_name == "lastModifiedAt",
                ) {
                    serde_json::Value::Object(o) => o,
                    _ => serde_json::Map::new(),
                };
                m.insert("format".to_string(), serde_json::json!("date-time"));
                m.insert(
                    "x-oneuptime-server-owned".to_string(),
                    serde_json::json!("always"),
                );
                serde_json::Value::Object(m)
            }
            _ => {
                let mut m = match schema_type(version, "string", true) {
                    serde_json::Value::Object(o) => o,
                    _ => serde_json::Map::new(),
                };
                m.insert(
                    "x-oneuptime-server-owned".to_string(),
                    serde_json::json!("always"),
                );
                serde_json::Value::Object(m)
            }
        };
        schemas.insert(format!("Base_{col_name}"), s);
    }

    let mut responses = BTreeMap::new();
    for (name, desc) in [
        ("BadRequest", "Bad Request (400)"),
        ("Unauthorized", "Unauthorized (401)"),
        ("PaymentRequired", "Payment Required (402)"),
        ("Forbidden", "Forbidden (403)"),
        ("NotFound", "Not Found (404)"),
        ("ProjectNotFound", "Project Not Found (405)"),
        ("RequestTimeout", "Request Timeout (408)"),
        ("ServerUnreachable", "Server Unreachable (415)"),
        ("NotAuthorized", "Not Authorized (422)"),
        ("InternalServerError", "Internal Server Error (500)"),
    ] {
        responses.insert(
            name.to_string(),
            serde_json::json!({
                "description": desc,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": { "error": { "type": "string" } }
                        }
                    }
                }
            }),
        );
    }
    (schemas, responses)
}

fn standard_error_responses(include_not_found: bool) -> serde_json::Map<String, serde_json::Value> {
    let mut r = serde_json::Map::new();
    r.insert(
        "400".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/BadRequest" }),
    );
    r.insert(
        "401".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/Unauthorized" }),
    );
    r.insert(
        "402".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/PaymentRequired" }),
    );
    r.insert(
        "403".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/Forbidden" }),
    );
    if include_not_found {
        r.insert(
            "404".to_string(),
            serde_json::json!({ "$ref": "#/components/responses/NotFound" }),
        );
    }
    r.insert(
        "405".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/ProjectNotFound" }),
    );
    r.insert(
        "408".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/RequestTimeout" }),
    );
    r.insert(
        "415".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/ServerUnreachable" }),
    );
    r.insert(
        "422".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/NotAuthorized" }),
    );
    r.insert(
        "500".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/InternalServerError" }),
    );
    r
}

/// Builds a complete deterministic OpenAPI 3.1 or 3.0.0 specification from `ou-schema-ir`.
pub fn generate_openapi_spec(
    options: &OpenApiBuildOptions,
) -> Result<GeneratedOpenApiSpec, OpenApiError> {
    if let Some(ref groups) = options.groups {
        for g in groups {
            if !API_RESOURCE_CATEGORIES.contains(&g.as_str()) {
                return Err(OpenApiError::UnknownGroup(g.clone()));
            }
        }
    }

    let (mut schemas, responses) = build_shared_components(options.version);
    let mut paths: BTreeMap<String, serde_json::Map<String, serde_json::Value>> = BTreeMap::new();
    let mut tags: Vec<serde_json::Value> = Vec::new();
    let mut pg_model_count = 0usize;
    let mut ch_model_count = 0usize;

    // 1. PostgreSQL models (already sorted in ou-schema-ir!)
    for table in PG_TABLES {
        if !table.enable_documentation {
            continue;
        }
        let Some(raw_base) = table.crud_api_path else {
            continue;
        };
        let cat = category_for_table(table.table_name, false);
        if let Some(ref filter) = options.groups {
            if !filter.contains(cat) {
                continue;
            }
        }

        let can_create = !should_exclude_api_for_permissions(table.create_permissions());
        let can_read = !should_exclude_api_for_permissions(table.read_permissions());
        let can_update = !should_exclude_api_for_permissions(table.update_permissions());
        let can_delete = !should_exclude_api_for_permissions(table.delete_permissions());
        if !(can_create || can_read || can_update || can_delete) {
            continue;
        }

        pg_model_count += 1;
        let base = format!(
            "/api{}",
            if raw_base.starts_with('/') {
                raw_base.to_string()
            } else {
                format!("/{raw_base}")
            }
        );
        let tag_name = table.table_name;
        tags.push(serde_json::json!({
            "name": tag_name,
            "description": format!("{} API", table.singular_name),
            "x-oneuptime-table": table.table_name,
            "x-oneuptime-group": cat
        }));

        // Build Read, Create, Update, and optional Created (when shown_once columns exist) schemas
        let mut read_props = serde_json::Map::new();
        let mut create_props = serde_json::Map::new();
        let mut create_required: Vec<serde_json::Value> = Vec::new();
        let mut update_props = serde_json::Map::new();
        let mut created_props = serde_json::Map::new();
        let mut has_shown_once = false;

        for col in table.columns() {
            let prop_schema = pg_column_schema(table, col, options.version);
            if col.shown_once {
                has_shown_once = true;
                created_props.insert(col.name.to_string(), prop_schema.clone());
            } else {
                read_props.insert(col.name.to_string(), prop_schema.clone());
                created_props.insert(col.name.to_string(), prop_schema.clone());
            }
            let writable = !col.primary
                && !col.computed
                && col.server_owned != Some("always")
                && !BASE_SHARED_COLUMNS.contains(&col.name);
            if writable {
                if !should_exclude_api_for_permissions(col.create_permissions()) {
                    create_props.insert(col.name.to_string(), prop_schema.clone());
                    if col.required && col.name != "projectId" {
                        create_required.push(serde_json::Value::String(col.name.to_string()));
                    }
                }
                if !should_exclude_api_for_permissions(col.update_permissions())
                    && col.server_owned != Some("after-create")
                {
                    update_props.insert(col.name.to_string(), prop_schema);
                }
            }
        }

        schemas.insert(
            tag_name.to_string(),
            serde_json::json!({ "type": "object", "properties": read_props }),
        );
        if can_create {
            let mut cs = serde_json::json!({ "type": "object", "properties": create_props });
            if !create_required.is_empty() {
                cs["required"] = serde_json::Value::Array(create_required);
            }
            schemas.insert(format!("{tag_name}CreateSchema"), cs);
            if has_shown_once {
                schemas.insert(
                    format!("{tag_name}CreatedSchema"),
                    serde_json::json!({ "type": "object", "properties": created_props }),
                );
            }
        }
        if can_update {
            schemas.insert(
                format!("{tag_name}UpdateSchema"),
                serde_json::json!({ "type": "object", "properties": update_props }),
            );
        }

        if can_read {
            // POST {base}/get-list
            let mut resp_list = standard_error_responses(false);
            resp_list.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "List response",
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "data": { "type": "array", "items": { "$ref": format!("#/components/schemas/{tag_name}") } },
                                    "count": { "type": "integer" },
                                    "isCountCapped": { "$ref": "#/components/schemas/ListIsCountCapped" }
                                }
                            }
                        }
                    }
                }),
            );
            paths
                .entry(format!("{base}/get-list"))
                .or_default()
                .insert(
                    "post".to_string(),
                    serde_json::json!({
                        "operationId": format!("list{tag_name}"),
                        "tags": [tag_name],
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "query": { "type": "object" },
                                            "select": { "type": "object" },
                                            "sort": { "type": "object" },
                                            "limit": { "$ref": "#/components/schemas/ListLimit" },
                                            "skip": { "$ref": "#/components/schemas/ListSkip" },
                                            "countUpTo": { "$ref": "#/components/schemas/ListCountUpTo" },
                                            "readableColumnsOnly": { "$ref": "#/components/schemas/ReadableColumnsOnly" }
                                        }
                                    }
                                }
                            }
                        },
                        "responses": resp_list
                    }),
                );

            // POST {base}/count
            let mut resp_count = standard_error_responses(false);
            resp_count.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "Count response",
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "count": { "type": "integer" } } } } }
                }),
            );
            paths.entry(format!("{base}/count")).or_default().insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("count{tag_name}"),
                    "tags": [tag_name],
                    "requestBody": { "content": { "application/json": { "schema": { "type": "object", "properties": { "query": { "type": "object" } } } } } },
                    "responses": resp_count
                }),
            );

            // POST {base}/{id}/get-item
            let mut resp_item = standard_error_responses(true);
            resp_item.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "Item response",
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{tag_name}") } } } } }
                }),
            );
            paths
                .entry(format!("{base}/{{id}}/get-item"))
                .or_default()
                .insert(
                    "post".to_string(),
                    serde_json::json!({
                        "operationId": format!("get{tag_name}"),
                        "tags": [tag_name],
                        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
                        "requestBody": { "content": { "application/json": { "schema": { "type": "object", "properties": { "select": { "type": "object" }, "readableColumnsOnly": { "$ref": "#/components/schemas/ReadableColumnsOnly" } } } } } },
                        "responses": resp_item
                    }),
                );
        }

        if can_create {
            let created_ref = if has_shown_once {
                format!("#/components/schemas/{tag_name}CreatedSchema")
            } else {
                format!("#/components/schemas/{tag_name}")
            };
            let mut resp_create = standard_error_responses(false);
            resp_create.insert(
                "201".to_string(),
                serde_json::json!({
                    "description": "Created",
                    "headers": {
                        "X-OneUptime-Fields-Left-Out": {
                            "description": "Comma-separated list of fields ignored during create",
                            "schema": { "type": "string" }
                        }
                    },
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": created_ref } } } } }
                }),
            );
            paths.entry(base.clone()).or_default().insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("create{tag_name}"),
                    "tags": [tag_name],
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "type": "object", "required": ["data"], "properties": { "data": { "$ref": format!("#/components/schemas/{tag_name}CreateSchema") } } } } }
                    },
                    "responses": resp_create
                }),
            );
        }

        if can_update {
            let mut resp_upd = standard_error_responses(true);
            resp_upd.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "Updated",
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{tag_name}") } } } } }
                }),
            );
            paths
                .entry(format!("{base}/{{id}}"))
                .or_default()
                .insert(
                    "put".to_string(),
                    serde_json::json!({
                        "operationId": format!("update{tag_name}"),
                        "tags": [tag_name],
                        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
                        "requestBody": {
                            "required": true,
                            "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{tag_name}UpdateSchema") }, "addToList": { "type": "object" }, "removeFromList": { "type": "object" } } } } }
                        },
                        "responses": resp_upd
                    }),
                );
        }

        if can_delete {
            let mut resp_del = standard_error_responses(true);
            resp_del.insert(
                "200".to_string(),
                serde_json::json!({ "description": "Deleted" }),
            );
            paths
                .entry(format!("{base}/{{id}}"))
                .or_default()
                .insert(
                    "delete".to_string(),
                    serde_json::json!({
                        "operationId": format!("delete{tag_name}"),
                        "tags": [tag_name],
                        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
                        "responses": resp_del
                    }),
                );
        }
    }

    // 2. ClickHouse telemetry analytics models (tagged x-oneuptime-telemetry: true)
    for ch_table in CH_TABLES {
        let Some(raw_base) = ch_table.crud_api_path else {
            continue;
        };
        if let Some(ref filter) = options.groups {
            if !filter.contains("telemetry") {
                continue;
            }
        }
        ch_model_count += 1;
        emit_ch_model(
            ch_table,
            raw_base,
            options.version,
            &mut schemas,
            &mut paths,
            &mut tags,
        );
    }

    let paths_map: serde_json::Map<String, serde_json::Value> = paths
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::Object(v)))
        .collect();
    let schemas_map: serde_json::Map<String, serde_json::Value> = schemas.into_iter().collect();
    let responses_map: serde_json::Map<String, serde_json::Value> = responses.into_iter().collect();

    let mut root = serde_json::Map::new();
    root.insert(
        "openapi".to_string(),
        serde_json::Value::String(options.version.as_str().to_string()),
    );
    if options.version == OpenApiVersion::V3_1 {
        root.insert(
            "jsonSchemaDialect".to_string(),
            serde_json::json!("https://spec.openapis.org/oas/3.1/dialect/base"),
        );
    }
    root.insert(
        "info".to_string(),
        serde_json::json!({
            "title": "OneUptime API",
            "version": options.api_version,
            "description": "OneUptime REST API specification generated natively from ou-schema-ir."
        }),
    );
    root.insert(
        "servers".to_string(),
        serde_json::json!([{ "url": options.server_url }]),
    );
    root.insert(
        "security".to_string(),
        serde_json::json!([{ "ApiKey": [] }]),
    );
    root.insert("tags".to_string(), serde_json::Value::Array(tags));
    root.insert("paths".to_string(), serde_json::Value::Object(paths_map));
    root.insert(
        "components".to_string(),
        serde_json::json!({
            "securitySchemes": {
                "ApiKey": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "APIKey"
                }
            },
            "schemas": schemas_map,
            "responses": responses_map
        }),
    );

    let document = serde_json::Value::Object(root);
    let json_vec =
        serde_json::to_vec(&document).map_err(|e| OpenApiError::Encoding(e.to_string()))?;
    let gzip_vec = deterministic_gzip(&json_vec)?;
    let json_sha256 = sha256_hex(&json_vec);
    let gzip_sha256 = sha256_hex(&gzip_vec);

    let generated = GeneratedOpenApiSpec {
        document,
        json_bytes: Bytes::from(json_vec),
        gzip_bytes: Bytes::from(gzip_vec),
        json_sha256,
        gzip_sha256,
        pg_model_count,
        ch_model_count,
    };
    generated.check_budget()?;
    Ok(generated)
}

fn emit_ch_model(
    table: &ChTableDescriptor,
    raw_base: &str,
    version: OpenApiVersion,
    schemas: &mut BTreeMap<String, serde_json::Value>,
    paths: &mut BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    tags: &mut Vec<serde_json::Value>,
) {
    let tag_name = table.table_name;
    let base = format!(
        "/analytics-api{}",
        if raw_base.starts_with('/') {
            raw_base.to_string()
        } else {
            format!("/{raw_base}")
        }
    );
    tags.push(serde_json::json!({
        "name": tag_name,
        "description": format!("{} telemetry API", table.singular_name),
        "x-oneuptime-table": table.table_name,
        "x-oneuptime-telemetry": true,
        "x-oneuptime-group": "telemetry"
    }));
    let mut props = serde_json::Map::new();
    for col in table.columns() {
        props.insert(col.key.to_string(), ch_column_schema(col, version));
    }
    schemas.insert(
        tag_name.to_string(),
        serde_json::json!({
            "type": "object",
            "x-oneuptime-telemetry": true,
            "properties": props
        }),
    );

    let mut resp_list = standard_error_responses(false);
    resp_list.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Telemetry list",
            "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "type": "array", "items": { "$ref": format!("#/components/schemas/{tag_name}") } }, "count": { "type": "integer" } } } } }
        }),
    );
    paths.entry(format!("{base}/get-list")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("list{tag_name}"),
            "tags": [tag_name],
            "x-oneuptime-telemetry": true,
            "responses": resp_list
        }),
    );
    let mut resp_count = standard_error_responses(false);
    resp_count.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Telemetry count",
            "content": { "application/json": { "schema": { "type": "object", "properties": { "count": { "type": "integer" } } } } }
        }),
    );
    paths.entry(format!("{base}/count")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("count{tag_name}"),
            "tags": [tag_name],
            "x-oneuptime-telemetry": true,
            "responses": resp_count
        }),
    );
}

// ============================================================================
// Live HTTP Handler (`GET /api/openapi/spec`) with LRU Cache & Gzip/ETag
// ============================================================================

#[derive(Debug, Clone)]
struct CachedSpecEntry {
    gzip: Bytes,
    etag: String,
}

/// Shared state serving `GET /api/openapi/spec` with LRU-cached scoped specs,
/// server URL substitution, `?output-type=csv` rejection, and gzip/ETag support.
pub struct OpenApiHttpState {
    api_version: String,
    server_url: String,
    spec_version: OpenApiVersion,
    cache: SyncCache<String, Arc<CachedSpecEntry>>,
}

impl std::fmt::Debug for OpenApiHttpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenApiHttpState")
            .field("server_url", &self.server_url)
            .field("spec_version", &self.spec_version)
            .finish()
    }
}

impl OpenApiHttpState {
    /// Creates a new `OpenApiHttpState` with a 64-entry LRU cache.
    pub fn new(
        api_version: impl Into<String>,
        server_url: impl Into<String>,
        spec_version: OpenApiVersion,
    ) -> Self {
        Self {
            api_version: api_version.into(),
            server_url: server_url.into(),
            spec_version,
            cache: SyncCache::builder()
                .max_capacity(OPENAPI_SPEC_CACHE_MAX_ENTRIES)
                .build(),
        }
    }

    fn get_or_build(
        &self,
        groups: Option<BTreeSet<String>>,
    ) -> Result<Arc<CachedSpecEntry>, OpenApiError> {
        let cache_key = match &groups {
            None => "*".to_string(),
            Some(set) => set.iter().cloned().collect::<Vec<_>>().join(","),
        };
        if let Some(hit) = self.cache.get(&cache_key) {
            return Ok(hit);
        }
        let generated = generate_openapi_spec(&OpenApiBuildOptions {
            version: self.spec_version,
            api_version: self.api_version.clone(),
            server_url: self.server_url.clone(),
            groups,
        })?;
        let entry = Arc::new(CachedSpecEntry {
            etag: format!("\"{}\"", &generated.gzip_sha256[..16]),
            gzip: generated.gzip_bytes,
        });
        self.cache.insert(cache_key, Arc::clone(&entry));
        Ok(entry)
    }

    /// Mounts `GET /api/openapi/spec` on an Axum `Router`.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/api/openapi/spec", get(serve_openapi_spec))
            .with_state(self)
    }
}

#[derive(Debug, Deserialize)]
struct OpenApiQuery {
    #[serde(rename = "output-type")]
    output_type: Option<String>,
    group: Option<String>,
}

async fn serve_openapi_spec(
    State(state): State<Arc<OpenApiHttpState>>,
    headers: HeaderMap,
    Query(q): Query<OpenApiQuery>,
) -> Response {
    if q.output_type
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("csv"))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "CSV output is not supported for OpenAPI spec" })),
        )
            .into_response();
    }

    let groups: Option<BTreeSet<String>> = q.group.as_deref().and_then(|raw| {
        let parsed: BTreeSet<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if parsed.is_empty() {
            None
        } else {
            Some(parsed)
        }
    });

    let entry = match state.get_or_build(groups) {
        Ok(e) => e,
        Err(OpenApiError::UnknownGroup(g)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("Unknown group '{g}'") })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };

    let accepts_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ae| ae.to_ascii_lowercase().contains("gzip"));

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    if let Ok(etag_val) = HeaderValue::from_str(&entry.etag) {
        resp_headers.insert(header::ETAG, etag_val);
    }

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| inm.trim() == entry.etag)
    {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }

    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if accepts_gzip {
        resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        return (StatusCode::OK, resp_headers, Body::from(entry.gzip.clone())).into_response();
    }

    let mut decoder = GzDecoder::new(entry.gzip.as_ref());
    let mut raw_json = Vec::new();
    if decoder.read_to_end(&mut raw_json).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (StatusCode::OK, resp_headers, Body::from(raw_json)).into_response()
}
