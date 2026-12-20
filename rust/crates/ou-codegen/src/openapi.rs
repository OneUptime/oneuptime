//! Deterministic OpenAPI 3.1 (JSON Schema 2020-12) and OpenAPI 3.0.0 parity
//! generator driven directly from `ou-schema-ir`, plus the live `GET /api/openapi/spec`
//! HTTP handler with `?group=` scoping, LRU caching, and deterministic gzip (`#13757`).

use bytes::Bytes;
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use ou_schema_ir::{
    effective_pg_column_read_permissions, is_api_excluded_permissions, ChColumnDescriptor,
    PgColumnDescriptor, PgTableDescriptor,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use thiserror::Error;

/// Maximum uncompressed OpenAPI spec JSON size (`25,000,000` bytes).
mod generator;
mod http;
#[cfg(test)]
mod tests;

pub use generator::generate_openapi_spec;
pub use http::OpenApiHttpState;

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
///
/// Column types are Common's `TableColumnType` values, as ou-schema-ir holds them (`"Object ID"`,
/// `"Long Text"`, ...), not the enum's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOperatorFamily {
    /// `IsNull`, `NotNull` (`Monitor Steps`, `File`, `Buffer`).
    Presence,
    /// `Presence` + `EqualTo`, `NotEqual`, `EqualToOrNull`.
    Common,
    /// `Common` + `Includes` (`Object ID`, `Email`, `Phone`, `Hashed String`, `Slug`).
    Id,
    /// `Id` + `Search` (`Text`, `Long Text`, `Very Long Text`, `Name`, `Description`, `Domain`,
    /// `Markdown`).
    Text,
    /// `Common` + `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`
    /// (the numbers and `Date`).
    Range,
    /// `Text` + `Range` (`JSON`).
    Json,
    /// `EqualTo`, `IsNull`, `NotNull`, `Includes` (explicitly NO `NotEqual`!) (`Entity Array`).
    EntityArray,
}

impl QueryOperatorFamily {
    /// Classifies a `TableColumnType` value into its exact query operator family (a column
    /// without one is text).
    pub fn for_column_type(column_type: Option<&str>) -> Self {
        match column_type.unwrap_or("Text") {
            "Monitor Steps" | "File" | "Buffer" => Self::Presence,
            "Object ID" | "Email" | "Phone" | "Hashed String" | "Slug" => Self::Id,
            "Text" | "Long Text" | "Very Long Text" | "Name" | "Description" | "Domain"
            | "Markdown" => Self::Text,
            "Number"
            | "Positive Number"
            | "Big Positive Number"
            | "Big Number"
            | "Small Positive Number"
            | "Small Number"
            | "Date" => Self::Range,
            "JSON" => Self::Json,
            "Entity Array" => Self::EntityArray,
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
    is_api_excluded_permissions(permissions)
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
    gzip_into(Vec::new(), data)
}

fn encoding_error(error: impl std::fmt::Display) -> OpenApiError {
    OpenApiError::Encoding(error.to_string())
}

/// `deterministic_gzip`, into `writer`.
fn gzip_into<W: Write>(writer: W, data: &[u8]) -> Result<W, OpenApiError> {
    let mut encoder = GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(writer, Compression::new(6));
    encoder.write_all(data).map_err(encoding_error)?;
    encoder.finish().map_err(encoding_error)
}

/// The bytes `gzip` decompresses to.
fn gunzip(gzip: &[u8]) -> Result<Vec<u8>, OpenApiError> {
    let mut raw = Vec::new();
    GzDecoder::new(gzip)
        .read_to_end(&mut raw)
        .map_err(encoding_error)?;
    Ok(raw)
}

/// Preserved `ModelApiName` singular names for models renamed on screen (`packages/Common/Utils/ModelApiName.ts`),
/// keyed by exact PostgreSQL `table_name`.
///
/// The OpenAPI spec tags every model with its kept API singular name so Terraform resources,
/// CLI commands, and relations remain stable when screen labels change (`#6817`, `#7474`).
const API_SINGULAR_NAMES: &[(&str, &str)] = &[
    ("DockerSwarmCluster", "DockerSwarm Cluster"),
    (
        "DockerSwarmClusterLabelRule",
        "DockerSwarm Cluster Label Rule",
    ),
    (
        "DockerSwarmClusterOwnerRule",
        "DockerSwarm Cluster Owner Rule",
    ),
    (
        "DockerSwarmClusterOwnerTeam",
        "DockerSwarm Cluster Team Owner",
    ),
    (
        "DockerSwarmClusterOwnerUser",
        "DockerSwarm Cluster User Owner",
    ),
    (
        "OnCallDutyPolicyEscalationRuleSchedule",
        "Schedule's On-Call Duty Escalation Rule",
    ),
    (
        "OnCallDutyPolicyEscalationRuleTeam",
        "Team On-Call Duty Escalation Rule",
    ),
    (
        "OnCallDutyPolicyEscalationRuleUser",
        "User's On-Call Duty Escalation Rule",
    ),
    ("OnCallDutyPolicyExecutionLog", "On-Call Duty Execution Log"),
    (
        "OnCallDutyPolicyExecutionLogTimeline",
        "On-Call Duty Execution Log Timeline",
    ),
    ("OnCallDutyPolicyFeed", "On Call Duty Policy Feed"),
    ("OnCallDutyPolicyOwnerTeam", "OnCallDutyPolicy Team Owner"),
    ("OnCallDutyPolicyOwnerUser", "OnCallDutyPolicy User Owner"),
    ("OnCallDutyPolicySchedule", "On-Call Policy Schedule"),
    ("OnCallDutyPolicyTimeLog", "On Call Time Log"),
    ("ScheduledMaintenance", "Scheduled Maintenance Event"),
    (
        "ScheduledMaintenanceInternalNote",
        "Scheduled Event Internal Note",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "Scheduled Event Public Note",
    ),
    ("TelemetryIngestionKey", "Telemetry Ingestion Key"),
    (
        "TelemetryIngestionKeyRefusal",
        "Telemetry Ingestion Key Refusal",
    ),
];

/// Built-in enum values for `TableColumnType::CustomFieldType` (`ModelSchema.ts`).
const CUSTOM_FIELD_TYPE_VALUES: &[&str] = &[
    "Text",
    "Number",
    "Boolean",
    "Dropdown",
    "MultiSelectDropdown",
    "Date",
    "DateTime",
    "LongText",
    "Markdown",
    "File",
    "MultipleFiles",
];

/// Built-in enum values for `TableColumnType::MonitorType` (`ModelSchema.ts`).
const MONITOR_TYPE_VALUES: &[&str] = &[
    "Manual",
    "Website",
    "API",
    "Ping",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
    "IP",
    "Incoming Request",
    "Incoming Email",
    "Port",
    "Server",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Network Device",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
    "Probe Status",
];

/// Built-in enum values for `TableColumnType::WorkflowStatus` (`ModelSchema.ts`).
const WORKFLOW_STATUS_VALUES: &[&str] = &[
    "Scheduled",
    "Running",
    "Waiting",
    "Success",
    "Error",
    "Timeout",
    "Workflow Count Exceeded",
    "Not Scheduled",
];

/// Returns the kept API singular name for a PostgreSQL table, matching `ModelApiName.getApiSingularName`.
pub fn api_singular_name(table_name: &'static str, singular_name: &'static str) -> &'static str {
    if let Some((_, api_name)) = API_SINGULAR_NAMES.iter().find(|(t, _)| *t == table_name) {
        return api_name;
    }
    if !singular_name.is_empty() {
        singular_name
    } else {
        table_name
    }
}

fn is_written_only_by_oneuptime(col: &PgColumnDescriptor) -> bool {
    col.computed || col.server_owned == Some("always")
}

/// Converts a schema-ir `default_value` into an OpenAPI JSON default for scalar types matching
/// `ModelSchema.ts` (`Boolean`, numeric types, `Text`, `Long Text`; never `JSON`, `Date`, or `<fn>`).
///
/// Only columns with `col.default_on_create == true` emit an OpenAPI `default`: Node's
/// `ModelSchema.ts` reads `@TableColumn({ defaultValue })` (captured by `default_on_create`), never
/// raw TypeORM `@Column({ default })`. Emitting `default` on a `required: true, default_on_create: false`
/// column produces a property that is simultaneously in `required` and carries `default`, which
/// breaks Terraform Plugin Framework schema validation.
fn column_default_json(col: &PgColumnDescriptor) -> Option<serde_json::Value> {
    if !col.default_on_create {
        return None;
    }
    let raw = col.default_value?.trim();
    if raw.is_empty() || raw == "<fn>" {
        return None;
    }
    match col.column_type {
        Some("Boolean") => match raw {
            "true" => Some(serde_json::Value::Bool(true)),
            "false" => Some(serde_json::Value::Bool(false)),
            _ => None,
        },
        Some(
            "Number"
            | "Positive Number"
            | "Small Number"
            | "Small Positive Number"
            | "Big Number"
            | "Big Positive Number",
        ) => {
            if let Ok(i) = raw.parse::<i64>() {
                Some(serde_json::Value::Number(i.into()))
            } else if let Ok(f) = raw.parse::<f64>() {
                serde_json::Number::from_f64(f).map(serde_json::Value::Number)
            } else {
                None
            }
        }
        Some("Text" | "Long Text") => Some(serde_json::Value::String(raw.to_string())),
        _ => None,
    }
}

fn effective_allowed_values(col: &PgColumnDescriptor) -> &'static [&'static str] {
    let declared = col.allowed_values();
    if !declared.is_empty() {
        return declared;
    }
    match col.column_type {
        Some("Custom Field Type") => CUSTOM_FIELD_TYPE_VALUES,
        Some("Monitor Type") => MONITOR_TYPE_VALUES,
        Some("Workflow Status") => WORKFLOW_STATUS_VALUES,
        _ => &[],
    }
}

/// Normalizes a model's CRUD path so it starts with `/` without prepending `/api`
/// (matching `servers[0].url` ending in `/api`, as Node's `OpenAPI.ts`, `ou-app`, and
/// `Scripts/TerraformProvider` expect).
fn normalize_crud_path(raw_base: &str) -> String {
    if raw_base.starts_with('/') {
        raw_base.to_string()
    } else {
        format!("/{raw_base}")
    }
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
            version: OpenApiVersion::V3_0,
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

const ALWAYS_READABLE_BASE_COLUMNS: &[&str] =
    &["_id", "createdAt", "updatedAt", "deletedAt", "version"];

const RECORD_ACTOR_COLUMNS: &[&str] = &[
    "createdByActorId",
    "createdByActorType",
    "lastModifiedAt",
    "lastModifiedByUserId",
    "lastModifiedByActorId",
    "lastModifiedByActorType",
];

fn is_encrypted_secret_text_type(column_type: Option<&str>) -> bool {
    matches!(column_type, Some("Text" | "Long Text" | "Very Long Text"))
}

/// Parity with `ModelSchema.isSecretColumn`: hashed/password columns, encrypted text columns,
/// or columns explicitly flagged `secret`.
fn is_secret_column(col: &PgColumnDescriptor) -> bool {
    col.secret
        || col.hashed
        || matches!(col.column_type, Some("Hashed String" | "Password"))
        || (col.encrypted && is_encrypted_secret_text_type(col.column_type))
}

fn is_password_format_column(col: &PgColumnDescriptor) -> bool {
    !col.shown_once
        && (matches!(col.column_type, Some("Hashed String" | "Password"))
            || (col.encrypted && is_encrypted_secret_text_type(col.column_type)))
}

fn is_readable_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    if ALWAYS_READABLE_BASE_COLUMNS.contains(&col.name) {
        return true;
    }
    if RECORD_ACTOR_COLUMNS.contains(&col.name) {
        let readers = table
            .find_column("createdByUserId")
            .map_or_else(|| table.read_permissions(), |c| c.read_permissions());
        return readers.iter().any(|&p| p != "Public");
    }
    !effective_pg_column_read_permissions(table, col).is_empty()
}

fn relation_tag_for_table(target_table: &'static str) -> &'static str {
    ou_schema_ir::find_pg_table(target_table).map_or(target_table, |t| {
        api_singular_name(t.table_name, t.singular_name)
    })
}

fn schema_type(
    version: OpenApiVersion,
    base_type: &str,
    nullable: bool,
) -> serde_json::Map<String, serde_json::Value> {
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
    map
}

/// The OpenAPI shape of a column: its JSON type, `format`, `x-oneuptime-type` and, for an
/// array, the type and format of its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnOpenApiType {
    /// The JSON type (`string`, `number`, `integer`, `boolean`, `object`, `array`).
    pub base_type: &'static str,
    /// The `format` (`uuid`, `date-time`, `email`).
    pub format: Option<&'static str>,
    /// The `x-oneuptime-type` (`DateTime`, `Phone`, `MonitorSteps`, `Permission`).
    pub oneuptime_type: Option<&'static str>,
    /// For an array, its items' type and format.
    pub items: Option<(&'static str, Option<&'static str>)>,
}

impl ColumnOpenApiType {
    const fn of(base_type: &'static str) -> Self {
        Self {
            base_type,
            format: None,
            oneuptime_type: None,
            items: None,
        }
    }

    const fn formatted(base_type: &'static str, format: &'static str) -> Self {
        Self {
            format: Some(format),
            ..Self::of(base_type)
        }
    }

    const fn typed(base_type: &'static str, oneuptime_type: &'static str) -> Self {
        Self {
            oneuptime_type: Some(oneuptime_type),
            ..Self::of(base_type)
        }
    }

    const fn date_time() -> Self {
        Self {
            format: Some("date-time"),
            oneuptime_type: Some("DateTime"),
            ..Self::of("string")
        }
    }

    const fn array_of(item_type: &'static str, item_format: Option<&'static str>) -> Self {
        Self {
            items: Some((item_type, item_format)),
            ..Self::of("array")
        }
    }

    /// The column's schema object (`nullable` as `version` writes it).
    pub fn schema(
        self,
        version: OpenApiVersion,
        nullable: bool,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut obj = schema_type(version, self.base_type, nullable);
        if let Some((item_type, item_format)) = self.items {
            let mut items = serde_json::Map::new();
            items.insert("type".to_string(), serde_json::json!(item_type));
            if let Some(format) = item_format {
                items.insert("format".to_string(), serde_json::json!(format));
            }
            obj.insert("items".to_string(), serde_json::Value::Object(items));
        }
        if let Some(format) = self.format {
            obj.insert("format".to_string(), serde_json::json!(format));
        }
        if let Some(oneuptime_type) = self.oneuptime_type {
            obj.insert(
                "x-oneuptime-type".to_string(),
                serde_json::json!(oneuptime_type),
            );
        }
        obj
    }
}

/// The OpenAPI shape of a Postgres column, from Common's `TableColumnType` value (as ou-schema-ir
/// holds it) or, for a column without one, its SQL type. As `ModelSchema.ts` types them: the
/// small numbers are integers, the other numbers numbers.
pub fn pg_column_openapi_type(column_type: Option<&str>, sql_type: &str) -> ColumnOpenApiType {
    match column_type.unwrap_or(sql_type) {
        "Object ID" | "uuid" => ColumnOpenApiType::formatted("string", "uuid"),
        "Boolean" | "bool" | "boolean" => ColumnOpenApiType::of("boolean"),
        "Small Number" | "Small Positive Number" | "smallint" | "int2" => {
            ColumnOpenApiType::of("integer")
        }
        "Number"
        | "Positive Number"
        | "Big Number"
        | "Big Positive Number"
        | "int4"
        | "integer"
        | "int8"
        | "bigint"
        | "numeric"
        | "decimal"
        | "float8" => ColumnOpenApiType::of("number"),
        "Date" | "timestamptz" => ColumnOpenApiType::date_time(),
        "Email" => ColumnOpenApiType::formatted("string", "email"),
        "Phone" => ColumnOpenApiType::typed("string", "Phone"),
        "Monitor Steps" => ColumnOpenApiType::typed("object", "MonitorSteps"),
        "Permission" => ColumnOpenApiType::typed("string", "Permission"),
        "File" | "Buffer" | "bytea" => ColumnOpenApiType::formatted("string", "binary"),
        "JSON" | "jsonb" => ColumnOpenApiType::of("object"),
        "Entity Array" => ColumnOpenApiType::array_of("string", Some("uuid")),
        _ => ColumnOpenApiType::of("string"),
    }
}

/// The OpenAPI shape of a ClickHouse column, from Common's analytics `TableColumnType` value (as
/// ou-schema-ir holds it), as `AnalyticsModelSchema.ts` types them.
pub fn ch_column_openapi_type(column_type: &str) -> ColumnOpenApiType {
    match column_type {
        "Object ID" => ColumnOpenApiType::formatted("string", "uuid"),
        "Number" | "Long Number" | "Big Number" | "Decimal" | "UInt8" | "UInt64" => {
            ColumnOpenApiType::of("number")
        }
        "Boolean" => ColumnOpenApiType::of("boolean"),
        "Date" | "DateTime64" => ColumnOpenApiType::date_time(),
        "JSON" | "Map(String, String)" => ColumnOpenApiType::of("object"),
        "JSON Array" => ColumnOpenApiType::array_of("object", None),
        "Array of Numbers" | "Array of Decimals" | "Array of Big Numbers" => {
            ColumnOpenApiType::array_of("number", None)
        }
        "Array of Text" => ColumnOpenApiType::array_of("string", None),
        _ => ColumnOpenApiType::of("string"),
    }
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

    let mut obj =
        pg_column_openapi_type(col.column_type, col.sql_type).schema(version, col.nullable);
    if let Some(desc) = col.description.filter(|d| !d.is_empty()) {
        obj.insert(
            "description".to_string(),
            serde_json::Value::String(desc.to_string()),
        );
    }
    if let Some(default_val) = column_default_json(col) {
        obj.insert("default".to_string(), default_val);
    }
    let allowed = effective_allowed_values(col);
    if !allowed.is_empty() {
        obj.insert("enum".to_string(), serde_json::json!(allowed));
    }
    if is_written_only_by_oneuptime(col) {
        obj.insert("readOnly".to_string(), serde_json::Value::Bool(true));
    }
    if is_secret_column(col) {
        obj.insert(
            "x-oneuptime-secret".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if is_password_format_column(col) {
        obj.insert(
            "format".to_string(),
            serde_json::Value::String("password".to_string()),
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
    if col.volatile {
        obj.insert(
            "x-oneuptime-volatile".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if let Some(companion) = col.changes_only_with {
        obj.insert(
            "x-oneuptime-changes-only-with".to_string(),
            serde_json::Value::String(companion.to_string()),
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
                "tag": relation_tag_for_table(rel.target_table),
                "tableName": rel.target_table
            }),
        );
    }
    serde_json::Value::Object(obj)
}

fn pg_m2m_relation_schema(
    rel: &ou_schema_ir::PgRelationDescriptor,
    version: OpenApiVersion,
) -> serde_json::Value {
    let mut obj = schema_type(version, "array", true);
    if let Some(desc) = rel.description.filter(|d| !d.is_empty()) {
        obj.insert(
            "description".to_string(),
            serde_json::Value::String(desc.to_string()),
        );
    }
    obj.insert(
        "items".to_string(),
        serde_json::json!({
            "type": "object",
            "properties": {
                "_id": { "type": "string", "format": "uuid" }
            }
        }),
    );
    obj.insert(
        "x-oneuptime-relation".to_string(),
        serde_json::json!({
            "tag": relation_tag_for_table(rel.target_table),
            "tableName": rel.target_table
        }),
    );
    if let Some(so) = rel.server_owned {
        obj.insert(
            "x-oneuptime-server-owned".to_string(),
            serde_json::Value::String(so.to_string()),
        );
    }
    if rel.read_only {
        obj.insert("readOnly".to_string(), serde_json::Value::Bool(true));
    }
    serde_json::Value::Object(obj)
}

fn ch_column_schema(col: &ChColumnDescriptor, version: OpenApiVersion) -> serde_json::Value {
    serde_json::Value::Object(
        ch_column_openapi_type(col.column_type).schema(version, !col.required),
    )
}

/// Maximum number of columns accepted in `POST <path>/count-by-group`'s `groupBy`.
pub const COUNT_BY_GROUP_MAX_COLUMNS: usize = 3;

/// Maximum number of groups returned by `POST <path>/count-by-group`.
pub const COUNT_BY_GROUP_MAX_GROUPS: usize = 1000;

/// Tables whose services refuse `POST <path>/count-by-group` (`DeveloperDocs/CountByGroupFacts.ts`).
pub const COUNT_BY_GROUP_REFUSED_TABLES: &[&str] = &[
    "AIAgentTaskPullRequest",
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
    "Alert",
    "AlertEpisode",
    "AlertEpisodeFeed",
    "AlertEpisodeInternalNote",
    "AlertEpisodeMember",
    "AlertEpisodeOwnerTeam",
    "AlertEpisodeOwnerUser",
    "AlertEpisodeStateTimeline",
    "AlertFeed",
    "AlertInternalNote",
    "AlertMeasurementValue",
    "AlertOwnerTeam",
    "AlertOwnerUser",
    "AlertStateTimeline",
    "AlertVideoCall",
    "ApiKey",
    "AutoRemediationDecision",
    "AutoRemediationSuggestion",
    "BackupSetting",
    "BillingInvoice",
    "BillingPaymentMethod",
    "CallLog",
    "DataAlert",
    "EmailLog",
    "File",
    "GlobalConfig",
    "IncidentAlert",
    "IncidentEpisode",
    "IncidentEpisodeFeed",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodeMember",
    "IncidentEpisodeOwnerTeam",
    "IncidentEpisodeOwnerUser",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeRoleMember",
    "IncidentEpisodeStateTimeline",
    "IncidentFeed",
    "IncidentInternalNote",
    "IncidentMeasurementValue",
    "IncidentMember",
    "IncidentOwnerTeam",
    "IncidentOwnerUser",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "IncidentPublicNote",
    "IncidentSla",
    "IncidentStateTimeline",
    "IncidentVideoCall",
    "LlmLog",
    "MetricType",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "Project",
    "PushNotificationLog",
    "RunbookExecution",
    "RunnerJob",
    "SecurityBlocklistFeed",
    "SmsLog",
    "TableView",
    "TelegramLog",
    "TelemetryExceptionActivity",
    "UserTotpAuth",
    "VercelMarketplaceInstallation",
    "WebhookLog",
    "WhatsAppLog",
    "WorkspaceNotificationLog",
    "WorkspaceUserAuthToken",
];

fn is_count_by_group_column_type(column_type: Option<&str>) -> bool {
    matches!(
        column_type,
        Some(
            "Object ID"
                | "Boolean"
                | "Text"
                | "Short Text"
                | "Monitor Type"
                | "Workflow Status"
                | "Small Number"
                | "Number"
                | "Big Number"
                | "Small Positive Number"
                | "Positive Number"
                | "Big Positive Number"
        )
    )
}

/// Returns the readable, non-secret, non-unique groupable columns for `POST <path>/count-by-group`,
/// matching Node's `DeveloperDocs/CountByGroupFacts.ts` and `Types/Database/CountByGroup.ts`.
pub fn count_by_group_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    if COUNT_BY_GROUP_REFUSED_TABLES.contains(&table.table_name)
        || should_exclude_api_for_permissions(table.read_permissions())
    {
        return Vec::new();
    }
    table
        .columns()
        .iter()
        .filter(|col| {
            col.name != "_id"
                && !col.unique
                && !col.hashed
                && !col.encrypted
                && !col.secret
                && !col.shown_once
                && is_readable_column(table, col)
                && is_count_by_group_column_type(col.column_type)
        })
        .map(|col| col.name)
        .collect()
}

fn is_sortable_pg_column(col: &PgColumnDescriptor) -> bool {
    !is_secret_column(col)
        && !matches!(
            col.column_type,
            Some("JSON" | "Monitor Steps" | "File" | "Buffer" | "Entity Array" | "Password")
        )
}

fn is_read_on_relation_query(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    if matches!(col.column_type, Some("Entity" | "Entity Array")) {
        return false;
    }
    if col.can_read_on_relation_query {
        return true;
    }
    if ALWAYS_READABLE_BASE_COLUMNS.contains(&col.name) {
        let readers = if col.read_permissions().is_empty() {
            table.read_permissions()
        } else {
            col.read_permissions()
        };
        return !readers.is_empty();
    }
    false
}

fn pg_query_filter_ref(col: &PgColumnDescriptor) -> &'static str {
    match col.column_type {
        Some("Boolean") => "#/components/schemas/QueryFilterBoolean",
        Some("Date") => "#/components/schemas/QueryFilterDate",
        Some(
            "Number"
            | "Positive Number"
            | "Small Number"
            | "Small Positive Number"
            | "Big Number"
            | "Big Positive Number",
        ) => "#/components/schemas/QueryFilterNumber",
        _ => match QueryOperatorFamily::for_column_type(col.column_type) {
            QueryOperatorFamily::Presence => "#/components/schemas/QueryFilterPresence",
            QueryOperatorFamily::Common => "#/components/schemas/QueryFilterCommon",
            QueryOperatorFamily::Id => "#/components/schemas/QueryFilterId",
            QueryOperatorFamily::Text => "#/components/schemas/QueryFilterText",
            QueryOperatorFamily::Range => "#/components/schemas/QueryFilterNumber",
            QueryOperatorFamily::Json => "#/components/schemas/QueryFilterJson",
            QueryOperatorFamily::EntityArray => "#/components/schemas/QueryFilterEntityArray",
        },
    }
}

fn ch_query_filter_ref(col: &ChColumnDescriptor) -> &'static str {
    match col.column_type {
        "Object ID" => "#/components/schemas/QueryFilterId",
        "Boolean" => "#/components/schemas/QueryFilterBoolean",
        "Date" | "DateTime64" => "#/components/schemas/QueryFilterDate",
        "Number" | "Long Number" | "Big Number" | "Decimal" | "UInt8" | "UInt64" => {
            "#/components/schemas/QueryFilterNumber"
        }
        "JSON" | "Map(String, String)" => "#/components/schemas/QueryFilterJson",
        _ => "#/components/schemas/QueryFilterText",
    }
}

fn build_query_filter_schema(
    direct_value: Option<serde_json::Value>,
    family: QueryOperatorFamily,
    description: &str,
) -> serde_json::Value {
    let operator_object = serde_json::json!({
        "type": "object",
        "required": ["_type"],
        "properties": {
            "_type": {
                "type": "string",
                "enum": family.operators()
            },
            "value": {
                "description": "Operand value for the query operator (omitted for IsNull/NotNull)."
            }
        }
    });
    if let Some(direct) = direct_value {
        serde_json::json!({
            "description": description,
            "oneOf": [direct, operator_object]
        })
    } else {
        serde_json::json!({
            "description": description,
            "type": "object",
            "required": ["_type"],
            "properties": {
                "_type": {
                    "type": "string",
                    "enum": family.operators()
                }
            }
        })
    }
}

fn delete_choices_request_body(table_name: &str) -> Option<serde_json::Value> {
    if table_name != "CustomRole" {
        return None;
    }
    let role_tag = relation_tag_for_table("CustomRole");
    Some(serde_json::json!({
        "required": false,
        "content": {
            "application/json": {
                "schema": {
                    "type": "object",
                    "properties": {
                        "miscDataProps": {
                            "type": "object",
                            "description": "OneUptime deletes a custom role that workflows run as only when the delete says what they run as instead, and refuses one that does not, naming the workflows.",
                            "properties": {
                                "workflowsRunAs": {
                                    "type": "string",
                                    "enum": ["Default", "CustomRole"],
                                    "description": "What the workflows that run as this custom role run as once it is deleted: \"Default\", the default permissions, or \"CustomRole\", another custom role you could give a team, named in miscDataProps.workflowsRunAsCustomRoleId. Never Project Owner: deleting a role never raises what a workflow can do."
                                },
                                "workflowsRunAsCustomRoleId": {
                                    "type": "string",
                                    "format": "uuid",
                                    "description": "The ID of the other custom role the workflows run as, when miscDataProps.workflowsRunAs is \"CustomRole\": one you could give a team, and not the role being deleted.",
                                    "x-oneuptime-relation": {
                                        "tag": role_tag,
                                        "tableName": "CustomRole"
                                    },
                                    "x-oneuptime-required-with": {
                                        "key": "workflowsRunAs",
                                        "value": "CustomRole"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }))
}

fn ensure_relation_select_schema(
    target_table: &str,
    schemas: &mut BTreeMap<String, serde_json::Value>,
) -> Option<String> {
    let schema_name = format!("{target_table}RelationSelectSchema");
    if schemas.contains_key(&schema_name) {
        return Some(schema_name);
    }
    let target = ou_schema_ir::find_pg_table(target_table)?;
    let mut props = serde_json::Map::new();
    for col in target.columns() {
        if is_read_on_relation_query(target, col) {
            props.insert(
                col.name.to_string(),
                serde_json::json!({ "type": "boolean" }),
            );
        }
    }
    if props.is_empty() {
        return None;
    }
    schemas.insert(
        schema_name.clone(),
        serde_json::json!({
            "type": "object",
            "description": format!("What a select may name of the {target_table} records a relation holds: set a field to true to include it."),
            "additionalProperties": false,
            "properties": props
        }),
    );
    Some(schema_name)
}

fn ensure_relation_sort_schema(
    target_table: &str,
    schemas: &mut BTreeMap<String, serde_json::Value>,
) -> Option<String> {
    let schema_name = format!("{target_table}RelationSortSchema");
    if schemas.contains_key(&schema_name) {
        return Some(schema_name);
    }
    let target = ou_schema_ir::find_pg_table(target_table)?;
    let mut props = serde_json::Map::new();
    for col in target.columns() {
        if is_read_on_relation_query(target, col)
            && is_sortable_pg_column(col)
            && !col.hashed
            && !col.encrypted
            && col.relation_readers != Some("column-readers")
        {
            props.insert(
                col.name.to_string(),
                serde_json::json!({ "$ref": "#/components/schemas/SortOrder" }),
            );
        }
    }
    if props.is_empty() {
        return None;
    }
    schemas.insert(
        schema_name.clone(),
        serde_json::json!({
            "type": "object",
            "description": format!("Fields of a related {target_table} record that a sort may order by."),
            "additionalProperties": false,
            "properties": props
        }),
    );
    Some(schema_name)
}
