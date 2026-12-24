//! Deterministic OpenAPI 3.1 (JSON Schema 2020-12) and OpenAPI 3.0.0 parity
//! generator driven directly from `ou-schema-ir`, plus the live `GET /api/openapi/spec`
//! HTTP handler with `?group=` scoping, LRU caching, and deterministic gzip (`#13757`).

use bytes::Bytes;
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use ou_db_pg::{effective_column_permissions, effective_relation_permissions, DatabaseRequestType};
use ou_schema_ir::{
    is_api_excluded_permissions, ChColumnDescriptor, PgColumnDescriptor, PgRelationDescriptor,
    PgTableDescriptor,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use thiserror::Error;

mod columns;
mod generator;
mod http;
#[cfg(test)]
mod tests;

pub use generator::generate_openapi_spec;
pub use http::OpenApiHttpState;

/// Maximum uncompressed OpenAPI spec JSON size (`25,000,000` bytes).
pub const OPENAPI_MAX_JSON_BYTES: usize = 25_000_000;

/// Maximum gzipped OpenAPI spec size (`1,250,000` bytes).
pub const OPENAPI_MAX_GZIP_BYTES: usize = 1_250_000;

/// Maximum LRU cache entries for scoped `?group=` specs.
pub const OPENAPI_SPEC_CACHE_MAX_ENTRIES: u64 = 64;

/// Server URL placeholder substituted at request time by `GET /api/openapi/spec`.
pub const SERVER_URL_PLACEHOLDER: &str = "__ONEUPTIME_SERVER_URL__";

/// All 20 valid API resource categories + `"core"` accepted by `GET /api/openapi/spec?group=`,
/// re-exported from the single source of truth in `ou-schema-ir`.
pub use ou_schema_ir::OPENAPI_SPEC_GROUPS as API_RESOURCE_CATEGORIES;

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

/// Maps a model's table name to its deterministic API resource category (`?group=`),
/// delegating to the single source of truth in `ou_schema_ir::api_resource_category`.
pub fn category_for_table(table_name: &str, _is_telemetry: bool) -> &'static str {
    ou_schema_ir::api_resource_category(table_name)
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

/// Whether somebody may read `col` of `table`.
fn is_readable_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    !effective_column_permissions(table, col, DatabaseRequestType::Read).is_empty()
}

/// Whether the requests and answers for `table` name `col`: somebody may read it, and the model
/// does not keep it out of the documentation.
fn is_documented_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    !col.hide_column_in_documentation && is_readable_column(table, col)
}

/// Whether somebody may do `operation` to `relation` of `table`.
fn is_relation_open_to(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
    operation: DatabaseRequestType,
) -> bool {
    !effective_relation_permissions(table, relation, operation).is_empty()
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
                && is_documented_column(table, col)
                && is_count_by_group_column_type(col.column_type)
        })
        .map(|col| col.name)
        .collect()
}

/// Whether a sort may name `col`: it holds one plain value that orders as people read it.
fn is_sortable_pg_column(col: &PgColumnDescriptor) -> bool {
    !is_secret_column(col)
        && matches!(
            col.column_type,
            Some(
                "Very Long Text"
                    | "Slug"
                    | "Text"
                    | "Long Text"
                    | "Name"
                    | "Domain"
                    | "Number"
                    | "Small Number"
                    | "Small Positive Number"
                    | "Positive Number"
                    | "Big Number"
                    | "Big Positive Number"
                    | "Date"
                    | "Boolean"
                    | "Description"
                    | "Object ID"
            )
        )
}

/// Whether a read through a relation may name `col` of the related record.
fn is_read_on_relation_query(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    let is_id_or_time = matches!(
        col.name,
        "_id" | "createdAt" | "updatedAt" | "deletedAt" | "version"
    );
    !col.hide_column_in_documentation
        && (col.can_read_on_relation_query || (is_id_or_time && is_readable_column(table, col)))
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
            "description": format!("What a sort may name of the {target_table} a relation of one record points at: a field of it and its order."),
            "additionalProperties": false,
            "properties": props
        }),
    );
    Some(schema_name)
}
