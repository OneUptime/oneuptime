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
use moka::notification::RemovalCause;
use moka::sync::Cache as SyncCache;
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use ou_schema_ir::{
    is_after_create_column_kept_from_updates, ChColumnDescriptor, ChTableDescriptor,
    PgColumnDescriptor, PgTableDescriptor, CH_TABLES, PG_TABLES,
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

/// Initial state/status columns marked `isDefaultValueColumn: true` + `ServerOwned.AfterCreate`
/// without a SQL `DEFAULT`: OneUptime fills in the project's default state/status on create, so
/// API and Terraform clients may omit them (`ModelSchema.ts`).
const SERVER_DEFAULTED_AFTER_CREATE_COLUMNS: &[(&str, &str)] = &[
    ("Alert", "currentAlertStateId"),
    ("AlertEpisode", "currentAlertStateId"),
    ("Incident", "currentIncidentStateId"),
    ("IncidentEpisode", "currentIncidentStateId"),
    ("Monitor", "currentMonitorStatusId"),
    ("ScheduledMaintenance", "currentScheduledMaintenanceStateId"),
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

fn is_server_defaulted_after_create(table_name: &str, column_name: &str) -> bool {
    SERVER_DEFAULTED_AFTER_CREATE_COLUMNS
        .iter()
        .any(|(t, c)| *t == table_name && *c == column_name)
}

/// Rule columns from `RuleBaseModel` whose permissions inherit the concrete rule's table ACL
/// (`ts_sdk.rs` parity).
const RULE_CRITERIA_COLUMN: &str = "criteria";
const RULE_EMPTIED_LIMITS_COLUMN: &str = "emptiedLimits";

/// On-call rule columns from `OnCallRuleBaseModel` whose permissions inherit the concrete rule's
/// table ACL (`ts_sdk.rs` parity).
const ON_CALL_RULE_COLUMNS: [&str; 6] = [
    "whenToPage",
    "workingHours",
    "workingHoursTimezone",
    "workingHoursHolidayCalendarId",
    "aiHoldTimeInMinutes",
    "pageAs",
];

fn is_rule_model(table: &PgTableDescriptor) -> bool {
    table.find_column(RULE_CRITERIA_COLUMN).is_some()
        && table.find_column(RULE_EMPTIED_LIMITS_COLUMN).is_some()
}

fn is_on_call_rule_model(table: &PgTableDescriptor) -> bool {
    ON_CALL_RULE_COLUMNS
        .iter()
        .all(|name| table.find_column(name).is_some())
}

fn effective_column_create_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> &'static [&'static str] {
    if (is_rule_model(table) && col.name == RULE_CRITERIA_COLUMN)
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return table.create_permissions();
    }
    if is_rule_model(table) && col.name == RULE_EMPTIED_LIMITS_COLUMN {
        return &[];
    }
    col.create_permissions()
}

fn effective_column_update_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> &'static [&'static str] {
    if (is_rule_model(table) && col.name == RULE_CRITERIA_COLUMN)
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return table.update_permissions();
    }
    if is_rule_model(table) && col.name == RULE_EMPTIED_LIMITS_COLUMN {
        return &[];
    }
    col.update_permissions()
}

fn is_written_only_by_oneuptime(col: &PgColumnDescriptor) -> bool {
    col.computed || col.server_owned == Some("always")
}

/// Converts a schema-ir `default_value` into an OpenAPI JSON default for scalar types matching
/// `ModelSchema.ts` (`Boolean`, numeric types, `Text`, `Long Text`; never `JSON`, `Date`, or `<fn>`).
fn column_default_json(col: &PgColumnDescriptor) -> Option<serde_json::Value> {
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
    if (is_rule_model(table)
        && (col.name == RULE_CRITERIA_COLUMN || col.name == RULE_EMPTIED_LIMITS_COLUMN))
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return !table.read_permissions().is_empty();
    }
    !col.read_permissions().is_empty()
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

fn build_shared_components(
    version: OpenApiVersion,
) -> (
    BTreeMap<String, serde_json::Value>,
    BTreeMap<String, serde_json::Value>,
) {
    let mut schemas = BTreeMap::new();
    schemas.insert(
        "ReadableColumnsOnly".to_string(),
        serde_json::json!({
            "type": "boolean",
            "description": "Leave the selected fields your permissions do not let you read out of the answer, rather than refuse the request for the first of them."
        }),
    );
    schemas.insert(
        "ListLimit".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Maximum number of items to return. Defaults to 10.",
            "default": 10,
            "minimum": 1,
            "maximum": 1000
        }),
    );
    schemas.insert(
        "ListSkip".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Number of items to skip for pagination. Defaults to 0.",
            "default": 0,
            "minimum": 0
        }),
    );
    schemas.insert(
        "ListCountUpTo".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Count the matching items no further than this, or than the end of the page if that is further. When more match, count is where it stopped and isCountCapped is true. Leave it out to count every matching item.",
            "minimum": 1
        }),
    );
    schemas.insert(
        "ListIsCountCapped".to_string(),
        serde_json::json!({
            "type": "boolean",
            "description": "True when the request set countUpTo and more items match than were counted: count is where the count stopped. Absent when count is exact."
        }),
    );
    let nullable_string = serde_json::Value::Object(schema_type(version, "string", true));
    schemas.insert(
        "CountByGroupAnswer".to_string(),
        serde_json::json!({
            "type": "object",
            "description": "How many of the records the query matches have each value of the fields named in groupBy: the largest groups first, at most 1,000 of them.",
            "properties": {
                "groups": {
                    "type": "array",
                    "maxItems": COUNT_BY_GROUP_MAX_GROUPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "values": {
                                "type": "object",
                                "description": "The group's value of each field named in groupBy, by the field's name: an ID as text, a date as ISO text, null for none.",
                                "additionalProperties": {
                                    "oneOf": [
                                        nullable_string,
                                        { "type": "number" },
                                        { "type": "boolean" }
                                    ]
                                }
                            },
                            "count": {
                                "type": "integer",
                                "minimum": 0,
                                "description": "How many of the matched records have those values."
                            }
                        }
                    }
                },
                "hasMore": {
                    "type": "boolean",
                    "description": "True when there were more groups: the smallest are left out."
                }
            }
        }),
    );
    schemas.insert(
        "SortOrder".to_string(),
        serde_json::json!({
            "type": "string",
            "enum": ["ASC", "DESC"],
            "description": "Sort direction: ascending (ASC) or descending (DESC)."
        }),
    );

    schemas.insert(
        "QueryFilterPresence".to_string(),
        build_query_filter_schema(
            None,
            QueryOperatorFamily::Presence,
            "Null/not-null presence filter.",
        ),
    );
    schemas.insert(
        "QueryFilterCommon".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string" })),
            QueryOperatorFamily::Common,
            "Exact value or comparison operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterBoolean".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "boolean" })),
            QueryOperatorFamily::Common,
            "Boolean value or comparison operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterId".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string", "format": "uuid" })),
            QueryOperatorFamily::Id,
            "Identifier value or ID query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterText".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string" })),
            QueryOperatorFamily::Text,
            "Text value or text/search query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterNumber".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "number" })),
            QueryOperatorFamily::Range,
            "Numeric value or range query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterDate".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string", "format": "date-time" })),
            QueryOperatorFamily::Range,
            "ISO 8601 date-time value or date range query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterJson".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "object" })),
            QueryOperatorFamily::Json,
            "JSON object value or JSON query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterEntityArray".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "array", "items": { "type": "string", "format": "uuid" } })),
            QueryOperatorFamily::EntityArray,
            "Related entity ID list or inclusion query operator filter.",
        ),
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
                let mut m = schema_type(
                    version,
                    "string",
                    col_name == "deletedAt" || col_name == "lastModifiedAt",
                );
                m.insert("format".to_string(), serde_json::json!("date-time"));
                m.insert(
                    "x-oneuptime-server-owned".to_string(),
                    serde_json::json!("always"),
                );
                if col_name == "updatedAt" {
                    m.insert("x-oneuptime-volatile".to_string(), serde_json::json!(true));
                }
                serde_json::Value::Object(m)
            }
            _ => {
                let mut m = schema_type(version, "string", true);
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
        (
            "BadRequest",
            "Bad request. This response indicates that the request was malformed or contained invalid data.",
        ),
        (
            "Unauthorized",
            "Unauthorized. This response indicates that the request requires user authentication.",
        ),
        (
            "PaymentRequired",
            "Payment Required. This response indicates that the request requires payment or a valid subscription.",
        ),
        (
            "Forbidden",
            "Forbidden. This response indicates that the server understood the request, but refuses to authorize it.",
        ),
        (
            "NotFound",
            "Not Found. The requested resource was not found, belongs to another project, or is not readable by the caller.",
        ),
        (
            "ProjectNotFound",
            "Project not found. This response indicates that the requested project does not exist or is not accessible.",
        ),
        (
            "RequestTimeout",
            "Request Timeout. This response indicates that the server timed out waiting for the request.",
        ),
        (
            "ServerUnreachable",
            "Unable to reach server. This response indicates that the server is currently unreachable or down.",
        ),
        (
            "NotAuthorized",
            "Not Authorized. This response indicates that the caller does not have permission for this operation.",
        ),
        (
            "InternalServerError",
            "Internal Server Error. An unexpected error occurred on the server.",
        ),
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
        let Some(raw_base) = table.crud_api_path.filter(|_| table.enable_documentation) else {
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

        pg_model_count += 1;
        let base = normalize_crud_path(raw_base);
        let schema_name = table.table_name;
        let tag_name = api_singular_name(table.table_name, table.singular_name);
        let mut tag_obj = serde_json::Map::new();
        tag_obj.insert("name".to_string(), serde_json::json!(tag_name));
        let tag_desc = table
            .table_description
            .filter(|d| !d.is_empty())
            .map_or_else(|| format!("API endpoints for {tag_name}"), str::to_string);
        tag_obj.insert("description".to_string(), serde_json::json!(tag_desc));
        tag_obj.insert(
            "x-oneuptime-table".to_string(),
            serde_json::json!(table.table_name),
        );
        tag_obj.insert("x-oneuptime-group".to_string(), serde_json::json!(cat));
        if let Some(former) = table.former_singular_name {
            tag_obj.insert("x-former-names".to_string(), serde_json::json!([former]));
        }
        if let Some(lo) = table.list_order {
            let mut lo_obj = serde_json::Map::new();
            lo_obj.insert("column".to_string(), serde_json::json!(lo.column));
            lo_obj.insert("descending".to_string(), serde_json::json!(lo.descending));
            lo_obj.insert("singular".to_string(), serde_json::json!(lo.singular));
            lo_obj.insert("plural".to_string(), serde_json::json!(lo.plural));
            lo_obj.insert("parent".to_string(), serde_json::json!(lo.parent));
            if let Some(same_as) = lo.same_as {
                lo_obj.insert("sameAs".to_string(), serde_json::json!(same_as));
            }
            if let Some(inserts_above) = lo.inserts_above {
                lo_obj.insert("insertsAbove".to_string(), serde_json::json!(inserts_above));
            }
            let keeps = lo.keeps_in_order();
            if !keeps.is_empty() {
                lo_obj.insert("keepsInOrder".to_string(), serde_json::json!(keeps));
            }
            tag_obj.insert(
                "x-oneuptime-list-order".to_string(),
                serde_json::Value::Object(lo_obj),
            );
        }
        tags.push(serde_json::Value::Object(tag_obj));

        // Build Read, Create, Update, Delete, Query, Select, Sort, GroupBy, and optional Created schemas
        let mut read_props = serde_json::Map::new();
        let mut create_props = serde_json::Map::new();
        let mut create_required: Vec<serde_json::Value> = Vec::new();
        let mut update_props = serde_json::Map::new();
        let mut created_props = serde_json::Map::new();
        let mut query_props = serde_json::Map::new();
        let mut select_props = serde_json::Map::new();
        let mut sort_props = serde_json::Map::new();
        let mut shown_once_cols: Vec<&'static str> = Vec::new();
        let mut editable_m2m_lists: Vec<&'static str> = Vec::new();

        for col in table.columns() {
            let prop_schema = pg_column_schema(table, col, options.version);
            if col.shown_once {
                shown_once_cols.push(col.name);
                created_props.insert(col.name.to_string(), prop_schema.clone());
            } else if is_readable_column(table, col) {
                read_props.insert(col.name.to_string(), prop_schema.clone());
                created_props.insert(col.name.to_string(), prop_schema.clone());
                query_props.insert(
                    col.name.to_string(),
                    serde_json::json!({ "$ref": pg_query_filter_ref(col) }),
                );
                select_props.insert(
                    col.name.to_string(),
                    serde_json::json!({ "type": "boolean" }),
                );
                if is_sortable_pg_column(col) {
                    sort_props.insert(
                        col.name.to_string(),
                        serde_json::json!({ "$ref": "#/components/schemas/SortOrder" }),
                    );
                }
            }
            let writable = !col.primary
                && !is_written_only_by_oneuptime(col)
                && !BASE_SHARED_COLUMNS.contains(&col.name);
            if writable {
                let create_perms = effective_column_create_permissions(table, col);
                if !should_exclude_api_for_permissions(create_perms) {
                    create_props.insert(col.name.to_string(), prop_schema.clone());
                    let is_required_on_create = col.required
                        && col.name != "projectId"
                        && col.column_type != Some("Slug")
                        && col.default_value.is_none()
                        && !is_server_defaulted_after_create(table.table_name, col.name);
                    if is_required_on_create {
                        create_required.push(serde_json::Value::String(col.name.to_string()));
                    }
                }
                // A column OneUptime keeps once the record exists is in the update schema once
                // the record's update hooks move the record for it, as Node's service did.
                let update_perms = effective_column_update_permissions(table, col);
                if !should_exclude_api_for_permissions(update_perms)
                    && !is_after_create_column_kept_from_updates(table.table_name, col)
                {
                    update_props.insert(col.name.to_string(), prop_schema);
                }
            }
        }

        // Emit many-to-many relations (EntityArray, e.g. `labels`, `ownerUsers`, `ownerTeams`)
        // and many-to-one relation sorts (e.g. sorting monitors by `currentMonitorStatus.priority`).
        for rel in table.relations() {
            if rel.relation_type == "many-to-many" {
                if !read_props.contains_key(rel.property_name) {
                    let prop_schema = pg_m2m_relation_schema(rel, options.version);
                    read_props.insert(rel.property_name.to_string(), prop_schema.clone());
                    created_props.insert(rel.property_name.to_string(), prop_schema.clone());
                    query_props.insert(
                        rel.property_name.to_string(),
                        serde_json::json!({ "$ref": "#/components/schemas/QueryFilterEntityArray" }),
                    );
                    let select_entry = if let Some(rel_select) =
                        ensure_relation_select_schema(rel.target_table, &mut schemas)
                    {
                        serde_json::json!({
                            "oneOf": [
                                { "type": "boolean" },
                                { "$ref": format!("#/components/schemas/{rel_select}") }
                            ]
                        })
                    } else {
                        serde_json::json!({ "type": "boolean" })
                    };
                    select_props.insert(rel.property_name.to_string(), select_entry);
                    if !rel.read_only {
                        editable_m2m_lists.push(rel.property_name);
                        create_props.insert(rel.property_name.to_string(), prop_schema.clone());
                        update_props.insert(rel.property_name.to_string(), prop_schema);
                    }
                }
            } else if rel.relation_type == "many-to-one" && !rel.read_permissions().is_empty() {
                if let Some(rel_sort) = ensure_relation_sort_schema(rel.target_table, &mut schemas)
                {
                    sort_props.insert(
                        rel.property_name.to_string(),
                        serde_json::json!({ "$ref": format!("#/components/schemas/{rel_sort}") }),
                    );
                }
            }
        }

        let has_shown_once = !shown_once_cols.is_empty();
        let group_by_cols = count_by_group_columns(table);

        schemas.insert(
            schema_name.to_string(),
            serde_json::json!({ "type": "object", "properties": read_props }),
        );
        if can_read || can_create || can_update {
            schemas.insert(
                format!("{schema_name}ReadSchema"),
                serde_json::json!({
                    "type": "object",
                    "description": format!("Read schema for {schema_name}"),
                    "properties": read_props
                }),
            );
        }
        if can_create {
            let mut cs = serde_json::json!({
                "type": "object",
                "description": format!("Create schema for {schema_name}"),
                "properties": create_props
            });
            if !create_required.is_empty() {
                cs["required"] = serde_json::Value::Array(create_required);
            }
            schemas.insert(format!("{schema_name}CreateSchema"), cs);
            if has_shown_once {
                schemas.insert(
                    format!("{schema_name}CreatedSchema"),
                    serde_json::json!({
                        "type": "object",
                        "description": format!("Created response schema for {schema_name} including shown-once fields."),
                        "properties": created_props
                    }),
                );
            }
        }
        if can_update {
            schemas.insert(
                format!("{schema_name}UpdateSchema"),
                serde_json::json!({
                    "type": "object",
                    "description": format!("Update schema for {schema_name}"),
                    "properties": update_props
                }),
            );
        }
        if can_delete {
            schemas.insert(
                format!("{schema_name}DeleteSchema"),
                serde_json::json!({
                    "type": "object",
                    "description": format!("Delete schema for {schema_name}"),
                    "properties": {
                        "_id": { "$ref": "#/components/schemas/Base__id" }
                    }
                }),
            );
        }
        schemas.insert(
            format!("{schema_name}QuerySchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Query filter schema for {schema_name}."),
                "properties": query_props
            }),
        );
        schemas.insert(
            format!("{schema_name}SelectSchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Select fields schema for {schema_name}: set each desired field to true."),
                "properties": select_props
            }),
        );
        schemas.insert(
            format!("{schema_name}SortSchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Sort schema for {schema_name}: a field and its order, or a relation of one record and a field of the related record."),
                "properties": sort_props
            }),
        );
        if !group_by_cols.is_empty() {
            schemas.insert(
                format!("{schema_name}GroupBySchema"),
                serde_json::json!({
                    "type": "array",
                    "description": format!("Fields to group {schema_name} records by (from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} unique fields)."),
                    "items": {
                        "type": "string",
                        "enum": group_by_cols
                    },
                    "minItems": 1,
                    "maxItems": COUNT_BY_GROUP_MAX_COLUMNS,
                    "uniqueItems": true
                }),
            );
        }

        // POST {base}/get-list and POST {base}/count are emitted for every documented
        // model (matching legacy OpenAPIUtil.generateListApiSpec / generateCountApiSpec),
        // including CurrentUser-scoped models such as `User` so downstream generators
        // (e.g. Terraform's hand-written `oneuptime_user` data source) see the resource.
        let mut resp_list = standard_error_responses(false);
        resp_list.insert(
            "200".to_string(),
            serde_json::json!({
                "description": "Successful response",
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": {
                                "data": { "type": "array", "items": { "$ref": format!("#/components/schemas/{schema_name}") } },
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
                    "operationId": format!("list{schema_name}"),
                    "summary": format!("List {tag_name}"),
                    "description": format!("Endpoint to list all {tag_name} items"),
                    "tags": [tag_name],
                    "requestBody": {
                        "required": false,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") },
                                        "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") },
                                        "sort": { "$ref": format!("#/components/schemas/{schema_name}SortSchema") },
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
                "description": "Successful response",
                "content": { "application/json": { "schema": { "type": "object", "properties": { "count": { "type": "integer" } } } } }
            }),
        );
        paths.entry(format!("{base}/count")).or_default().insert(
            "post".to_string(),
            serde_json::json!({
                "operationId": format!("count{schema_name}"),
                "summary": format!("Count {tag_name}"),
                "description": format!("Endpoint to count {tag_name} items"),
                "tags": [tag_name],
                "requestBody": {
                    "required": false,
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") }
                                }
                            }
                        }
                    }
                },
                "responses": resp_count
            }),
        );

        // POST {base}/count-by-group
        if !group_by_cols.is_empty() {
            let mut resp_cbg = standard_error_responses(false);
            resp_cbg.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "Successful response",
                    "content": {
                        "application/json": {
                            "schema": { "$ref": "#/components/schemas/CountByGroupAnswer" }
                        }
                    }
                }),
            );
            paths
                .entry(format!("{base}/count-by-group"))
                .or_default()
                .insert(
                    "post".to_string(),
                    serde_json::json!({
                        "operationId": format!("countByGroup{schema_name}"),
                        "summary": format!("Count {tag_name} by group"),
                        "description": format!("How many of the {tag_name} items the query matches have each value of the fields named in groupBy: from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} of them, each once. A field you may not read is refused."),
                        "tags": [tag_name],
                        "requestBody": {
                            "required": true,
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "required": ["groupBy"],
                                        "properties": {
                                            "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") },
                                            "groupBy": { "$ref": format!("#/components/schemas/{schema_name}GroupBySchema") }
                                        }
                                    }
                                }
                            }
                        },
                        "responses": resp_cbg
                    }),
                );
        }

        if can_read {
            // POST {base}/{id}/get-item
            let mut resp_item = standard_error_responses(true);
            resp_item.insert(
                "200".to_string(),
                serde_json::json!({
                    "description": "Successful response",
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}") } } } } }
                }),
            );
            paths
                .entry(format!("{base}/{{id}}/get-item"))
                .or_default()
                .insert(
                    "post".to_string(),
                    serde_json::json!({
                        "operationId": format!("get{schema_name}"),
                        "summary": format!("Get {tag_name}"),
                        "description": format!("Endpoint to retrieve a single {tag_name} by ID"),
                        "tags": [tag_name],
                        "parameters": [{
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "description": format!("ID of the {tag_name} to retrieve"),
                            "schema": { "type": "string", "format": "uuid" }
                        }],
                        "requestBody": {
                            "required": false,
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") },
                                            "readableColumnsOnly": { "$ref": "#/components/schemas/ReadableColumnsOnly" }
                                        }
                                    }
                                }
                            }
                        },
                        "responses": resp_item
                    }),
                );
        }

        if can_create {
            let created_ref = if has_shown_once {
                format!("#/components/schemas/{schema_name}CreatedSchema")
            } else {
                format!("#/components/schemas/{schema_name}ReadSchema")
            };
            let create_desc = if has_shown_once {
                format!(
                    "Endpoint to create a new {tag_name}. Its answer is the only one that holds {}: keep it from there. OneUptime keeps only its hash.",
                    shown_once_cols.join(", ")
                )
            } else {
                format!("Endpoint to create a new {tag_name}")
            };
            let mut resp_create = standard_error_responses(false);
            resp_create.insert(
                "201".to_string(),
                serde_json::json!({
                    "description": "Created successfully",
                    "headers": {
                        "X-OneUptime-Fields-Left-Out": {
                            "description": "The fields of the request the create left out because only OneUptime writes them, each by the name it was sent under, joined by a comma: the new record has OneUptime's value of each. Sent only when the create left one out.",
                            "schema": { "type": "string", "example": "createdByUserId, lastRollupAt" }
                        }
                    },
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": created_ref } } } } }
                }),
            );
            paths.entry(base.clone()).or_default().insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("create{schema_name}"),
                    "summary": format!("Create {tag_name}"),
                    "description": create_desc,
                    "tags": [tag_name],
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "type": "object", "required": ["data"], "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}CreateSchema") } } } } }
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
                    "description": "Updated successfully",
                    "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}ReadSchema") } } } } }
                }),
            );
            let update_desc = if editable_m2m_lists.is_empty() {
                format!("Endpoint to update an existing {tag_name}")
            } else {
                format!("Endpoint to update an existing {tag_name}. To add single entries to a list of related records, or take them off, without sending the whole list, send them in addToList and removeFromList, by the list's field: only those entries change, so one OneUptime adds at the same moment stays. A list is named in data or in these, not both.")
            };
            paths
                .entry(format!("{base}/{{id}}"))
                .or_default()
                .insert(
                    "put".to_string(),
                    serde_json::json!({
                        "operationId": format!("update{schema_name}"),
                        "summary": format!("Update {tag_name}"),
                        "description": update_desc,
                        "tags": [tag_name],
                        "parameters": [{
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "description": format!("ID of the {tag_name} to update"),
                            "schema": { "type": "string", "format": "uuid" }
                        }],
                        "requestBody": {
                            "required": true,
                            "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}UpdateSchema") }, "addToList": { "type": "object" }, "removeFromList": { "type": "object" } } } } }
                        },
                        "responses": resp_upd
                    }),
                );
        }

        if can_delete {
            let mut resp_del = standard_error_responses(true);
            resp_del.insert(
                "200".to_string(),
                serde_json::json!({ "description": "Deleted successfully" }),
            );
            let mut delete_op = serde_json::json!({
                "operationId": format!("delete{schema_name}"),
                "summary": format!("Delete {tag_name}"),
                "description": format!("Endpoint to delete an existing {tag_name} by ID"),
                "tags": [tag_name],
                "parameters": [{
                    "name": "id",
                    "in": "path",
                    "required": true,
                    "description": format!("ID of the {tag_name} to delete"),
                    "schema": { "type": "string", "format": "uuid" }
                }],
                "responses": resp_del
            });
            if let Some(delete_body) = delete_choices_request_body(schema_name) {
                delete_op["requestBody"] = delete_body;
            }
            paths
                .entry(format!("{base}/{{id}}"))
                .or_default()
                .insert("delete".to_string(), delete_op);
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

    tags.sort_by(|a, b| {
        let a_key = (
            a.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            a.get("x-oneuptime-table")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        let b_key = (
            b.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            b.get("x-oneuptime-table")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        a_key.cmp(&b_key)
    });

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
    let (info_title, info_description) = match &options.groups {
        Some(groups) if !groups.is_empty() => {
            let joined = groups.iter().cloned().collect::<Vec<_>>().join(", ");
            (
                format!("OneUptime OpenAPI Specification ({joined})"),
                format!("Scoped OpenAPI specification for OneUptime covering the {joined} resource group(s). Pass ?group=<name> to filter or omit it for the complete specification."),
            )
        }
        _ => (
            "OneUptime OpenAPI Specification".to_string(),
            "OpenAPI specification for OneUptime. This document describes the API endpoints, request and response formats, and other details necessary for developers to interact with the OneUptime API.".to_string(),
        ),
    };
    root.insert(
        "info".to_string(),
        serde_json::json!({
            "title": info_title,
            "version": options.api_version,
            "description": info_description
        }),
    );
    root.insert(
        "servers".to_string(),
        serde_json::json!([{ "url": options.server_url, "description": "API Server" }]),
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
                    "name": "APIKey",
                    "description": "API key for authentication. Required for all API requests."
                }
            },
            "schemas": schemas_map,
            "responses": responses_map
        }),
    );

    let document = serde_json::Value::Object(root);
    let json_vec = serde_json::to_vec(&document).map_err(encoding_error)?;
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
    let schema_name = table.table_name;
    let tag_name = if !table.singular_name.is_empty() {
        table.singular_name
    } else {
        table.table_name
    };
    let base = normalize_crud_path(raw_base);
    tags.push(serde_json::json!({
        "name": tag_name,
        "description": format!("API endpoints for {tag_name}"),
        "x-oneuptime-table": table.table_name,
        "x-oneuptime-telemetry": true,
        "x-oneuptime-group": "telemetry"
    }));
    let mut props = serde_json::Map::new();
    let mut query_props = serde_json::Map::new();
    let mut select_props = serde_json::Map::new();
    let mut sort_props = serde_json::Map::new();
    let mut group_by_props = serde_json::Map::new();
    for col in table.columns() {
        props.insert(col.key.to_string(), ch_column_schema(col, version));
        query_props.insert(
            col.key.to_string(),
            serde_json::json!({ "$ref": ch_query_filter_ref(col) }),
        );
        select_props.insert(
            col.key.to_string(),
            serde_json::json!({ "type": "boolean" }),
        );
        sort_props.insert(
            col.key.to_string(),
            serde_json::json!({ "$ref": "#/components/schemas/SortOrder" }),
        );
        group_by_props.insert(
            col.key.to_string(),
            serde_json::json!({ "type": "boolean" }),
        );
    }
    schemas.insert(
        schema_name.to_string(),
        serde_json::json!({
            "type": "object",
            "x-oneuptime-telemetry": true,
            "properties": props
        }),
    );
    schemas.insert(
        format!("{schema_name}ReadSchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Read schema for {schema_name}"),
            "x-oneuptime-telemetry": true,
            "properties": props
        }),
    );
    schemas.insert(
        format!("{schema_name}QuerySchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Query filter schema for {schema_name}."),
            "properties": query_props
        }),
    );
    schemas.insert(
        format!("{schema_name}SelectSchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Select fields schema for {schema_name}."),
            "properties": select_props
        }),
    );
    schemas.insert(
        format!("{schema_name}SortSchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Sort schema for {schema_name}."),
            "properties": sort_props
        }),
    );
    schemas.insert(
        format!("{schema_name}GroupBySchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Group-by fields schema for {schema_name}."),
            "properties": group_by_props
        }),
    );

    let mut resp_list = standard_error_responses(false);
    resp_list.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Successful response",
            "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "type": "array", "items": { "$ref": format!("#/components/schemas/{schema_name}") } }, "count": { "type": "integer" } } } } }
        }),
    );
    paths.entry(format!("{base}/get-list")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("list{schema_name}"),
            "summary": format!("List {tag_name}"),
            "description": format!("Endpoint to list all {tag_name} items"),
            "tags": [tag_name],
            "x-oneuptime-telemetry": true,
            "requestBody": {
                "required": false,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": {
                                "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") },
                                "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") },
                                "sort": { "$ref": format!("#/components/schemas/{schema_name}SortSchema") },
                                "groupBy": { "$ref": format!("#/components/schemas/{schema_name}GroupBySchema") },
                                "limit": { "$ref": "#/components/schemas/ListLimit" },
                                "skip": { "$ref": "#/components/schemas/ListSkip" }
                            }
                        }
                    }
                }
            },
            "responses": resp_list
        }),
    );
    let mut resp_count = standard_error_responses(false);
    resp_count.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Successful response",
            "content": { "application/json": { "schema": { "type": "object", "properties": { "count": { "type": "integer" } } } } }
        }),
    );
    paths.entry(format!("{base}/count")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("count{schema_name}"),
            "summary": format!("Count {tag_name}"),
            "description": format!("Endpoint to count {tag_name} items"),
            "tags": [tag_name],
            "x-oneuptime-telemetry": true,
            "requestBody": {
                "required": false,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": {
                                "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") }
                            }
                        }
                    }
                }
            },
            "responses": resp_count
        }),
    );
    if !should_exclude_api_for_permissions(table.read_permissions()) {
        let mut resp_item = standard_error_responses(true);
        resp_item.insert(
            "200".to_string(),
            serde_json::json!({
                "description": "Successful response",
                "content": { "application/json": { "schema": { "type": "object", "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}") } } } } }
            }),
        );
        paths
            .entry(format!("{base}/{{id}}/get-item"))
            .or_default()
            .insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("get{schema_name}"),
                    "summary": format!("Get {tag_name}"),
                    "description": format!("Endpoint to retrieve a single {tag_name} by ID"),
                    "tags": [tag_name],
                    "x-oneuptime-telemetry": true,
                    "parameters": [{
                        "name": "id",
                        "in": "path",
                        "required": true,
                        "description": format!("ID of the {tag_name} to retrieve"),
                        "schema": { "type": "string", "format": "uuid" }
                    }],
                    "requestBody": {
                        "required": false,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") }
                                    }
                                }
                            }
                        }
                    },
                    "responses": resp_item
                }),
            );
    }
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
                .eviction_listener(|_k, _v, cause| match cause {
                    RemovalCause::Size => {
                        count_cache_eviction(CacheTier::MemoryLru, EvictionReason::Capacity, 1);
                    }
                    RemovalCause::Expired => {
                        count_cache_eviction(CacheTier::MemoryLru, EvictionReason::Ttl, 1);
                    }
                    RemovalCause::Explicit | RemovalCause::Replaced => {}
                })
                .build(),
        }
    }

    fn get_or_build(
        &self,
        groups: Option<BTreeSet<String>>,
        version_override: Option<OpenApiVersion>,
    ) -> Result<Arc<CachedSpecEntry>, OpenApiError> {
        let version = version_override.unwrap_or(self.spec_version);
        let group_key = match &groups {
            None => "*".to_string(),
            Some(set) => set.iter().cloned().collect::<Vec<_>>().join(","),
        };
        let cache_key = if version == self.spec_version {
            group_key
        } else {
            format!("{}|{}", version.as_str(), group_key)
        };
        if let Some(hit) = self.cache.get(&cache_key) {
            count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
            return Ok(hit);
        }
        count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Miss, 1);
        let generated = generate_openapi_spec(&OpenApiBuildOptions {
            version,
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
    version: Option<String>,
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
            Json(serde_json::json!({
                "error": "The OpenAPI specification is served as JSON only. Ask for it without ?output-type=csv."
            })),
        )
            .into_response();
    }

    let version_override = match q.version.as_deref().map(str::trim) {
        None | Some("") => None,
        Some("3.0" | "3.0.0") => Some(OpenApiVersion::V3_0),
        Some("3.1" | "3.1.0") => Some(OpenApiVersion::V3_1),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("Unsupported OpenAPI version '{other}'. Supported versions are 3.0 and 3.1.")
                })),
            )
                .into_response();
        }
    };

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

    let entry = match state.get_or_build(groups, version_override) {
        Ok(e) => e,
        Err(err) => return openapi_error_response(&err),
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
    resp_headers.extend(
        HeaderValue::from_str(&entry.etag)
            .ok()
            .map(|etag| (header::ETAG, etag)),
    );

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

    gunzip(&entry.gzip)
        .map(|raw_json| (StatusCode::OK, resp_headers, Body::from(raw_json)).into_response())
        .unwrap_or_else(|err| openapi_error_response(&err))
}

/// The answer to a spec that could not be built: 400 for an unknown `?group=`, 500 otherwise.
fn openapi_error_response(err: &OpenApiError) -> Response {
    let (status, message) = match err {
        OpenApiError::UnknownGroup(g) => {
            let valid = API_RESOURCE_CATEGORIES.join(", ");
            (
                StatusCode::BAD_REQUEST,
                format!("Unknown OpenAPI spec group: {g}. Choose one or more of: {valid}."),
            )
        }
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    };
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn shape(t: ColumnOpenApiType) -> (&'static str, Option<&'static str>, Option<&'static str>) {
        (t.base_type, t.format, t.oneuptime_type)
    }

    #[test]
    fn postgres_columns_are_typed_by_their_table_column_type_value() {
        // Every column type the models use, by its value (not Common's enum key).
        for (column_type, expected) in [
            ("Object ID", ("string", Some("uuid"), None)),
            ("Boolean", ("boolean", None, None)),
            ("Small Number", ("integer", None, None)),
            ("Small Positive Number", ("integer", None, None)),
            ("Number", ("number", None, None)),
            ("Positive Number", ("number", None, None)),
            ("Big Number", ("number", None, None)),
            ("Big Positive Number", ("number", None, None)),
            ("Date", ("string", Some("date-time"), Some("DateTime"))),
            ("Email", ("string", Some("email"), None)),
            ("Phone", ("string", None, Some("Phone"))),
            ("Monitor Steps", ("object", None, Some("MonitorSteps"))),
            ("Permission", ("string", None, Some("Permission"))),
            ("JSON", ("object", None, None)),
            ("Long Text", ("string", None, None)),
            ("Hashed String", ("string", None, None)),
        ] {
            assert_eq!(
                shape(pg_column_openapi_type(Some(column_type), "varchar")),
                expected,
                "{column_type}"
            );
        }
        // Without a column type, the SQL type decides.
        for (sql_type, expected) in [
            ("uuid", ("string", Some("uuid"), None)),
            ("bool", ("boolean", None, None)),
            ("int2", ("integer", None, None)),
            ("bigint", ("number", None, None)),
            (
                "timestamptz",
                ("string", Some("date-time"), Some("DateTime")),
            ),
            ("jsonb", ("object", None, None)),
            ("tsvector", ("string", None, None)),
        ] {
            assert_eq!(
                shape(pg_column_openapi_type(None, sql_type)),
                expected,
                "{sql_type}"
            );
        }
        let entity_array = pg_column_openapi_type(Some("Entity Array"), "uuid");
        assert_eq!(entity_array.base_type, "array");
        assert_eq!(entity_array.items, Some(("string", Some("uuid"))));
    }

    #[test]
    fn clickhouse_columns_are_typed_by_their_table_column_type_value() {
        for (column_type, expected, items) in [
            ("Object ID", ("string", Some("uuid"), None), None),
            ("Text", ("string", None, None), None),
            ("Number", ("number", None, None), None),
            ("Long Number", ("number", None, None), None),
            ("Big Number", ("number", None, None), None),
            ("Decimal", ("number", None, None), None),
            ("UInt8", ("number", None, None), None),
            ("UInt64", ("number", None, None), None),
            ("Boolean", ("boolean", None, None), None),
            (
                "Date",
                ("string", Some("date-time"), Some("DateTime")),
                None,
            ),
            (
                "DateTime64",
                ("string", Some("date-time"), Some("DateTime")),
                None,
            ),
            ("JSON", ("object", None, None), None),
            ("Map(String, String)", ("object", None, None), None),
            ("JSON Array", ("array", None, None), Some(("object", None))),
            (
                "Array of Numbers",
                ("array", None, None),
                Some(("number", None)),
            ),
            (
                "Array of Decimals",
                ("array", None, None),
                Some(("number", None)),
            ),
            (
                "Array of Big Numbers",
                ("array", None, None),
                Some(("number", None)),
            ),
            (
                "Array of Text",
                ("array", None, None),
                Some(("string", None)),
            ),
            ("AggregateFunction", ("string", None, None), None),
        ] {
            let mapped = ch_column_openapi_type(column_type);
            assert_eq!(shape(mapped), expected, "{column_type}");
            assert_eq!(mapped.items, items, "{column_type}");
        }
    }

    #[test]
    fn column_schemas_write_items_formats_and_nullability_per_version() {
        assert_eq!(
            Value::Object(
                pg_column_openapi_type(Some("Entity Array"), "uuid")
                    .schema(OpenApiVersion::V3_1, true)
            ),
            json!({ "type": ["array", "null"], "items": { "type": "string", "format": "uuid" } })
        );
        assert_eq!(
            Value::Object(ch_column_openapi_type("DateTime64").schema(OpenApiVersion::V3_0, true)),
            json!({
                "type": "string",
                "nullable": true,
                "format": "date-time",
                "x-oneuptime-type": "DateTime"
            })
        );
        assert_eq!(
            Value::Object(
                ch_column_openapi_type("Array of Text").schema(OpenApiVersion::V3_1, false)
            ),
            json!({ "type": "array", "items": { "type": "string" } })
        );
    }

    #[test]
    fn the_spec_types_columns_faithfully_and_serves_analytics_models_under_api() -> TestResult {
        let spec = generate_openapi_spec(&OpenApiBuildOptions {
            version: OpenApiVersion::V3_1,
            ..OpenApiBuildOptions::default()
        })?;
        let schemas = &spec.document["components"]["schemas"];
        let paths = spec.document["paths"].as_object().ok_or("paths")?;

        // A model's columns, by their declared types. The database holds a list place NOT NULL,
        // so no read of one is ever null.
        assert_eq!(
            schemas["AlertSeverity"]["properties"]["order"]["type"],
            json!("integer")
        );
        assert_eq!(
            schemas["DataAsset"]["properties"]["rowCount"]["type"],
            json!(["number", "null"])
        );
        assert_eq!(
            schemas["Monitor"]["properties"]["monitorSteps"]["x-oneuptime-type"],
            json!("MonitorSteps")
        );
        assert_eq!(
            schemas["Incident"]["properties"]["projectId"]["format"],
            json!("uuid")
        );

        // ClickHouse models: typed columns, served under `/api` as the backend mounts them.
        assert_eq!(
            schemas["LogItemV3"]["properties"]["time"]["format"],
            json!("date-time")
        );
        assert_eq!(
            schemas["LogItemV3"]["properties"]["attributes"]["type"],
            json!("object")
        );
        assert_eq!(
            schemas["LogItemV3"]["properties"]["attributeKeys"]["items"],
            json!({ "type": "string" })
        );
        assert!(paths.contains_key("/logs/get-list"));
        assert!(paths.contains_key("/logs/count"));
        assert!(paths.contains_key("/logs/{id}/get-item"));
        assert!(paths
            .keys()
            .all(|path| path.starts_with('/') && !path.starts_with("/api/")));
        assert_eq!(normalize_crud_path("/incident"), "/incident");
        assert_eq!(normalize_crud_path("incident"), "/incident");

        // Scoped to telemetry: the ClickHouse models, and no Postgres model outside the group.
        let telemetry = generate_openapi_spec(&OpenApiBuildOptions {
            groups: Some(BTreeSet::from(["telemetry".to_string()])),
            ..OpenApiBuildOptions::default()
        })?;
        assert_eq!(telemetry.ch_model_count, spec.ch_model_count);
        assert!(telemetry.pg_model_count < spec.pg_model_count);
        Ok(())
    }

    #[test]
    fn budget_and_encoding_failures_are_reported() -> TestResult {
        let oversized = GeneratedOpenApiSpec {
            document: Value::Null,
            json_bytes: Bytes::from_static(b"{}"),
            gzip_bytes: Bytes::from(vec![0u8; OPENAPI_MAX_GZIP_BYTES + 1]),
            json_sha256: String::new(),
            gzip_sha256: String::new(),
            pg_model_count: 0,
            ch_model_count: 0,
        };
        let err = oversized.check_budget().err().ok_or("over budget")?;
        assert_eq!(
            err,
            OpenApiError::BudgetExceeded {
                json_bytes: 2,
                max_json: OPENAPI_MAX_JSON_BYTES,
                gzip_bytes: OPENAPI_MAX_GZIP_BYTES + 1,
                max_gzip: OPENAPI_MAX_GZIP_BYTES,
            }
        );
        assert!(err.to_string().contains("exceeded budget"));

        // A writer that refuses bytes fails the write, or (with nothing to write) the finish.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("spec.json.gz");
        std::fs::write(&path, b"")?;
        let read_only = || std::fs::File::open(&path);
        assert!(matches!(
            gzip_into(read_only()?, b"{}"),
            Err(OpenApiError::Encoding(_))
        ));
        assert!(matches!(
            gzip_into(read_only()?, b""),
            Err(OpenApiError::Encoding(_))
        ));
        assert_eq!(gunzip(&deterministic_gzip(b"{}")?)?, b"{}");
        assert!(matches!(
            gunzip(b"not gzip"),
            Err(OpenApiError::Encoding(_))
        ));
        Ok(())
    }

    async fn get(
        router: &Router,
        uri: &str,
        gzip: bool,
    ) -> Result<Response, Box<dyn std::error::Error>> {
        let mut request = axum::http::Request::builder().uri(uri);
        if gzip {
            request = request.header(header::ACCEPT_ENCODING, "gzip");
        }
        Ok(router.clone().oneshot(request.body(Body::empty())?).await?)
    }

    #[tokio::test]
    async fn the_handler_serves_every_group_when_none_is_named_and_maps_errors() -> TestResult {
        let state = Arc::new(OpenApiHttpState::new(
            "18.8.0",
            "https://oneuptime.example",
            OpenApiVersion::V3_1,
        ));
        let debug = format!("{state:?}");
        assert!(debug.contains("https://oneuptime.example"));
        assert!(!debug.contains("cache"));
        let router = Arc::clone(&state).into_router();

        let all = get(&router, "/api/openapi/spec", true).await?;
        assert_eq!(all.status(), StatusCode::OK);
        assert_eq!(all.headers()[header::CONTENT_ENCODING], "gzip");
        let etag = all.headers()[header::ETAG].clone();

        // An empty group list is no group: the whole spec, from the cache, as plain JSON.
        let blank = get(&router, "/api/openapi/spec?group=%20,", false).await?;
        assert_eq!(blank.status(), StatusCode::OK);
        assert_eq!(blank.headers()[header::ETAG], etag);
        let body = blank.into_body().collect().await?.to_bytes();
        let document: Value = serde_json::from_slice(&body)?;
        assert_eq!(document["servers"][0]["url"], "https://oneuptime.example");
        assert!(document["paths"]["/logs/get-list"].is_object());

        // A cached spec that no longer decompresses answers 500, not a broken body.
        state.cache.insert(
            "*".to_string(),
            Arc::new(CachedSpecEntry {
                gzip: Bytes::from_static(b"not gzip"),
                etag: "\"corrupt\"".to_string(),
            }),
        );
        let corrupt = get(&router, "/api/openapi/spec", false).await?;
        assert_eq!(corrupt.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let expected_unknown_group = format!(
            "Unknown OpenAPI spec group: nope. Choose one or more of: {}.",
            API_RESOURCE_CATEGORIES.join(", ")
        );
        for (err, status, message) in [
            (
                OpenApiError::UnknownGroup("nope".to_string()),
                StatusCode::BAD_REQUEST,
                expected_unknown_group.as_str(),
            ),
            (
                OpenApiError::Encoding("boom".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
                "OpenAPI encoding error: boom",
            ),
        ] {
            let response = openapi_error_response(&err);
            assert_eq!(response.status(), status);
            let body = response.into_body().collect().await?.to_bytes();
            assert_eq!(
                serde_json::from_slice::<Value>(&body)?,
                json!({ "error": message })
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn openapi_3_1_and_3_0_determinism_budget_operators_and_http_handler() -> TestResult {
        // 1. Byte-for-byte determinism across two independent full OpenAPI 3.1 runs
        let opts_31 = OpenApiBuildOptions {
            version: OpenApiVersion::V3_1,
            api_version: "18.8.0".to_string(),
            server_url: "https://oneuptime.com".to_string(),
            groups: None,
        };
        let run_a = generate_openapi_spec(&opts_31)?;
        let run_b = generate_openapi_spec(&opts_31)?;
        assert_eq!(run_a.json_sha256, run_b.json_sha256);
        assert_eq!(run_a.gzip_sha256, run_b.gzip_sha256);
        assert_eq!(run_a.json_bytes, run_b.json_bytes);
        assert_eq!(run_a.gzip_bytes, run_b.gzip_bytes);
        assert!(
            run_a.pg_model_count > 50,
            "expected full Schema-IR PG models"
        );
        assert!(
            run_a.ch_model_count > 0,
            "expected ClickHouse telemetry models"
        );
        assert!(run_a.json_bytes.len() <= OPENAPI_MAX_JSON_BYTES);
        assert!(run_a.gzip_bytes.len() <= OPENAPI_MAX_GZIP_BYTES);
        // Verify gzip deterministic header bytes: mtime bytes [4..8] == 0, OS byte [9] == 3 (Unix)
        assert_eq!(&run_a.gzip_bytes[4..8], &[0, 0, 0, 0]);
        assert_eq!(run_a.gzip_bytes[9], 3);
        assert_eq!(run_a.document["openapi"], "3.1.0");
        assert_eq!(
            run_a.document["components"]["securitySchemes"]["ApiKey"]["name"],
            "APIKey"
        );
        assert!(run_a.document["components"]["schemas"]["Base__id"].is_object());
        assert!(run_a.document["components"]["responses"]["BadRequest"].is_object());

        // 2. OpenAPI 3.0.0 parity mode emits `"nullable": true`
        let opts_30 = OpenApiBuildOptions {
            version: OpenApiVersion::V3_0,
            ..opts_31.clone()
        };
        let spec_30 = generate_openapi_spec(&opts_30)?;
        assert_eq!(spec_30.document["openapi"], "3.0.0");
        assert!(spec_30.document.get("jsonSchemaDialect").is_none());
        let json_30_str = String::from_utf8(spec_30.json_bytes.to_vec())?;
        assert!(json_30_str.contains("\"nullable\":true"));

        // 3. Query operator matrix, keyed by TableColumnType values as ou-schema-ir holds them
        //    (Entity Array MUST NOT include NotEqual!)
        assert_eq!(
            QueryOperatorFamily::for_column_type(Some("Monitor Steps")).operators(),
            &["IsNull", "NotNull"]
        );
        for text in [
            None,
            Some("Text"),
            Some("Long Text"),
            Some("Very Long Text"),
        ] {
            assert_eq!(
                QueryOperatorFamily::for_column_type(text),
                QueryOperatorFamily::Text
            );
        }
        assert!(QueryOperatorFamily::for_column_type(Some("Text"))
            .operators()
            .contains(&"Search"));
        for range in [
            "Number",
            "Positive Number",
            "Small Number",
            "Small Positive Number",
            "Big Number",
            "Big Positive Number",
            "Date",
        ] {
            assert!(QueryOperatorFamily::for_column_type(Some(range))
                .operators()
                .contains(&"InBetween"));
        }
        for id in ["Object ID", "Email", "Phone", "Hashed String", "Slug"] {
            assert_eq!(
                QueryOperatorFamily::for_column_type(Some(id)),
                QueryOperatorFamily::Id
            );
        }
        assert!(QueryOperatorFamily::for_column_type(Some("Object ID"))
            .operators()
            .contains(&"Includes"));
        assert!(QueryOperatorFamily::for_column_type(Some("JSON"))
            .operators()
            .contains(&"Search"));
        assert!(QueryOperatorFamily::for_column_type(Some("Boolean"))
            .operators()
            .contains(&"EqualToOrNull"));
        let entity_ops = QueryOperatorFamily::for_column_type(Some("Entity Array")).operators();
        assert!(entity_ops.contains(&"Includes"));
        assert!(!entity_ops.contains(&"NotEqual"));

        // 4. Permission filter & category mapping across all 21 API_RESOURCE_CATEGORIES
        assert_eq!(API_RESOURCE_CATEGORIES.len(), 21);
        assert!(should_exclude_api_for_permissions(&[]));
        assert!(should_exclude_api_for_permissions(&[
            "Public",
            "CurrentUser"
        ]));
        assert!(!should_exclude_api_for_permissions(&["ProjectOwner"]));
        for (tbl, is_tel, expected) in [
            ("Log", true, "telemetry"),
            ("Incident", false, "incidents"),
            ("Alert", false, "alerts"),
            ("Monitor", false, "monitors"),
            ("OnCallDutyPolicy", false, "on-call"),
            ("StatusPage", false, "status-pages"),
            ("Slo", false, "slos"),
            ("Service", false, "services"),
            ("KubernetesCluster", false, "kubernetes"),
            ("CloudCost", false, "billing"),
            ("CloudAccount", false, "cloud"),
            ("Workflow", false, "workflows"),
            ("DataSecurityRule", false, "data-security"),
            ("DataObservabilityCheck", false, "data-observability"),
            ("SecurityScan", false, "security"),
            ("AiAgent", false, "ai"),
            ("TeamMember", false, "teams"),
            ("ServerMonitor", false, "infrastructure"),
            ("Project", false, "project"),
            ("Label", false, "core"),
        ] {
            assert_eq!(category_for_table(tbl, is_tel), expected);
        }

        // Invalid group returns UnknownGroup
        let bad_group = generate_openapi_spec(&OpenApiBuildOptions {
            groups: Some(BTreeSet::from(["nonexistent-group".to_string()])),
            ..opts_31
        });
        assert!(matches!(bad_group, Err(OpenApiError::UnknownGroup(_))));

        // 5. Live HTTP handler `GET /api/openapi/spec`: CSV 400, bad group 400, gzip + ETag + 304, plain JSON gunzip
        let http_state = Arc::new(OpenApiHttpState::new(
            "18.8.0",
            "https://api.acme.test",
            OpenApiVersion::V3_1,
        ));
        let app = http_state.into_router();

        assert_eq!(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/openapi/spec?output-type=csv")
                        .body(Body::empty())?
                )
                .await?
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/openapi/spec?group=bogus")
                        .body(Body::empty())?
                )
                .await?
                .status(),
            StatusCode::BAD_REQUEST
        );

        let r_gz = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=incidents,monitors")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(r_gz.status(), StatusCode::OK);
        assert_eq!(
            r_gz.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        let etag = r_gz
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .ok_or("etag")?
            .to_string();
        let r_304 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=incidents,monitors")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(r_304.status(), StatusCode::NOT_MODIFIED);

        let r_plain = app
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=incidents")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(r_plain.status(), StatusCode::OK);
        let plain_bytes = r_plain.into_body().collect().await?.to_bytes();
        let plain_val: serde_json::Value = serde_json::from_slice(&plain_bytes)?;
        assert_eq!(plain_val["servers"][0]["url"], "https://api.acme.test");

        let gz_check = deterministic_gzip(b"deterministic")?;
        assert_eq!(
            sha256_hex(&gz_check),
            sha256_hex(&deterministic_gzip(b"deterministic")?)
        );
        Ok(())
    }

    #[test]
    fn tags_relations_secrets_required_and_m2m_match_terraform_parser_contract() -> TestResult {
        let spec = generate_openapi_spec(&OpenApiBuildOptions {
            version: OpenApiVersion::V3_1,
            ..OpenApiBuildOptions::default()
        })?;
        let tags = spec.document["tags"].as_array().ok_or("tags")?;
        let paths = spec.document["paths"].as_object().ok_or("paths")?;
        let schemas = &spec.document["components"]["schemas"];

        let find_tag = |table: &str| {
            tags.iter()
                .find(|t| t["x-oneuptime-table"].as_str() == Some(table))
        };

        // 1. Tag names use kept API singular names (not table_name), keeping
        //    StatusPageSubscriberNotificationTemplate and its status-page link distinct!
        let tmpl = find_tag("StatusPageSubscriberNotificationTemplate")
            .ok_or("missing StatusPageSubscriberNotificationTemplate tag")?;
        assert_eq!(tmpl["name"], "Subscriber Notification Template");
        assert!(tmpl.get("x-former-names").is_none());

        let link = find_tag("StatusPageSubscriberNotificationTemplateStatusPage")
            .ok_or("missing StatusPageSubscriberNotificationTemplateStatusPage tag")?;
        assert_eq!(link["name"], "Status Page Subscriber Notification Template");
        assert_eq!(
            link["x-former-names"],
            json!(["Subscriber Notification Template"])
        );

        // Operation tags match tags[].name while operationIds and schema refs stay table_name.
        let tmpl_create = &paths["/status-page-subscriber-notification-template"]["post"];
        assert_eq!(
            tmpl_create["operationId"],
            "createStatusPageSubscriberNotificationTemplate"
        );
        assert_eq!(
            tmpl_create["tags"],
            json!(["Subscriber Notification Template"])
        );

        let link_create =
            &paths["/status-page-subscriber-notification-template-status-page"]["post"];
        assert_eq!(
            link_create["operationId"],
            "createStatusPageSubscriberNotificationTemplateStatusPage"
        );
        assert_eq!(
            link_create["tags"],
            json!(["Status Page Subscriber Notification Template"])
        );

        // Relation tag on the link points at the template's singular tag, not its table name.
        assert_eq!(
            schemas["StatusPageSubscriberNotificationTemplateStatusPageCreateSchema"]["properties"]
                ["statusPageSubscriberNotificationTemplateId"]["x-oneuptime-relation"],
            json!({
                "tag": "Subscriber Notification Template",
                "tableName": "StatusPageSubscriberNotificationTemplate"
            })
        );

        // 2. Preserved ModelApiName singular names & x-former-names.
        let schedule = find_tag("OnCallDutyPolicySchedule").ok_or("missing schedule tag")?;
        assert_eq!(schedule["name"], "On-Call Policy Schedule");
        let rule_user =
            find_tag("OnCallDutyPolicyEscalationRuleUser").ok_or("missing rule user tag")?;
        assert_eq!(rule_user["name"], "User's On-Call Duty Escalation Rule");
        let ai_rule = find_tag("AutoRemediationRule").ok_or("missing AutoRemediationRule tag")?;
        assert_eq!(ai_rule["name"], "AI Rule");
        assert_eq!(ai_rule["x-former-names"], json!(["Auto Remediation Rule"]));

        // ClickHouse telemetry tags use singular_name (`Log`), while schema & operationId use table_name (`LogItemV3`).
        let log_tag = find_tag("LogItemV3").ok_or("missing LogItemV3 tag")?;
        assert_eq!(log_tag["name"], "Log");
        assert_eq!(log_tag["x-oneuptime-telemetry"], true);
        assert_eq!(paths["/logs/get-list"]["post"]["tags"], json!(["Log"]));
        assert_eq!(
            paths["/logs/get-list"]["post"]["operationId"],
            "listLogItemV3"
        );

        // 3. Read permission filtering, encrypted/hashed secrets, changes-only-with, volatile Base_updatedAt.
        assert!(
            schemas["MonitorSecret"]["properties"]
                .get("secretValue")
                .is_none(),
            "write-only secretValue must not appear in read schema"
        );
        let secret_val = &schemas["MonitorSecretCreateSchema"]["properties"]["secretValue"];
        assert_eq!(secret_val["x-oneuptime-secret"], true);
        assert_eq!(secret_val["format"], "password");
        assert_eq!(
            schemas["MonitorSecretCreateSchema"]["properties"]["secretType"]
                ["x-oneuptime-changes-only-with"],
            "secretValue"
        );
        assert_eq!(
            schemas["ApiKeyCreatedSchema"]["properties"]["apiKey"]["x-oneuptime-secret"],
            true
        );
        assert_eq!(
            schemas["ApiKeyCreatedSchema"]["properties"]["apiKey"]["x-oneuptime-shown-once"],
            true
        );
        assert!(schemas["ApiKey"]["properties"].get("apiKey").is_none());
        assert!(schemas["Monitor"]["properties"]
            .get("incomingRequestSecretKeyHash")
            .is_none());
        assert_eq!(schemas["Base_updatedAt"]["x-oneuptime-volatile"], true);

        // 4. CreateSchema.required omits default_value columns, Slug columns, projectId, and server-defaulted states.
        let monitor_required = schemas["MonitorCreateSchema"]["required"]
            .as_array()
            .ok_or("MonitorCreateSchema.required")?;
        let monitor_req_names: Vec<&str> =
            monitor_required.iter().filter_map(Value::as_str).collect();
        assert!(monitor_req_names.contains(&"name"));
        assert!(monitor_req_names.contains(&"monitorType"));
        for optional_col in [
            "projectId",
            "slug",
            "isArchived",
            "disableActiveMonitoring",
            "currentMonitorStatusId",
        ] {
            assert!(
                !monitor_req_names.contains(&optional_col),
                "MonitorCreateSchema.required must not include {optional_col}"
            );
        }

        // 5. Many-to-many EntityArray relations (e.g. Monitor.labels) emitted as object arrays with _id & shared server-owned.
        let monitor_labels = &schemas["MonitorCreateSchema"]["properties"]["labels"];
        assert_eq!(monitor_labels["type"], json!(["array", "null"]));
        assert_eq!(monitor_labels["items"]["type"], "object");
        assert_eq!(
            monitor_labels["items"]["properties"]["_id"]["format"],
            "uuid"
        );
        assert_eq!(
            monitor_labels["x-oneuptime-relation"],
            json!({ "tag": "Label", "tableName": "Label" })
        );
        assert_eq!(monitor_labels["x-oneuptime-server-owned"], "shared");

        // Read-only many-to-many (ServiceLevelObjective.autoAddedMonitors) appears in read schema only.
        assert!(schemas["ServiceLevelObjective"]["properties"]
            .get("autoAddedMonitors")
            .is_some());
        assert!(schemas["ServiceLevelObjectiveCreateSchema"]["properties"]
            .get("autoAddedMonitors")
            .is_none());

        // 6. Drag-ordered list metadata (`x-oneuptime-list-order`) and human tag descriptions.
        let incident_state = find_tag("IncidentState").ok_or("missing IncidentState tag")?;
        assert_eq!(incident_state["x-oneuptime-list-order"]["column"], "order");
        assert_eq!(
            incident_state["x-oneuptime-list-order"]["insertsAbove"],
            "resolved state"
        );
        assert_eq!(
            incident_state["x-oneuptime-list-order"]["keepsInOrder"],
            json!(["created state", "acknowledged state", "resolved state"])
        );
        assert!(
            incident_state["description"]
                .as_str()
                .is_some_and(|d| !d.ends_with(" API")),
            "tag description should come from table_description"
        );

        // 7. Volatile telemetry timestamps, readOnly, defaults (scalar only, never JSON), allowedValues enums,
        //    base-model merged column ACLs (RuleBaseModel & OnCallRuleBaseModel), and column descriptions.
        for col_name in [
            "telemetryMonitorLastMonitorAt",
            "telemetryMonitorNextMonitorAt",
        ] {
            let prop = &schemas["Monitor"]["properties"][col_name];
            assert_eq!(prop["x-oneuptime-volatile"], true);
            assert_eq!(prop["readOnly"], true);
            assert!(schemas["MonitorCreateSchema"]["properties"]
                .get(col_name)
                .is_none());
        }
        assert_eq!(
            schemas["ProjectCallSMSConfigCreateSchema"]["properties"]["isProjectDefault"]
                ["default"],
            false
        );
        assert_eq!(
            schemas["MonitorCreateSchema"]["properties"]["disableActiveMonitoring"]["default"],
            false
        );
        assert!(
            schemas["OnCallDutyPolicyScheduleLayerCreateSchema"]["properties"]["restrictionTimes"]
                .get("default")
                .is_none(),
            "JSON columns must not emit raw default strings"
        );
        assert!(
            schemas["LogDropFilterCreateSchema"]["properties"]["action"]["enum"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == "drop"))
        );
        assert!(
            schemas["CloudConnectionCreateSchema"]["properties"]["provider"]["enum"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == "aws"))
        );
        assert!(
            schemas["IncidentCustomFieldCreateSchema"]["properties"]["customFieldType"]["enum"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == "Text"))
        );
        assert!(
            schemas["IncidentOnCallRuleCreateSchema"]["properties"]["whenToPage"]["enum"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == "Right Away"))
        );
        assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
            .get("workingHours")
            .is_some());
        assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
            .get("criteria")
            .is_some());
        assert!(schemas["IncidentOnCallRule"]["properties"]
            .get("emptiedLimits")
            .is_some());
        assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
            .get("emptiedLimits")
            .is_none());
        assert!(
            schemas["ProbeCreateSchema"]["properties"]["key"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("Leave it out and"))
        );
        assert!(
            schemas["AIAgentCreateSchema"]["properties"]["aiAgentVersion"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("Leave it out and"))
        );
        assert!(
            schemas["RunnerCreateSchema"]["properties"]["key"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("Leave it out and"))
        );

        // 8. CurrentUser-scoped documented PG models (such as `User`) still emit
        //    tag, base schema, POST /get-list, and POST /count while omitting
        //    permission-excluded get-item/create/update/delete endpoints — required
        //    for Terraform's hand-written `oneuptime_user` data source.
        let user_tag = find_tag("User").ok_or("missing User tag")?;
        assert_eq!(user_tag["name"], "User");
        assert_eq!(paths["/user/get-list"]["post"]["operationId"], "listUser");
        assert_eq!(paths["/user/get-list"]["post"]["tags"], json!(["User"]));
        assert_eq!(paths["/user/count"]["post"]["operationId"], "countUser");
        assert!(paths.get("/user/{id}/get-item").is_none());
        assert!(paths.get("/user").is_none());
        assert!(paths.get("/user/{id}").is_none());
        assert!(schemas.get("User").is_some());
        assert!(schemas.get("UserCreateSchema").is_none());
        assert!(schemas.get("UserUpdateSchema").is_none());

        Ok(())
    }

    #[tokio::test]
    async fn openapi_node_parity_default_v3_0_schemas_operations_count_by_group_delete_choices_and_telemetry(
    ) -> TestResult {
        // Default build emits OpenAPI 3.0.0 with no jsonSchemaDialect and stays within budget.
        let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
        assert_eq!(spec.document["openapi"], "3.0.0");
        assert!(spec.document.get("jsonSchemaDialect").is_none());
        spec.check_budget()?;

        // Info block matches Node product description (no "ou-schema-ir" internal phrasing).
        assert_eq!(
            spec.document["info"]["title"],
            "OneUptime OpenAPI Specification"
        );
        let desc = spec.document["info"]["description"]
            .as_str()
            .ok_or("info.description")?;
        assert!(desc.contains("OpenAPI specification for OneUptime"));
        assert!(!desc.contains("ou-schema-ir"));

        let schemas = &spec.document["components"]["schemas"];
        let paths = spec.document["paths"].as_object().ok_or("paths")?;

        // Per-model schema families exist for Monitor (and every documented model).
        for suffix in [
            "",
            "ReadSchema",
            "CreateSchema",
            "UpdateSchema",
            "DeleteSchema",
            "QuerySchema",
            "SelectSchema",
            "SortSchema",
            "GroupBySchema",
        ] {
            let name = format!("Monitor{suffix}");
            assert!(
                schemas.get(&name).is_some(),
                "expected component schema {name}"
            );
        }

        // List/count/get-item/create/update/delete operations carry summary, description, and typed $refs.
        let monitor_list = &paths["/monitor/get-list"]["post"];
        assert_eq!(monitor_list["summary"], "List Monitor");
        assert_eq!(
            monitor_list["description"],
            "Endpoint to list all Monitor items"
        );
        let list_req =
            &monitor_list["requestBody"]["content"]["application/json"]["schema"]["properties"];
        assert_eq!(
            list_req["query"]["$ref"],
            "#/components/schemas/MonitorQuerySchema"
        );
        assert_eq!(
            list_req["select"]["$ref"],
            "#/components/schemas/MonitorSelectSchema"
        );
        assert_eq!(
            list_req["sort"]["$ref"],
            "#/components/schemas/MonitorSortSchema"
        );

        let monitor_create = &paths["/monitor"]["post"];
        assert_eq!(monitor_create["summary"], "Create Monitor");
        assert_eq!(
            monitor_create["responses"]["201"]["content"]["application/json"]["schema"]
                ["properties"]["data"]["$ref"],
            "#/components/schemas/MonitorReadSchema"
        );
        let api_key_create = &paths["/api-key"]["post"];
        assert_eq!(
            api_key_create["responses"]["201"]["content"]["application/json"]["schema"]
                ["properties"]["data"]["$ref"],
            "#/components/schemas/ApiKeyCreatedSchema"
        );
        assert!(api_key_create["description"]
            .as_str()
            .is_some_and(|d| d.contains("apiKey")));

        // POST /monitor/count-by-group exists with MonitorGroupBySchema and CountByGroupAnswer ({groups, hasMore}).
        let monitor_cbg = &paths["/monitor/count-by-group"]["post"];
        assert_eq!(monitor_cbg["operationId"], "countByGroupMonitor");
        assert_eq!(monitor_cbg["summary"], "Count Monitor by group");
        assert_eq!(
            monitor_cbg["requestBody"]["content"]["application/json"]["schema"]["properties"]
                ["groupBy"]["$ref"],
            "#/components/schemas/MonitorGroupBySchema"
        );
        assert_eq!(
            monitor_cbg["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/CountByGroupAnswer"
        );
        assert!(schemas["CountByGroupAnswer"]["properties"]["groups"].is_object());
        assert!(schemas["CountByGroupAnswer"]["properties"]["hasMore"].is_object());
        // Refused tables (e.g. Alert, ApiKey) do NOT emit count-by-group.
        assert!(paths.get("/alert/count-by-group").is_none());
        assert!(schemas.get("AlertGroupBySchema").is_none());

        // CustomRole DELETE documents delete choices in miscDataProps.
        let role_del = &paths["/custom-role/{id}"]["delete"];
        assert_eq!(role_del["summary"], "Delete Custom Role");
        let role_choices = &role_del["requestBody"]["content"]["application/json"]["schema"]
            ["properties"]["miscDataProps"]["properties"];
        assert_eq!(
            role_choices["workflowsRunAs"]["enum"],
            json!(["Default", "CustomRole"])
        );
        assert_eq!(
            role_choices["workflowsRunAsCustomRoleId"]["x-oneuptime-required-with"],
            json!({ "key": "workflowsRunAs", "value": "CustomRole" })
        );

        // Telemetry (ClickHouse) models emit Query/Select/Sort/GroupBy schemas and full request bodies.
        let log_list = &paths["/logs/get-list"]["post"];
        assert_eq!(log_list["summary"], "List Log");
        let log_req =
            &log_list["requestBody"]["content"]["application/json"]["schema"]["properties"];
        assert_eq!(
            log_req["query"]["$ref"],
            "#/components/schemas/LogItemV3QuerySchema"
        );
        assert_eq!(
            log_req["select"]["$ref"],
            "#/components/schemas/LogItemV3SelectSchema"
        );
        assert_eq!(
            log_req["sort"]["$ref"],
            "#/components/schemas/LogItemV3SortSchema"
        );
        assert_eq!(
            log_req["groupBy"]["$ref"],
            "#/components/schemas/LogItemV3GroupBySchema"
        );
        assert_eq!(log_req["limit"]["$ref"], "#/components/schemas/ListLimit");

        // Every operation across the entire spec has non-empty summary and description.
        for (path_key, path_item) in paths {
            let ops = path_item.as_object().ok_or("path_item object")?;
            for (method, op) in ops {
                assert!(
                    op.get("summary")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty()),
                    "{method} {path_key} missing summary"
                );
                assert!(
                    op.get("description")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty()),
                    "{method} {path_key} missing description"
                );
            }
        }

        // HTTP handler serves 3.0.0 by default when configured with V3_0, allows ?version=3.1,
        // and lists all valid groups on unknown ?group=.
        let app = Arc::new(OpenApiHttpState::new(
            "18.8.0",
            "https://api.acme.test",
            OpenApiVersion::V3_0,
        ))
        .into_router();

        let bad_group_resp = get(&app, "/api/openapi/spec?group=bogus", false).await?;
        assert_eq!(bad_group_resp.status(), StatusCode::BAD_REQUEST);
        let bad_body: Value =
            serde_json::from_slice(&bad_group_resp.into_body().collect().await?.to_bytes())?;
        let bad_msg = bad_body["error"].as_str().ok_or("error msg")?;
        assert!(bad_msg.contains("Unknown OpenAPI spec group: bogus"));
        assert!(bad_msg.contains("incidents"));
        assert!(bad_msg.contains("telemetry"));

        let v31_resp = get(&app, "/api/openapi/spec?group=incidents&version=3.1", false).await?;
        assert_eq!(v31_resp.status(), StatusCode::OK);
        let v31_doc: Value =
            serde_json::from_slice(&v31_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(v31_doc["openapi"], "3.1.0");
        assert!(v31_doc.get("jsonSchemaDialect").is_some());

        Ok(())
    }
}
