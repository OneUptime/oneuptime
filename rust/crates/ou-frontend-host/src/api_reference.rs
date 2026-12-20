//! Full `/reference` APIReference engine driven directly by `ou-schema-ir`
//! (zero runtime reflection), supporting all 17 locales, MasterAdmin API hiding
//! when `is_billing_enabled = true`, the 8 pinned featured resources, static
//! guides, DataTypes, Model CRUD pages with generated JSON/`curl`/JS examples,
//! `ReferencePageCache`, sitemap, and raw+gzipped ETag `304` search index
//! (`#13767`).

use crate::docs::{
    docs_language_direction, is_supported_docs_language, pick_docs_language, DEFAULT_DOCS_LANGUAGE,
    SUPPORTED_DOCS_LANGUAGES,
};
use crate::ingress::{
    accepted_encodings, content_type_for_path, gzip_bytes_level5, PrecompressedEncoding,
};
use crate::site_links::{
    read_links, ChatKind, ChatLink, DocsSiteLinks, DocsSiteLinksReader, DOCS_DEFAULT_SUPPORT_URL,
    ONEUPTIME_CHAT_URL,
};
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use minijinja::{context, Environment};
use moka::future::Cache as FutureCache;
use ou_cache::record_moka_eviction;
use ou_runtime::app_metrics::cache::{count_cache_lookups, CacheOutcome, CacheTier};
use ou_schema_ir::{
    ch_tables, effective_pg_column_create_permissions, effective_pg_column_read_permissions,
    effective_pg_column_update_permissions, is_api_excluded_permissions,
    is_pg_column_required_in_create_schema, is_pg_relation_required_in_create_schema,
    pg_fields_required_on_create, pg_tables, ChTableDescriptor, PgTableDescriptor,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Cache-Control header emitted for `/reference/search-index/:lang.json`.
pub const REFERENCE_SEARCH_INDEX_CACHE_CONTROL: &str =
    "public, max-age=600, stale-while-revalidate=86400";

/// Static asset cache header for `/reference/static/*` (30 days).
pub const REFERENCE_STATIC_CACHE_CONTROL: &str = "public, max-age=2592000";

/// The 8 featured APIReference resources pinned by `table_name` (parity with `Resources.ts`).
pub const FEATURED_RESOURCE_TABLES: &[&str] = &[
    "Monitor",
    "ScheduledMaintenance",
    "StatusPage",
    "Incident",
    "Team",
    "OnCallDutyPolicy",
    "Label",
    "TeamMember",
];

/// Tables whose API Reference documentation is restricted to self-hosted MasterAdmin API keys
/// and MUST be omitted when `is_billing_enabled = true`.
pub const MASTER_ADMIN_API_TABLES: &[&str] = &[
    "Project",
    "User",
    "UserTotpAuth",
    "UserTwoFactorBackupCode",
    "UserWebAuthn",
];

/// Static guide slugs always present in `/reference`.
pub const STATIC_GUIDE_PAGES: &[(&str, &str)] = &[
    ("introduction", "Introduction"),
    ("authentication", "Authentication"),
    ("pagination", "Pagination"),
    ("errors", "Errors"),
    ("permissions", "Permissions"),
    ("openapi", "OpenAPI Specification"),
    ("status", "API Status"),
    ("data-types", "Data Types"),
];

/// Self-hosted-only static guide slug (omitted when `is_billing_enabled = true`).
pub const MASTER_ADMIN_GUIDE_PAGE: (&str, &str) = ("master-admin-apis", "Master Admin APIs");

/// Navigation.ts's GUIDE_PAGES: the guides the navigation lists, in its order. The status page
/// is a page of the reference's, but none the navigation lists.
const NAVIGATION_GUIDE_PAGES: &[&str] = &[
    "introduction",
    "authentication",
    "pagination",
    "permissions",
    "data-types",
    "errors",
    "openapi",
];

/// API_RESOURCE_CATEGORIES (Common/Utils/ApiResourceCategories.ts): the order the reference's
/// navigation groups its resources in.
const API_RESOURCE_CATEGORY_ORDER: &[&str] = &[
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

/// ApiResourceCategories.ts's PREFIX_RULES, in order: the first prefix a table's name starts
/// with gives its category.
const API_RESOURCE_CATEGORY_RULES: &[(&[&str], &str)] = &[
    (&["servicelevelobjective", "slohistory", "slo"], "slos"),
    (&["kubernetescostallocation"], "cloud-costs"),
    (
        &[
            "cloudbudget",
            "cloudcommitment",
            "cloudcost",
            "cloudoffhours",
            "cloudrequiredtag",
            "cloudsavings",
            "cloudtag",
        ],
        "cloud-costs",
    ),
    (&["datasecurity", "datastore"], "data-security"),
    (
        &[
            "dataalert",
            "dataasset",
            "databi",
            "datacheck",
            "datadashboard",
            "dataissue",
            "dataobservability",
            "datapipeline",
            "dataproduct",
            "datareconciliation",
            "datasource",
            "datawarehouse",
        ],
        "data-observability",
    ),
    (&["databaseserver"], "infrastructure"),
    (&["datamigration"], "billing"),
    (&["incident"], "incidents"),
    (&["alert"], "alerts"),
    (
        &["monitor", "probe", "globalprobe", "incomingemail"],
        "monitors",
    ),
    (&["oncall", "incomingcall", "useroncall"], "on-call"),
    (&["statuspage", "scheduledmaintenance"], "status-pages"),
    (
        &[
            "log",
            "span",
            "trace",
            "metric",
            "mutablemetric",
            "telemetry",
            "exception",
            "profile",
            "rum",
            "scrubrule",
        ],
        "telemetry",
    ),
    (&["dashboard"], "slos"),
    (&["service", "coderepository", "changeevent"], "services"),
    (&["kubernetes", "k8s"], "kubernetes"),
    (&["cloud", "serverless", "vercelmarketplace"], "cloud"),
    (&["workflow", "runbook", "runner"], "workflows"),
    (
        &[
            "security",
            "detectionrule",
            "threatintel",
            "autoremediation",
        ],
        "security",
    ),
    (&["ai", "llm", "externalmcp", "mcp"], "ai"),
    (
        &[
            "host",
            "docker",
            "ceph",
            "proxmox",
            "vmware",
            "xcpng",
            "storagearray",
            "network",
            "iot",
            "baremetal",
            "queue",
            "openstack",
            "devicemanagement",
        ],
        "infrastructure",
    ),
    (
        &[
            "team",
            "user",
            "apikey",
            "customrole",
            "customnotification",
            "projectsso",
            "projectscim",
            "projectoidc",
            "projectsmtp",
            "projectcallsms",
            "projectmerge",
            "globalsso",
            "globaloidc",
            "workspace",
            "calllog",
            "smslog",
            "emaillog",
            "serveremaillog",
            "pushnotification",
            "whatsapplog",
            "telegramlog",
            "webhooklog",
            "videocall",
            "emailverification",
        ],
        "teams",
    ),
    (
        &[
            "billing",
            "enterpriselicense",
            "backup",
            "globalconfig",
            "acme",
            "deletedproject",
            "reseller",
            "promocode",
            "usagebilling",
            "toolimport",
            "greenlock",
        ],
        "billing",
    ),
];

/// categorizeApiResource (ApiResourceCategories.ts): a table's category, by the first rule a
/// prefix of which its name (lower case, letters and digits alone) starts with; "project" when
/// none does.
pub fn api_resource_category(table_name: &str) -> &'static str {
    let normalized: String = table_name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    API_RESOURCE_CATEGORY_RULES
        .iter()
        .find(|(prefixes, _)| prefixes.iter().any(|prefix| normalized.starts_with(prefix)))
        .map_or("project", |&(_, category)| category)
}

/// Text as an XML element holds it (escapeSitemapText): all five special characters escaped.
fn escape_sitemap_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Text as a double-quoted HTML attribute value holds it: `&`, `<`, `>`, `"` and `'` escaped.
fn escape_html_attribute(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// A table's name as its page's path, as `Text.pascalCaseToDashes` gives it: a dash before
/// every capital (A to Z) and a dash for every space, then the first dash at either end turned
/// into a space, lower case, and JavaScript's trim ("StatusPageDomain" is
/// "status-page-domain", "APIKey" is "a-p-i-key").
pub fn pascal_case_to_dashes(word: &str) -> String {
    let mut dashed = String::with_capacity(word.len() + 8);
    for ch in word.chars() {
        if ch.is_ascii_uppercase() {
            dashed.push('-');
        }
        dashed.push(if ch == ' ' { '-' } else { ch });
    }
    // A dash turned into a space at an end is one the trim takes off.
    let dashed = dashed.strip_prefix('-').unwrap_or(&dashed);
    let dashed = dashed.strip_suffix('-').unwrap_or(dashed);
    dashed.to_lowercase().trim_matches(is_js_space).to_string()
}

/// Returns `true` if a table name is a MasterAdmin-only API doc model.
pub fn is_master_admin_api_table(table_name: &str) -> bool {
    MASTER_ADMIN_API_TABLES.contains(&table_name)
}

/// Metadata for a documented DataType in `/reference`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceDataType {
    /// Display name (e.g. `"ObjectID"`).
    pub name: &'static str,
    /// URL slug (e.g. `"object-id"`).
    pub path: &'static str,
    /// Human-readable description.
    pub description: &'static str,
    /// Optional sidebar category.
    pub category: Option<&'static str>,
}

/// The reference's data types, as DataTypes.ts (APIReference/Utils) lists them, each a page at
/// its path. Domain's is `domain-name`: the Domain model documents itself at `domain`, and the
/// router resolves data types first.
pub const REFERENCE_DATA_TYPES: &[ReferenceDataType] = &[
    ReferenceDataType {
        name: "ObjectID",
        path: "object-id",
        description: "A unique identifier for objects, typically a UUID string.",
        category: None,
    },
    ReferenceDataType {
        name: "Decimal",
        path: "decimal",
        description: "A decimal number type for precise numeric values.",
        category: None,
    },
    ReferenceDataType {
        name: "Name",
        path: "name",
        description: "A structured name type representing a text name value.",
        category: None,
    },
    ReferenceDataType {
        name: "EqualTo",
        path: "equal-to",
        description: "A query filter that matches objects where a field is equal to the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "EqualToOrNull",
        path: "equal-to-or-null",
        description: "A query filter that matches objects where a field is equal to the specified value or is null.",
        category: None,
    },
    ReferenceDataType {
        name: "MonitorSteps",
        path: "monitor-steps",
        description: "Complex nested object describing monitor check configuration including steps and default status.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStep",
        path: "monitor-step",
        description: "A single monitor step defining a check target, request configuration, and criteria for determining status.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "Recurring",
        path: "recurring",
        description: "Object describing a recurring interval schedule (e.g., every 5 minutes, daily).",
        category: None,
    },
    ReferenceDataType {
        name: "RestrictionTimes",
        path: "restriction-times",
        description: "Object describing on-call time restrictions (daily or weekly windows).",
        category: None,
    },
    ReferenceDataType {
        name: "MonitorCriteria",
        path: "monitor-criteria",
        description: "A collection of monitor criteria instances used to evaluate monitor check results.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "PositiveNumber",
        path: "positive-number",
        description: "A number type that must be greater than zero.",
        category: None,
    },
    ReferenceDataType {
        name: "MonitorCriteriaInstance",
        path: "monitor-criteria-instance",
        description: "A single criteria rule defining conditions and the resulting monitor status when conditions are met.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "NotEqual",
        path: "not-equal",
        description: "A query filter that matches objects where a field is not equal to the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "Email",
        path: "email",
        description: "An email address type with built-in format validation.",
        category: None,
    },
    ReferenceDataType {
        name: "Phone",
        path: "phone",
        description: "A phone number type with built-in format validation.",
        category: None,
    },
    ReferenceDataType {
        name: "Color",
        path: "color",
        description: "A color value represented as a hex string (e.g., #3498db).",
        category: None,
    },
    ReferenceDataType {
        name: "Domain",
        path: "domain-name",
        description: "A domain name type (e.g., example.com).",
        category: None,
    },
    ReferenceDataType {
        name: "Version",
        path: "version",
        description: "A semantic version type (e.g., 1.0.0).",
        category: None,
    },
    ReferenceDataType {
        name: "IP",
        path: "ip",
        description: "An IP address type supporting both IPv4 and IPv6 formats.",
        category: None,
    },
    ReferenceDataType {
        name: "Route",
        path: "route",
        description: "A URL route/path segment type.",
        category: None,
    },
    ReferenceDataType {
        name: "URL",
        path: "url",
        description: "A full URL type with protocol, host, and path.",
        category: None,
    },
    ReferenceDataType {
        name: "Permission",
        path: "permission",
        description: "A string identifier representing an access control permission in OneUptime.",
        category: None,
    },
    ReferenceDataType {
        name: "Search",
        path: "search",
        description: "A query filter for text search that matches objects containing the specified string.",
        category: None,
    },
    ReferenceDataType {
        name: "GreaterThan",
        path: "greater-than",
        description: "A query filter that matches objects where a field is greater than the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "GreaterThanOrEqual",
        path: "greater-than-or-equal",
        description: "A query filter that matches objects where a field is greater than or equal to the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "GreaterThanOrNull",
        path: "greater-than-or-null",
        description: "A query filter that matches objects where a field is greater than the specified value or is null.",
        category: None,
    },
    ReferenceDataType {
        name: "LessThanOrNull",
        path: "less-than-or-null",
        description: "A query filter that matches objects where a field is less than the specified value or is null.",
        category: None,
    },
    ReferenceDataType {
        name: "LessThan",
        path: "less-than",
        description: "A query filter that matches objects where a field is less than the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "LessThanOrEqual",
        path: "less-than-or-equal",
        description: "A query filter that matches objects where a field is less than or equal to the specified value.",
        category: None,
    },
    ReferenceDataType {
        name: "Port",
        path: "port",
        description: "A network port number type (1-65535).",
        category: None,
    },
    ReferenceDataType {
        name: "Hostname",
        path: "hostname",
        description: "A hostname type (e.g., api.example.com).",
        category: None,
    },
    ReferenceDataType {
        name: "HashedString",
        path: "hashed-string",
        description: "A string that is stored in hashed form. Used for sensitive data like passwords and API keys.",
        category: None,
    },
    ReferenceDataType {
        name: "DateTime",
        path: "date-time",
        description: "An ISO 8601 date-time string (e.g., 2024-01-15T10:30:00.000Z).",
        category: None,
    },
    ReferenceDataType {
        name: "Buffer",
        path: "buffer",
        description: "A binary data buffer, typically base64-encoded when serialized to JSON.",
        category: None,
    },
    ReferenceDataType {
        name: "InBetween",
        path: "in-between",
        description: "A query filter that matches objects where a field value is between two specified values (inclusive).",
        category: None,
    },
    ReferenceDataType {
        name: "NotNull",
        path: "not-null",
        description: "A query filter that matches objects where a field is not null.",
        category: None,
    },
    ReferenceDataType {
        name: "IsNull",
        path: "is-null",
        description: "A query filter that matches objects where a field is null.",
        category: None,
    },
    ReferenceDataType {
        name: "Includes",
        path: "includes",
        description: "A query filter that matches objects where a field value is included in the specified array of values.",
        category: None,
    },
    ReferenceDataType {
        name: "OwnedBy",
        path: "owned-by",
        description: "A query filter, under the query's owners key, that matches the records some people or teams own - or none of them, anyone, or no one.",
        category: None,
    },
    ReferenceDataType {
        name: "DashboardComponent",
        path: "dashboard-component",
        description: "A configuration object for a dashboard component including its type, layout, and settings.",
        category: None,
    },
    ReferenceDataType {
        name: "DashboardViewConfig",
        path: "dashboard-view-config",
        description: "A configuration object for a dashboard view including its components and layout.",
        category: None,
    },
    ReferenceDataType {
        name: "CriteriaFilter",
        path: "criteria-filter",
        description: "A single filter condition within a MonitorCriteriaInstance that defines what to check and how to compare it.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "CriteriaIncident",
        path: "criteria-incident",
        description: "Configuration for an incident that is automatically created when a MonitorCriteriaInstance's conditions are met.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "CriteriaAlert",
        path: "criteria-alert",
        description: "Configuration for an alert that is automatically created when a MonitorCriteriaInstance's conditions are met.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "CheckOn",
        path: "check-on",
        description: "Enum specifying what aspect of a monitor response to evaluate (e.g., response code, response time, body content).",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "FilterType",
        path: "filter-type",
        description: "Enum specifying the comparison operator used in a CriteriaFilter (e.g., Equal To, Greater Than, Contains).",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "FilterCondition",
        path: "filter-condition",
        description: "Enum specifying how multiple filters are combined: 'All' (AND) or 'Any' (OR).",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStepLogMonitor",
        path: "monitor-step-log-monitor",
        description: "Configuration for a Log monitor step, defining which logs to query and evaluate.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStepTraceMonitor",
        path: "monitor-step-trace-monitor",
        description: "Configuration for a Trace monitor step, defining which spans to query and evaluate.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStepMetricMonitor",
        path: "monitor-step-metric-monitor",
        description: "Configuration for a Metric monitor step, defining which metrics to query and evaluate.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStepSnmpMonitor",
        path: "monitor-step-snmp-monitor",
        description: "Configuration for an SNMP monitor step, defining the SNMP device connection and OIDs to query.",
        category: Some("Monitor"),
    },
];

/// A documented column extracted from `ou-schema-ir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceColumnDoc {
    /// Column / field name.
    pub name: String,
    /// Logical type name.
    pub column_type: String,
    /// Whether this field is required on creation.
    pub required: bool,
    /// Whether this field is nullable.
    pub nullable: bool,
    /// Whether this field is a secret (redacted on reads).
    pub secret: bool,
}

/// A documented Postgres or ClickHouse resource derived from `ou-schema-ir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceResource {
    /// Table name in `ou-schema-ir` (e.g. `"Monitor"`, `"LogItemV3"`).
    pub table_name: String,
    /// Human-readable singular name.
    pub name: String,
    /// Human-readable plural name.
    pub plural_name: String,
    /// API Reference URL slug (e.g. `"monitor"`, `"logs"`).
    pub path: String,
    /// REST CRUD API endpoint path under `/api` (e.g. `"/monitor"`, `"/logs"`).
    pub crud_api_path: String,
    /// `true` for ClickHouse Analytics models, `false` for Postgres models.
    pub is_analytics: bool,
    /// `true` if pinned in `FEATURED_RESOURCE_TABLES`.
    pub is_featured: bool,
    /// Documented columns.
    pub columns: Vec<ReferenceColumnDoc>,
}

/// Generated CRUD code examples (`JSON`, `curl`, and JavaScript `fetch`) for a resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCodeExamples {
    /// Endpoint base URL (e.g. `"https://oneuptime.com/api/monitor"`).
    pub endpoint_url: String,
    /// Example JSON request payload for `POST /get-list`.
    pub list_request_json: String,
    /// Example JSON request payload for `POST /` (create).
    pub create_request_json: String,
    /// Example JSON response payload.
    pub response_json: String,
    /// Copyable `curl` example for listing items.
    pub curl_list: String,
    /// Copyable `curl` example for creating an item.
    pub curl_create: String,
    /// Copyable JavaScript `fetch` example for listing items.
    pub js_list: String,
    /// Copyable JavaScript `fetch` example for creating an item.
    pub js_create: String,
}

fn sample_value_for_type(col_name: &str, col_type: &str) -> serde_json::Value {
    let lower_type = col_type.to_ascii_lowercase();
    if col_name == "_id"
        || col_name.ends_with("Id")
        || lower_type.contains("objectid")
        || lower_type == "uuid"
    {
        return serde_json::json!("01900000-0000-7000-8000-000000000001");
    }
    if lower_type.contains("bool") {
        return serde_json::json!(true);
    }
    if lower_type.contains("number")
        || lower_type.contains("int")
        || lower_type.contains("float")
        || lower_type.contains("decimal")
    {
        return serde_json::json!(1);
    }
    if lower_type.contains("date") || lower_type.contains("time") {
        return serde_json::json!("2026-01-01T00:00:00.000Z");
    }
    if lower_type.contains("email") {
        return serde_json::json!("ops@example.com");
    }
    if lower_type.contains("url") {
        return serde_json::json!("https://example.com");
    }
    if lower_type.contains("color") {
        return serde_json::json!("#2563eb");
    }
    if lower_type.contains("json") || lower_type.contains("map") {
        return serde_json::json!({});
    }
    if lower_type.contains("array") {
        return serde_json::json!([]);
    }
    serde_json::json!(format!("Example {col_name}"))
}

fn sample_value_for_column(
    col_name: &str,
    col_type: &str,
    allowed_values: &[&str],
) -> serde_json::Value {
    if let Some(first) = allowed_values.first() {
        return serde_json::json!(first);
    }
    if col_type == "Monitor Type" {
        return serde_json::json!("Website");
    }
    if col_type == "Custom Field Type" {
        return serde_json::json!("Text");
    }
    if col_type == "Workflow Status" {
        return serde_json::json!("Scheduled");
    }
    if col_name.eq_ignore_ascii_case("name") {
        return serde_json::json!("Production API");
    }
    if col_name.eq_ignore_ascii_case("title") {
        return serde_json::json!("Database latency elevated");
    }
    if col_name.eq_ignore_ascii_case("description") {
        return serde_json::json!("Monitors primary API health and availability.");
    }
    sample_value_for_type(col_name, col_type)
}

const NON_CREATABLE_BASE_COLUMNS: &[&str] = &[
    "_id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "archivedAt",
    "archivedByUserId",
    "createdByUserId",
    "createdByActorId",
    "createdByActorType",
    "deletedByUserId",
    "lastModifiedAt",
    "lastModifiedByUserId",
    "lastModifiedByActorId",
    "lastModifiedByActorType",
    "projectId",
    "slug",
];

fn is_api_excluded_perms(perms: &[&str]) -> bool {
    is_api_excluded_permissions(perms)
}

/// Generates deterministic JSON, `curl`, and JavaScript `fetch` examples directly from `resource`
/// and `ou-schema-ir`, picking valid required & creatable columns for Create requests (never
/// server-owned or archive columns like `archivedAt` / `createdByActorId`).
pub fn generate_model_code_examples(
    resource: &ReferenceResource,
    public_origin: &str,
) -> ModelCodeExamples {
    let base = public_origin.trim_end_matches('/');
    let endpoint_url = format!("{base}/api{}", resource.crud_api_path);

    let mut select_map = serde_json::Map::new();
    let mut create_data = serde_json::Map::new();
    let mut response_item = serde_json::Map::new();

    if let Some(pg_table) = ou_schema_ir::find_pg_table(&resource.table_name) {
        // 1. Create payload: ALL fields required by the create schema (matching Node's
        //    ModelSchema, including required M2M relations), then up to 3 human-meaningful
        //    optional creatable columns (`name`, `title`, `description`, etc.), strictly excluding
        //    primary, computed, hidden, server-owned, archive, actor, and non-creatable columns.
        let mut required_creatable = Vec::new();
        let mut optional_creatable = Vec::new();
        for col in pg_table.columns() {
            if is_pg_column_required_in_create_schema(pg_table, col) {
                required_creatable.push(col);
                continue;
            }
            if col.primary
                || col.computed
                || col.hide_column_in_documentation
                || col.server_owned == Some("always")
                || col.secret
                || col.hashed
                || NON_CREATABLE_BASE_COLUMNS.contains(&col.name)
                || is_api_excluded_perms(effective_pg_column_create_permissions(pg_table, col))
            {
                continue;
            }
            optional_creatable.push(col);
        }
        // Prefer recognizable human fields (`name`, `title`, `description`, `email`) for optional examples.
        optional_creatable.sort_by_key(|c| match c.name {
            "name" => 0,
            "title" => 1,
            "description" => 2,
            "email" => 3,
            "url" | "endpoint" | "host" => 4,
            _ => 10,
        });

        for col in &required_creatable {
            let col_type = col.column_type.unwrap_or(col.sql_type);
            let sample = sample_value_for_column(col.name, col_type, col.allowed_values());
            create_data.insert(col.name.to_string(), sample);
        }
        for rel in pg_table.relations() {
            if is_pg_relation_required_in_create_schema(rel) {
                create_data.insert(
                    rel.property_name.to_string(),
                    serde_json::json!([{ "_id": "01900000-0000-7000-8000-000000000001" }]),
                );
            }
        }
        for col in optional_creatable.iter().copied().take(3) {
            if create_data.len() >= 6 {
                break;
            }
            let col_type = col.column_type.unwrap_or(col.sql_type);
            let sample = sample_value_for_column(col.name, col_type, col.allowed_values());
            create_data.insert(col.name.to_string(), sample);
        }

        // 2. Select & response item: `_id`, `createdAt`, `updatedAt`, plus created/readable fields.
        select_map.insert("_id".to_string(), serde_json::Value::Bool(true));
        response_item.insert(
            "_id".to_string(),
            serde_json::json!("01900000-0000-7000-8000-000000000001"),
        );
        for (k, v) in &create_data {
            let readable = if let Some(col) = pg_table.find_column(k) {
                !col.secret
                    && !col.hashed
                    && !col.shown_once
                    && !effective_pg_column_read_permissions(pg_table, col).is_empty()
            } else {
                pg_table
                    .relations()
                    .iter()
                    .find(|rel| rel.property_name == k.as_str())
                    .is_some_and(|rel| !rel.read_permissions().is_empty())
            };
            if readable {
                select_map.insert(k.clone(), serde_json::Value::Bool(true));
                response_item.insert(k.clone(), v.clone());
            }
        }
        for col in pg_table.columns() {
            if select_map.len() >= 8 {
                break;
            }
            if select_map.contains_key(col.name)
                || col.secret
                || col.hashed
                || col.shown_once
                || col.read_permissions().is_empty()
            {
                continue;
            }
            if matches!(
                col.name,
                "name" | "title" | "description" | "createdAt" | "updatedAt"
            ) || select_map.len() < 5
            {
                let col_type = col.column_type.unwrap_or(col.sql_type);
                select_map.insert(col.name.to_string(), serde_json::Value::Bool(true));
                response_item.insert(
                    col.name.to_string(),
                    sample_value_for_column(col.name, col_type, col.allowed_values()),
                );
            }
        }
    } else {
        for col in resource.columns.iter().filter(|c| !c.secret).take(6) {
            select_map.insert(col.name.clone(), serde_json::Value::Bool(true));
            let sample = sample_value_for_type(&col.name, &col.column_type);
            response_item.insert(col.name.clone(), sample.clone());
            if !NON_CREATABLE_BASE_COLUMNS.contains(&col.name.as_str()) {
                create_data.insert(col.name.clone(), sample);
            }
        }
        if !select_map.contains_key("_id") {
            select_map.insert("_id".to_string(), serde_json::Value::Bool(true));
        }
    }

    let list_req = serde_json::json!({
        "query": {},
        "select": select_map,
        "limit": 10,
        "skip": 0
    });
    let create_req = serde_json::json!({
        "data": create_data
    });
    let resp = serde_json::json!({
        "data": [response_item],
        "count": 1
    });

    // A Value's alternate Display is serde_json's pretty printer, which cannot fail.
    let list_request_json = format!("{list_req:#}");
    let create_request_json = format!("{create_req:#}");
    let response_json = format!("{resp:#}");

    let curl_list = format!(
        "curl -X POST \"{endpoint_url}/get-list\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"APIKey: YOUR_API_KEY\" \\\n  -d '{list_request_json}'"
    );
    let curl_create = format!(
        "curl -X POST \"{endpoint_url}\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"APIKey: YOUR_API_KEY\" \\\n  -d '{create_request_json}'"
    );
    let js_list = format!(
        "const response = await fetch(\"{endpoint_url}/get-list\", {{\n  method: \"POST\",\n  headers: {{ \"Content-Type\": \"application/json\", \"APIKey\": \"YOUR_API_KEY\" }},\n  body: JSON.stringify({list_request_json}),\n}});\nconst data = await response.json();"
    );
    let js_create = format!(
        "const response = await fetch(\"{endpoint_url}\", {{\n  method: \"POST\",\n  headers: {{ \"Content-Type\": \"application/json\", \"APIKey\": \"YOUR_API_KEY\" }},\n  body: JSON.stringify({create_request_json}),\n}});\nconst data = await response.json();"
    );

    ModelCodeExamples {
        endpoint_url,
        list_request_json,
        create_request_json,
        response_json,
        curl_list,
        curl_create,
        js_list,
        js_create,
    }
}

/// Complete catalog of API Reference models built from `ou-schema-ir`.
#[derive(Debug, Clone)]
pub struct ReferenceCatalog {
    /// Whether billing/SaaS mode is active (hides MasterAdmin API docs when `true`).
    pub is_billing_enabled: bool,
    /// All documented PG + CH resources sorted alphabetically by `name`.
    pub resources: Vec<ReferenceResource>,
    /// Lookup index by slug `path`.
    pub resources_by_path: HashMap<String, usize>,
    /// Lookup index for built-in DataTypes by `path`.
    pub data_types_by_path: HashMap<&'static str, &'static ReferenceDataType>,
}

/// `isInApiReference` (Common/Utils/ApiReferencePage.ts) for a model with an API to document:
/// one that opts in with `enableDocumentation`, and no master-admin API on the billing-enabled
/// build, where only a self-hosted instance's master API key could call it.
fn is_in_api_reference(
    table_name: &str,
    enable_documentation: bool,
    is_billing_enabled: bool,
) -> bool {
    enable_documentation && !(is_billing_enabled && is_master_admin_api_table(table_name))
}

fn pg_table_to_resource(t: &'static PgTableDescriptor) -> ReferenceResource {
    let path = pascal_case_to_dashes(t.table_name);
    // A model without a CRUD route is listed at its path, as RenderContext.ts lists it.
    let crud_api_path = t
        .crud_api_path
        .map_or(format!("/{path}"), ToString::to_string);
    let required_on_create: HashSet<&'static str> =
        pg_fields_required_on_create(t).into_iter().collect();
    let columns = t
        .columns()
        .iter()
        .map(|c| ReferenceColumnDoc {
            name: c.name.to_string(),
            column_type: c.column_type.unwrap_or(c.sql_type).to_string(),
            required: required_on_create.contains(c.name),
            nullable: c.nullable,
            secret: c.secret,
        })
        .collect();
    ReferenceResource {
        table_name: t.table_name.to_string(),
        name: t.singular_name.to_string(),
        plural_name: t.plural_name.to_string(),
        path,
        crud_api_path,
        is_analytics: false,
        is_featured: FEATURED_RESOURCE_TABLES.contains(&t.table_name),
        columns,
    }
}

/// An analytics model's resource. Only one with a CRUD route is in the reference, so the route
/// is given: its path is the route without its leading slashes, as
/// AnalyticsBaseModel.getAPIDocumentationPath gives it ("/logs" is "logs").
fn ch_table_to_resource(
    t: &'static ChTableDescriptor,
    crud_api_path: &'static str,
) -> ReferenceResource {
    let path = crud_api_path.trim_start_matches('/').to_string();
    let crud_api_path = crud_api_path.to_string();
    let columns = t
        .columns()
        .iter()
        .map(|c| ReferenceColumnDoc {
            name: c.key.to_string(),
            column_type: c.column_type.to_string(),
            required: c.required,
            nullable: !c.required,
            secret: false,
        })
        .collect();
    ReferenceResource {
        table_name: t.table_name.to_string(),
        name: t.singular_name.to_string(),
        plural_name: t.plural_name.to_string(),
        path,
        crud_api_path,
        is_analytics: true,
        is_featured: FEATURED_RESOURCE_TABLES.contains(&t.table_name),
        columns,
    }
}

impl ReferenceCatalog {
    /// Builds the API Reference resource catalog directly from `ou-schema-ir`.
    pub fn from_schema_ir(is_billing_enabled: bool) -> Self {
        let mut resources: Vec<ReferenceResource> = pg_tables()
            .iter()
            .filter(|t| {
                is_in_api_reference(t.table_name, t.enable_documentation, is_billing_enabled)
            })
            .map(pg_table_to_resource)
            .collect();
        // An analytics model needs a CRUD route too, and is one AnalyticsModels/Index.ts exports.
        resources.extend(
            ch_tables()
                .iter()
                .filter(|t| {
                    t.is_exported
                        && is_in_api_reference(
                            t.table_name,
                            t.enable_documentation,
                            is_billing_enabled,
                        )
                })
                .filter_map(|t| t.crud_api_path.map(|route| ch_table_to_resource(t, route))),
        );

        // ArrayUtil.sortByFieldName("name"): by name alone, in a sort that keeps the order of
        // equal names, as JavaScript's does.
        resources.sort_by(|a, b| a.name.cmp(&b.name));

        // Resources.ts's dictionary by path: a path listed twice is the last resource's.
        let resources_by_path = resources
            .iter()
            .enumerate()
            .map(|(idx, res)| (res.path.clone(), idx))
            .collect();

        let mut data_types_by_path = HashMap::with_capacity(REFERENCE_DATA_TYPES.len());
        for dt in REFERENCE_DATA_TYPES {
            data_types_by_path.insert(dt.path, dt);
        }

        Self {
            is_billing_enabled,
            resources,
            resources_by_path,
            data_types_by_path,
        }
    }

    /// Resources.ts's getFeaturedResources: the resources of `FEATURED_RESOURCE_TABLES`, in
    /// the order every resource is listed in, by name.
    pub fn featured_resources(&self) -> Vec<&ReferenceResource> {
        self.resources.iter().filter(|r| r.is_featured).collect()
    }

    /// Checks whether `page` is a valid static guide, DataType, or documented model slug.
    pub fn is_valid_page(&self, page: &str) -> bool {
        if STATIC_GUIDE_PAGES.iter().any(|&(slug, _)| slug == page) {
            return true;
        }
        if !self.is_billing_enabled && page == MASTER_ADMIN_GUIDE_PAGE.0 {
            return true;
        }
        self.data_types_by_path.contains_key(page) || self.resources_by_path.contains_key(page)
    }

    /// The pages Navigation.ts lists, in the order a reader meets them (flattenNavigation), each
    /// once: the guides; the resources, by category in API_RESOURCE_CATEGORIES's order and by
    /// name in each; then the data types, the uncategorised first, then each category as first
    /// met.
    pub fn navigation_pages(&self) -> Vec<&str> {
        let mut pages: Vec<&str> = NAVIGATION_GUIDE_PAGES.to_vec();
        if !self.is_billing_enabled {
            pages.push(MASTER_ADMIN_GUIDE_PAGE.0);
        }
        for category in API_RESOURCE_CATEGORY_ORDER {
            pages.extend(
                self.resources
                    .iter()
                    .filter(|r| api_resource_category(&r.table_name) == *category)
                    .map(|r| r.path.as_str()),
            );
        }
        let mut data_type_categories: Vec<Option<&str>> = vec![None];
        for data_type in REFERENCE_DATA_TYPES {
            if !data_type_categories.contains(&data_type.category) {
                data_type_categories.push(data_type.category);
            }
        }
        for category in data_type_categories {
            pages.extend(
                REFERENCE_DATA_TYPES
                    .iter()
                    .filter(|d| d.category == category)
                    .map(|d| d.path),
            );
        }
        // "A page the navigation lists twice is one page" (Sitemap.ts).
        let mut listed = std::collections::HashSet::new();
        pages.retain(|page| listed.insert(*page));
        pages
    }

    /// Looks up a documented model by slug `path`.
    pub fn find_resource(&self, path: &str) -> Option<&ReferenceResource> {
        self.resources_by_path
            .get(path)
            .and_then(|&idx| self.resources.get(idx))
    }
}

/// Entry inside `/reference/search-index/:lang.json` (`APIReference/Utils/RenderContext.ts` + `docs.js:1092`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSearchEntry {
    /// Entry display name (consumed by `docs.js` cross-site search).
    pub name: String,
    /// URL slug under `/reference/:lang/` (consumed by `docs.js` cross-site search).
    pub slug: String,
    /// Display title alias for backwards-compatible consumers.
    pub title: String,
    /// Section display label (`Guides`, `Featured Resources`, `Resources`, `Data Types`).
    pub section: String,
    /// Stable section identifier (`guides`, `featured`, `resources`, `data-types`).
    pub section_id: String,
    /// Short description for search results.
    pub description: String,
    /// URL slug alias.
    pub path: String,
    /// Localized href (`/reference/:lang/:slug`).
    pub url: String,
    /// REST API endpoint path (`/api/...`, empty string for guides/data types).
    pub api_path: String,
}

/// Top-level payload serialized by `/reference/search-index/:lang.json` matching Node's
/// `RenderContext.getSearchIndexPayloadForLanguage` (`{ lang, entries }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSearchIndexResponse {
    /// Locale code for this index.
    pub lang: String,
    /// Searchable reference entries.
    pub entries: Vec<ReferenceSearchEntry>,
}

/// Cached raw + gzipped JSON payload with deterministic SHA-256 hash for ETag generation.
#[derive(Debug, Clone)]
pub struct CachedSearchIndexPayload {
    /// Raw UTF-8 JSON bytes.
    pub body: Bytes,
    /// Gzip-compressed JSON bytes.
    pub gzip: Bytes,
    /// SHA-256 hex digest of `body`.
    pub hash: String,
}

impl CachedSearchIndexPayload {
    /// Returns the exact ETag (`"{hash}"` for raw, `"{hash}-gzip"` for gzip).
    pub fn etag(&self, gzipped: bool) -> String {
        if gzipped {
            format!("\"{}-gzip\"", self.hash)
        } else {
            format!("\"{}\"", self.hash)
        }
    }
}

/// Whether `If-None-Match` names `etag`, as the `fresh` package (Express's `req.fresh`) reads
/// it: "*" as the whole header, or a list split at commas, each item stripped of the spaces
/// (and only spaces) around it, one of which is `etag`, either of them weak. Node reads a
/// header sent more than once as one, joined with ", ".
pub fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let none_match = node_header(headers, header::IF_NONE_MATCH);
    none_match == "*"
        || none_match
            .split(',')
            .map(|item| item.trim_matches(' '))
            .any(|item| {
                item == etag
                    || item.strip_prefix("W/") == Some(etag)
                    || etag.strip_prefix("W/") == Some(item)
            })
}

/// JavaScript's `\s`, which the `fresh` package's Cache-Control pattern reads.
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// Express's `req.fresh` for an answer with this ETag and no Last-Modified: the client's copy
/// is current, so a 304 answers it. A request with no If-None-Match nor If-Modified-Since asks
/// for none; `Cache-Control: no-cache` asks for the answer itself; and an If-Modified-Since
/// has no date to be compared with, which `fresh` counts as stale.
pub fn request_is_fresh(headers: &HeaderMap, etag: &str) -> bool {
    let modified_since = headers
        .get(header::IF_MODIFIED_SINCE)
        .is_some_and(|value| !value.is_empty());
    let none_match = node_header(headers, header::IF_NONE_MATCH);
    if !modified_since && none_match.is_empty() {
        return false;
    }
    let no_cache = node_header(headers, header::CACHE_CONTROL)
        .split(',')
        .any(|directive| directive.trim_matches(is_js_space) == "no-cache");
    let etag_fresh = none_match.is_empty() || if_none_match_matches(headers, etag);
    !no_cache && etag_fresh && !modified_since
}

/// Full `/reference` APIReference engine.
pub struct ApiReferenceEngine {
    /// Public origin (`https://oneuptime.com`).
    pub public_origin: String,
    /// Resource & DataType catalog derived from `ou-schema-ir`.
    pub catalog: ReferenceCatalog,
    /// Optional static asset root, served at `/reference/static/*`, `/reference/fonts/*`,
    /// `/reference/assets/*`, and `/reference/favicon.ico`.
    pub static_root: Option<PathBuf>,
    /// Where a page's top bar links come from: the server's Help and Support settings
    /// (`helpLinks`, `DocsSiteLinksStore`), none on a server that serves the reference alone,
    /// whose pages link to what they always did ([`Self::with_site_links`]).
    site_links: Option<Arc<dyn DocsSiteLinksReader>>,
    /// Loaded APIReference locale UI strings keyed by language code (`APIReference/Locales/<lang>.json`).
    locales: HashMap<String, serde_json::Value>,
    /// Cached rendered HTML pages keyed by `(lang, page, links)` (`ReferencePageCache`).
    page_cache: FutureCache<String, String>,
    /// Cached raw + gzipped search index payloads per language.
    search_index_cache: RwLock<HashMap<String, Arc<CachedSearchIndexPayload>>>,
    /// Compiled `minijinja` templates.
    jinja: Environment<'static>,
}

impl fmt::Debug for ApiReferenceEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiReferenceEngine")
            .field("public_origin", &self.public_origin)
            .field("is_billing_enabled", &self.catalog.is_billing_enabled)
            .field("resource_count", &self.catalog.resources.len())
            .finish()
    }
}

/// The reference pages written in every language (Seo.ts's
/// `TRANSLATED_REFERENCE_PAGES`): each is its own canonical page in each
/// language. Any other page - a resource's, a data type's - names its English
/// page canonical, and lists no alternates.
pub const TRANSLATED_REFERENCE_PAGES: [&str; 7] = [
    "introduction",
    "authentication",
    "pagination",
    "errors",
    "openapi",
    "data-types",
    "master-admin-apis",
];

const REFERENCE_PAGE_TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="{{ lang }}" dir="{{ dir }}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{{ title }} | {{ ui_meta_title_suffix }}</title>
<meta name="description" content="{{ meta_description }}">
<link rel="icon" href="/reference/favicon.ico">
<link rel="canonical" href="{{ canonical_url }}">
{% for alt in hreflang_alternates %}<link rel="alternate" hreflang="{{ alt.code }}" href="{{ alt.href }}">
{% endfor %}{% if hreflang_alternates %}<link rel="alternate" hreflang="x-default" href="{{ x_default_url }}">
{% endif %}<style>
@font-face{font-family:"JetBrains Mono";src:url("/reference/fonts/JetBrainsMono-Regular.woff2") format("woff2");font-weight:400;font-style:normal;font-display:swap}
@font-face{font-family:"JetBrains Mono";src:url("/reference/fonts/JetBrainsMono-Medium.woff2") format("woff2");font-weight:500;font-style:normal;font-display:swap}
:root{--bg:#ffffff;--bg-subtle:#f8fafc;--bg-code:#0f172a;--fg:#0f172a;--fg-muted:#475569;--border:#e2e8f0;--accent:#4f46e5;--accent-soft:#eef2ff;--ok:#15803d;--ok-soft:#dcfce7;--warn:#b45309;--warn-soft:#fef3c7;--danger:#b91c1c;--danger-soft:#fee2e2}
[data-theme="dark"]{--bg:#0b1120;--bg-subtle:#111827;--bg-code:#020617;--fg:#f1f5f9;--fg-muted:#94a3b8;--border:#1e293b;--accent:#818cf8;--accent-soft:#1e1b4b;--ok:#4ade80;--ok-soft:#052e16;--warn:#fbbf24;--warn-soft:#451a03;--danger:#f87171;--danger-soft:#450a0a}
*{box-sizing:border-box}
body{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg);line-height:1.6}
a{color:var(--accent);text-decoration:none}a:hover{text-decoration:underline}
.ref-main p a,.ref-main li a,.ref-main td a{text-decoration:underline;text-underline-offset:2px}
code,pre{font-family:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace}
.ref-header{position:sticky;top:0;z-index:20;display:flex;align-items:center;justify-content:space-between;gap:16px;padding:12px 24px;background:var(--bg);border-bottom:1px solid var(--border)}
.ref-brand{display:flex;align-items:center;gap:10px;font-weight:700;font-size:15px;color:var(--fg)}
.ref-header-actions,.ref-header-actions nav{display:flex;align-items:center;flex-wrap:wrap;gap:4px 12px;font-size:13px}
.ref-header-actions a{display:inline-flex;align-items:center;min-height:24px;min-width:24px}
@media(pointer:coarse){.ref-header-actions a{min-height:44px;min-width:44px}}
.ref-search{padding:6px 10px;border:1px solid var(--border);border-radius:6px;background:var(--bg-subtle);color:var(--fg);font-size:13px;min-width:210px}
.ref-select,.ref-btn{padding:6px 10px;border:1px solid var(--border);border-radius:6px;background:var(--bg-subtle);color:var(--fg);font-size:13px;cursor:pointer}
.ref-layout{display:grid;grid-template-columns:280px minmax(0,1fr);max-width:1440px;margin:0 auto;min-height:calc(100vh - 53px)}
.ref-sidebar{border-inline-end:1px solid var(--border);padding:20px 16px;overflow-y:auto;max-height:calc(100vh - 53px);position:sticky;top:53px;background:var(--bg-subtle)}
.ref-nav-group{margin-bottom:18px}
.ref-nav-title{font-size:11px;font-weight:700;text-transform:uppercase;letter-spacing:.06em;color:var(--fg-muted);margin:0 0 6px;padding:0 8px}
.ref-nav-link{display:block;padding:5px 8px;border-radius:6px;font-size:13px;color:var(--fg)}
.ref-nav-link:hover{background:var(--border);text-decoration:none}
.ref-nav-link.is-active{background:var(--accent-soft);color:var(--accent);font-weight:600}
.ref-main{padding:32px 40px 64px;min-width:0}
.ref-main h1{margin:0 0 8px;font-size:30px;line-height:1.2}
.ref-main h2{margin:32px 0 12px;font-size:20px;border-bottom:1px solid var(--border);padding-bottom:6px}
.ref-main h3{margin:22px 0 8px;font-size:16px}
.ref-lead{color:var(--fg-muted);font-size:15px;margin:0 0 20px}
.ref-endpoint-badge{display:inline-flex;align-items:center;gap:8px;padding:6px 12px;border-radius:8px;background:var(--bg-subtle);border:1px solid var(--border);font-size:13px;margin-bottom:16px}
.ref-method{display:inline-block;padding:2px 7px;border-radius:4px;font-size:11px;font-weight:700;text-transform:uppercase}
.ref-method--post{background:#dbeafe;color:#1d4ed8}.ref-method--put{background:var(--warn-soft);color:var(--warn)}.ref-method--delete{background:var(--danger-soft);color:var(--danger)}.ref-method--get{background:var(--ok-soft);color:var(--ok)}
.ref-table-wrap{overflow-x:auto;border:1px solid var(--border);border-radius:8px;margin:14px 0}
.ref-table{width:100%;border-collapse:collapse;font-size:13px}
.ref-table th,.ref-table td{text-align:start;padding:10px 12px;border-bottom:1px solid var(--border);vertical-align:top}
.ref-table th{background:var(--bg-subtle);font-weight:600;font-size:12px;color:var(--fg-muted)}
.ref-table tr:last-child td{border-bottom:none}
.ref-pill{display:inline-block;padding:2px 7px;border-radius:999px;font-size:11px;font-weight:600;margin:2px 4px 2px 0;background:var(--bg-subtle);border:1px solid var(--border);color:var(--fg-muted)}
.ref-pill--req{background:var(--danger-soft);border-color:transparent;color:var(--danger)}
.ref-pill--perm{background:var(--accent-soft);border-color:transparent;color:var(--accent)}
.ref-pill--ro{background:var(--warn-soft);border-color:transparent;color:var(--warn)}
.ref-code{position:relative;margin:10px 0 16px;border-radius:8px;overflow:hidden;border:1px solid #1e293b}
.ref-code__bar{display:flex;justify-content:space-between;align-items:center;padding:6px 12px;background:#1e293b;color:#cbd5e1;font-size:12px}
.ref-code pre{margin:0;padding:14px 16px;background:var(--bg-code);color:#e2e8f0;overflow-x:auto;font-size:12.5px;line-height:1.5}
.ref-card-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(220px,1fr));gap:12px;margin:16px 0}
.ref-card{display:block;padding:14px;border:1px solid var(--border);border-radius:8px;background:var(--bg-subtle);color:var(--fg)}
.ref-card:hover{border-color:var(--accent);text-decoration:none}
.ref-card strong{display:block;margin-bottom:4px;font-size:14px}
.ref-card span{font-size:12.5px;color:var(--fg-muted)}
.ref-pager{display:flex;justify-content:space-between;gap:16px;margin-top:40px;padding-top:20px;border-top:1px solid var(--border);font-size:13px}
@media(max-width:900px){.ref-header{position:static;flex-wrap:wrap;padding:12px 16px;gap:8px}.ref-search{min-width:0;flex:1 1 150px}.ref-layout{grid-template-columns:1fr}.ref-sidebar{position:static;max-height:none;border-inline-end:none;border-bottom:1px solid var(--border)}.ref-main{padding:20px}}
</style>
</head>
<body data-page="{{ page }}" data-billing="{{ is_billing_enabled }}">
<header class="ref-header">
  <a class="ref-brand" href="/reference/{{ lang }}/introduction">OneUptime API Reference</a>
  <div class="ref-header-actions">
    <input class="ref-search" type="search" placeholder="{{ ui_search_placeholder }}" aria-label="{{ ui_search_placeholder }}" oninput="filterRefNav(this.value)">
    <a href="/docs/{{ lang }}/introduction/getting-started">Docs</a>
    <a href="/api/openapi/spec" target="_blank" rel="noopener noreferrer">OpenAPI</a>
    <nav data-reference-site-links aria-label="{{ ui_site_links }}">
      <a href="/">{{ ui_home }}</a>
      {% if chat %}<a target="_blank" rel="noreferrer" data-reference-chat="{{ "oneuptime" if chat.isOneUptime else "own" }}" href="{{ chat.url }}">{{ chat_title }}</a>{% endif %}
      {% if support_url %}<a{% if is_support_own %} target="_blank" rel="noreferrer"{% endif %} data-reference-support href="{{ support_url }}">{{ ui_support }}</a>{% endif %}
      {% if is_github_shown %}<a target="_blank" rel="noreferrer" data-reference-github href="https://github.com/oneuptime/oneuptime">{{ ui_github }}</a>{% endif %}
    </nav>
    <select class="ref-select" aria-label="{{ ui_switch_language }}" onchange="if(this.value)window.location.href='/reference/'+this.value+'/{{ page }}'">
      {% for l in supported_languages %}<option value="{{ l.code }}"{% if l.code == lang %} selected{% endif %}>{{ l.nativeName }}</option>{% endfor %}
    </select>
    <button type="button" class="ref-btn" onclick="toggleRefTheme()">Theme</button>
  </div>
</header>
<div class="ref-layout">
<nav class="ref-sidebar" aria-label="API Reference">
<div class="ref-nav-group" data-section="guides">
<p class="ref-nav-title">{{ ui_guides }}</p>
{% for g in nav_guides %}<a class="ref-nav-link{% if g.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ g.path }}">{{ g.title }}</a>
{% endfor %}</div>
<section class="ref-nav-group" data-section="featured">
<p class="ref-nav-title">{{ ui_featured }}</p>
{% for res in featured %}<a class="ref-nav-link{% if res.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ res.path }}">{{ res.name }}</a>
{% endfor %}</section>
{% for cat in nav_resource_categories %}<details class="ref-nav-group"{% if cat.is_open %} open{% endif %}>
<summary class="ref-nav-title">{{ cat.label }} ({{ cat.items | length }})</summary>
{% for item in cat.items %}<a class="ref-nav-link{% if item.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ item.path }}">{{ item.name }}</a>
{% endfor %}</details>
{% endfor %}<details class="ref-nav-group"{% if is_data_type_page %} open{% endif %}>
<summary class="ref-nav-title">{{ ui_data_types }} ({{ nav_data_types | length }})</summary>
{% for dt in nav_data_types %}<a class="ref-nav-link{% if dt.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ dt.path }}">{{ dt.name }}</a>
{% endfor %}</details>
</nav>
<main class="ref-main">
<h1>{{ title }}</h1>
<p>{{ description }}</p>
{% if resource_detail %}
<div class="ref-endpoint-badge"><code>{{ resource_detail.api_base }}</code><span class="ref-pill">{{ resource_detail.kind }}</span><span class="ref-pill">{{ resource_detail.category }}</span></div>
{% if resource_detail.table_description %}<p class="ref-lead">{{ resource_detail.table_description }}</p>{% endif %}
<section id="permissions">
<h2>Permissions</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Operation</th><th>Required Permissions</th></tr></thead>
<tbody>
<tr><td><strong>Create</strong></td><td>{% if resource_detail.create_perms %}{% for p in resource_detail.create_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Read</strong></td><td>{% if resource_detail.read_perms %}{% for p in resource_detail.read_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Update</strong></td><td>{% if resource_detail.update_perms %}{% for p in resource_detail.update_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Delete</strong></td><td>{% if resource_detail.delete_perms %}{% for p in resource_detail.delete_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
</tbody></table></div>
</section>
<section id="fields">
<h2>Model Fields ({{ resource_detail.fields | length }})</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Field</th><th>Type</th><th>Description</th><th>Permissions (R / C / U)</th></tr></thead>
<tbody>
{% for f in resource_detail.fields %}<tr>
<td><code>{{ f.name }}</code>{% if f.required %}<br><span class="ref-pill ref-pill--req">Required</span>{% endif %}{% if f.read_only %}<br><span class="ref-pill ref-pill--ro">Read only</span>{% endif %}{% if f.secret %}<br><span class="ref-pill ref-pill--req">Secret</span>{% endif %}{% if f.shown_once %}<br><span class="ref-pill ref-pill--ro">Shown once</span>{% endif %}</td>
<td>{% if f.type_path %}<a href="/reference/{{ lang }}/{{ f.type_path }}"><code>{{ f.column_type }}</code></a>{% else %}<code>{{ f.column_type }}</code>{% endif %}{% if f.nullable %}<br><span class="ref-pill">Nullable</span>{% endif %}{% if f.default_value %}<br><span class="ref-pill">Default: {{ f.default_value }}</span>{% endif %}</td>
<td>{{ f.description }}{% if f.allowed_values %}<br><small>Allowed: {% for v in f.allowed_values %}<code>{{ v }}</code> {% endfor %}</small>{% endif %}</td>
<td>{% if f.read_perms %}<div><strong>Read:</strong> {{ f.read_perms }}</div>{% endif %}{% if f.create_perms %}<div><strong>Create:</strong> {{ f.create_perms }}</div>{% endif %}{% if f.update_perms %}<div><strong>Update:</strong> {{ f.update_perms }}</div>{% endif %}</td>
</tr>
{% endfor %}</tbody></table></div>
</section>
{% endif %}
{% if examples %}
<section id="endpoints" data-endpoint="{{ examples.endpointUrl }}">
<h2>List {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/get-list</code></p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre class="code-curl">{{ examples.curlList }}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre class="code-js">{{ examples.jsList }}</pre></div>
{% if resource_detail and resource_detail.can_read %}
<h2>Get {{ title }} by ID</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/{id}/get-item</code></p>
{% endif %}
<h2>Count {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/count</code></p>
{% if resource_detail and resource_detail.can_count_by_group %}
<h2>Count {{ title }} by Group</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/count-by-group</code></p>
{% endif %}
{% if not resource_detail or resource_detail.can_create %}
<h2>Create {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}</code></p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre class="code-curl">{{ examples.curlCreate }}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre class="code-js">{{ examples.jsCreate }}</pre></div>
{% endif %}
{% if resource_detail and resource_detail.can_update %}
<h2>Update {{ title }}</h2>
<p><span class="ref-method ref-method--put">PUT</span> <code>{{ examples.endpointUrl }}/{id}</code></p>
{% endif %}
{% if resource_detail and resource_detail.can_delete %}
<h2>Delete {{ title }}</h2>
<p><span class="ref-method ref-method--delete">DELETE</span> <code>{{ examples.endpointUrl }}/{id}</code></p>
{% endif %}
<h2>Example Response</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JSON</span></div><pre class="code-json">{{ examples.responseJson }}</pre></div>
</section>
{% endif %}
{% if body_html %}<div class="ref-content">{{ body_html | safe }}</div>{% endif %}
</main>
</div>
<script>
(function(){var t=localStorage.getItem("ou-ref-theme");if(t)document.documentElement.setAttribute("data-theme",t);})();
function toggleRefTheme(){var d=document.documentElement;var n=d.getAttribute("data-theme")==="dark"?"light":"dark";d.setAttribute("data-theme",n);localStorage.setItem("ou-ref-theme",n);}
function filterRefNav(q){var s=(q||"").toLowerCase().trim();document.querySelectorAll(".ref-sidebar .ref-nav-link").forEach(function(a){a.style.display=!s||a.textContent.toLowerCase().indexOf(s)!==-1?"block":"none";});}
</script>
</body>
</html>"#;

fn load_reference_locales(static_root: Option<&Path>) -> HashMap<String, serde_json::Value> {
    let mut locales = HashMap::new();
    let Some(locales_dir) = static_root
        .and_then(|p| p.parent())
        .map(|p| p.join("Locales"))
    else {
        return locales;
    };
    if !locales_dir.is_dir() {
        return locales;
    }
    for lang in SUPPORTED_DOCS_LANGUAGES {
        let path = locales_dir.join(format!("{}.json", lang.code));
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                locales.insert(lang.code.to_string(), val);
            }
        }
    }
    locales
}

fn data_type_slug_for_column(column_type: &str) -> Option<&'static str> {
    Some(match column_type {
        "Object ID" | "ObjectID" => "object-id",
        "Decimal" => "decimal",
        "Name" => "name",
        "Monitor Steps" => "monitor-steps",
        "Recurring" => "recurring",
        "Restriction Times" => "restriction-times",
        "Positive Number" => "positive-number",
        "Email" => "email",
        "Phone" => "phone",
        "Color" => "color",
        "Domain" => "domain-name",
        "Version" => "version",
        "IP" => "ip",
        "Route" => "route",
        "URL" => "url",
        "Permission" => "permission",
        "Port" => "port",
        "Hostname" => "hostname",
        "Hashed String" => "hashed-string",
        "Date" | "DateTime" | "DateTime64" => "date-time",
        "Buffer" | "File" => "buffer",
        _ => return None,
    })
}

fn category_display_label(category: &str) -> &'static str {
    match category {
        "project" => "Project & Core",
        "incidents" => "Incidents",
        "alerts" => "Alerts",
        "monitors" => "Monitors",
        "on-call" => "On-Call Duty",
        "status-pages" => "Status Pages",
        "telemetry" => "Telemetry",
        "slos" => "SLOs",
        "services" => "Services",
        "infrastructure" => "Infrastructure",
        "kubernetes" => "Kubernetes",
        "cloud" => "Cloud",
        "cloud-costs" => "Cloud Costs",
        "workflows" => "Workflows",
        "security" => "Security",
        "data-security" => "Data Security",
        "data-observability" => "Data Observability",
        "ai" => "AI",
        "teams" => "Teams & Users",
        "billing" => "Billing",
        _ => "Resources",
    }
}

fn format_permission_list(perms: &[&str]) -> String {
    perms
        .iter()
        .map(|p| ou_schema_ir::permission_display_title(p))
        .collect::<Vec<_>>()
        .join(", ")
}

fn titled_perms_json(perms: &[&str]) -> Vec<serde_json::Value> {
    if is_api_excluded_perms(perms) {
        return Vec::new();
    }
    perms
        .iter()
        .map(|p| {
            serde_json::json!({
                "key": p,
                "title": ou_schema_ir::permission_display_title(p),
            })
        })
        .collect()
}

fn build_resource_detail_context(res: &ReferenceResource) -> serde_json::Value {
    let kind = if res.is_analytics {
        "ClickHouse Analytics"
    } else {
        "Database"
    };
    let category = category_display_label(api_resource_category(&res.table_name));
    if let Some(pg) = ou_schema_ir::find_pg_table(&res.table_name) {
        let can_create = !is_api_excluded_perms(pg.create_permissions());
        let can_read = !is_api_excluded_perms(pg.read_permissions());
        let can_update = !is_api_excluded_perms(pg.update_permissions());
        let can_delete = !is_api_excluded_perms(pg.delete_permissions());
        let required_on_create: HashSet<&'static str> =
            pg_fields_required_on_create(pg).into_iter().collect();
        let mut fields: Vec<serde_json::Value> = pg
            .columns()
            .iter()
            .map(|c| {
                let col_type = c.column_type.unwrap_or(c.sql_type);
                serde_json::json!({
                    "name": c.name,
                    "column_type": col_type,
                    "type_path": data_type_slug_for_column(col_type),
                    "required": required_on_create.contains(c.name),
                    "nullable": c.nullable,
                    "read_only": c.computed || c.server_owned == Some("always"),
                    "secret": c.secret || c.hashed,
                    "shown_once": c.shown_once,
                    "default_value": c.default_value.filter(|d| !d.is_empty() && *d != "<fn>"),
                    "allowed_values": c.allowed_values(),
                    "description": c.description.unwrap_or(""),
                    "read_perms": format_permission_list(effective_pg_column_read_permissions(pg, c)),
                    "create_perms": format_permission_list(effective_pg_column_create_permissions(pg, c)),
                    "update_perms": format_permission_list(effective_pg_column_update_permissions(pg, c)),
                })
            })
            .collect();
        for rel in pg.relations() {
            if rel.relation_type != "many-to-many" || pg.find_column(rel.property_name).is_some() {
                continue;
            }
            fields.push(serde_json::json!({
                "name": rel.property_name,
                "column_type": "Entity Array",
                "type_path": data_type_slug_for_column("Entity Array"),
                "required": required_on_create.contains(rel.property_name),
                "nullable": rel.nullable,
                "read_only": rel.read_only || rel.server_owned == Some("always"),
                "secret": false,
                "shown_once": false,
                "default_value": serde_json::Value::Null,
                "allowed_values": Vec::<&str>::new(),
                "description": rel.description.unwrap_or(""),
                "read_perms": format_permission_list(rel.read_permissions()),
                "create_perms": format_permission_list(rel.create_permissions()),
                "update_perms": format_permission_list(rel.update_permissions()),
            }));
        }
        return serde_json::json!({
            "api_base": format!("/api{}", res.crud_api_path),
            "kind": kind,
            "category": category,
            "table_description": pg.table_description.unwrap_or(""),
            "can_create": can_create,
            "can_read": can_read,
            "can_update": can_update,
            "can_delete": can_delete,
            "can_count_by_group": can_read,
            "create_perms": titled_perms_json(pg.create_permissions()),
            "read_perms": titled_perms_json(pg.read_permissions()),
            "update_perms": titled_perms_json(pg.update_permissions()),
            "delete_perms": titled_perms_json(pg.delete_permissions()),
            "fields": fields,
        });
    }
    if let Some(ch) = ou_schema_ir::find_ch_table(&res.table_name) {
        let can_read = !is_api_excluded_perms(ch.read_permissions());
        let fields: Vec<serde_json::Value> = ch
            .columns()
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.key,
                    "column_type": c.column_type,
                    "type_path": data_type_slug_for_column(c.column_type),
                    "required": false,
                    "nullable": !c.required,
                    "read_only": false,
                    "secret": false,
                    "shown_once": false,
                    "default_value": serde_json::Value::Null,
                    "allowed_values": Vec::<&str>::new(),
                    "description": "",
                    "read_perms": format_permission_list(ch.read_permissions()),
                    "create_perms": "",
                    "update_perms": "",
                })
            })
            .collect();
        return serde_json::json!({
            "api_base": format!("/api{}", res.crud_api_path),
            "kind": kind,
            "category": category,
            "table_description": "",
            "can_create": false,
            "can_read": can_read,
            "can_update": false,
            "can_delete": false,
            "can_count_by_group": false,
            "create_perms": Vec::<serde_json::Value>::new(),
            "read_perms": titled_perms_json(ch.read_permissions()),
            "update_perms": Vec::<serde_json::Value>::new(),
            "delete_perms": Vec::<serde_json::Value>::new(),
            "fields": fields,
        });
    }
    serde_json::Value::Null
}

fn render_guide_body_html(
    page: &str,
    lang: &str,
    public_origin: &str,
    catalog: &ReferenceCatalog,
) -> String {
    let origin = public_origin.trim_end_matches('/');
    match page {
        "introduction" => {
            let cards: String = catalog
                .featured_resources()
                .into_iter()
                .map(|r| {
                    format!(
                        r#"<a class="ref-card" href="/reference/{lang}/{}"><strong>{}</strong><span>/api{}</span></a>"#,
                        escape_html_attribute(&r.path),
                        escape_html_attribute(&r.name),
                        escape_html_attribute(&r.crud_api_path)
                    )
                })
                .collect();
            format!(
                r#"<h2>Base URL</h2>
<p>All REST API requests are served over HTTPS under <code>{origin}/api</code> using JSON request and response bodies.</p>
<h2>Authentication</h2>
<p>Pass your project API key in the <code>APIKey</code> HTTP header on every request. See the <a href="/reference/{lang}/authentication">Authentication guide</a>.</p>
<h2>Featured Resources</h2>
<div class="ref-card-grid">{cards}</div>
<h2>OpenAPI Specification</h2>
<p>Download the machine-readable OpenAPI 3.0.0 specification at <a href="{origin}/api/openapi/spec">{origin}/api/openapi/spec</a> or build a scoped URL on the <a href="/reference/{lang}/openapi">OpenAPI Spec page</a>.</p>"#,
                origin = escape_html_attribute(origin)
            )
        }
        "authentication" => format!(
            r#"<h2>Project API Keys</h2>
<p>Create a Project API key in the OneUptime Dashboard under <strong>Project Settings &rarr; API Keys</strong>, assign only the roles or granular permissions your automation needs, and send it in the <code>APIKey</code> request header.</p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre>curl -X POST "{origin}/api/monitor/get-list" \
  -H "Content-Type: application/json" \
  -H "APIKey: YOUR_PROJECT_API_KEY" \
  -d '{{"query": {{}}, "select": {{"_id": true, "name": true}}, "limit": 10, "skip": 0}}'</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre>const response = await fetch("{origin}/api/monitor/get-list", {{
  method: "POST",
  headers: {{ "Content-Type": "application/json", "APIKey": process.env.ONEUPTIME_API_KEY }},
  body: JSON.stringify({{ query: {{}}, select: {{ _id: true, name: true }}, limit: 10, skip: 0 }}),
}});</pre></div>
<h2>Security &amp; Status Codes</h2>
<ul>
<li><code>401 Unauthorized</code>: Missing, malformed, or expired API key.</li>
<li><code>403 Forbidden</code>: Valid API key, but it lacks permission for the requested operation or column.</li>
<li>API key secrets are shown only once on creation; OneUptime stores only their hash.</li>
</ul>"#,
            origin = escape_html_attribute(origin)
        ),
        "pagination" => format!(
            r#"<h2>Paging with <code>limit</code> and <code>skip</code></h2>
<p>Every <code>POST /api/&lt;resource&gt;/get-list</code> endpoint accepts <code>limit</code> (1&ndash;1000, default 10), <code>skip</code> (default 0), <code>sort</code> (<code>ASC</code> or <code>DESC</code>), and optional <code>countUpTo</code> to cap expensive total counts on large tables.</p>
<div class="ref-code"><div class="ref-code__bar"><span>Request Body</span></div><pre>{{
  "query": {{}},
  "select": {{ "_id": true, "name": true, "createdAt": true }},
  "sort": {{ "createdAt": "DESC" }},
  "limit": 25,
  "skip": 0,
  "countUpTo": 500
}}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>Response</span></div><pre>{{
  "data": [{{ "_id": "01900000-0000-7000-8000-000000000001", "name": "Production API", "createdAt": "2026-01-01T00:00:00.000Z" }}],
  "count": 1,
  "isCountCapped": false
}}</pre></div>
<h2>Iterating All Pages</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript</span></div><pre>let skip = 0;
const limit = 100;
while (true) {{
  const res = await fetch("{origin}/api/monitor/get-list", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json", "APIKey": "YOUR_API_KEY" }},
    body: JSON.stringify({{ query: {{}}, select: {{ _id: true, name: true }}, limit, skip }}),
  }}).then((r) =&gt; r.json());
  if (!res.data || res.data.length === 0) break;
  skip += res.data.length;
  if (skip &gt;= res.count) break;
}}</pre></div>"#,
            origin = escape_html_attribute(origin)
        ),
        "errors" => r#"<h2>Error Response Format</h2>
<p>All non-2xx responses return a JSON object describing what went wrong:</p>
<div class="ref-code"><div class="ref-code__bar"><span>JSON</span></div><pre>{ "error": "You do not have permission to read Monitor." }</pre></div>
<h2>HTTP Status Codes</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Code</th><th>Name</th><th>Meaning</th></tr></thead>
<tbody>
<tr><td><code>400</code></td><td>Bad Request</td><td>Malformed JSON, invalid filter operator, or missing required field.</td></tr>
<tr><td><code>401</code></td><td>Unauthorized</td><td>Missing or invalid <code>APIKey</code> or session token.</td></tr>
<tr><td><code>402</code></td><td>Payment Required</td><td>Feature requires a higher subscription plan.</td></tr>
<tr><td><code>403</code></td><td>Forbidden</td><td>Authenticated caller does not hold the required permission.</td></tr>
<tr><td><code>404</code></td><td>Not Found</td><td>Record does not exist, belongs to another project, or is unreadable.</td></tr>
<tr><td><code>405</code></td><td>Project Not Found</td><td>Referenced project does not exist or is inaccessible.</td></tr>
<tr><td><code>408</code></td><td>Request Timeout</td><td>Server timed out while completing the request.</td></tr>
<tr><td><code>422</code></td><td>Not Authorized</td><td>Operation failed domain authorization or validation rules.</td></tr>
<tr><td><code>429</code></td><td>Too Many Requests</td><td>Rate limit exceeded; honor the <code>Retry-After</code> header.</td></tr>
<tr><td><code>500</code></td><td>Internal Server Error</td><td>Unexpected server failure; safe to retry idempotent reads.</td></tr>
</tbody></table></div>"#
            .to_string(),
        "permissions" => {
            let total = ou_schema_ir::permission_titles().len();
            let sample_rows: String = ou_schema_ir::permission_titles()
                .iter()
                .filter(|&&(k, _)| {
                    matches!(
                        k,
                        "ProjectOwner"
                            | "ProjectAdmin"
                            | "ProjectMember"
                            | "ProjectViewer"
                            | "CreateProjectMonitor"
                            | "ReadProjectMonitor"
                            | "EditProjectMonitor"
                            | "DeleteProjectMonitor"
                            | "CreateProjectIncident"
                            | "ReadProjectIncident"
                            | "CreateStatusPage"
                            | "ReadStatusPage"
                    )
                })
                .map(|&(k, title)| {
                    format!(
                        "<tr><td><code>{}</code></td><td>{}</td></tr>",
                        escape_html_attribute(k),
                        escape_html_attribute(title)
                    )
                })
                .collect();
            format!(
                r#"<h2>Role &amp; Granular Permissions</h2>
<p>OneUptime enforces both table-level and column-level permissions on every API call. Across the platform there are <strong>{total}</strong> permission keys covering built-in project/product roles and granular create/read/edit/delete permissions.</p>
<p>Pass <code>"readableColumnsOnly": true</code> on list or get-item calls to silently omit fields your API key may not read rather than returning <code>403 Forbidden</code>.</p>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Permission Key</th><th>Display Title</th></tr></thead>
<tbody>{sample_rows}</tbody></table></div>
<p>See the complete auto-generated catalog in the <a href="/docs/{lang}/permissions/reference">Permission Reference documentation</a>.</p>"#
            )
        }
        "openapi" => {
            let group_links: String = API_RESOURCE_CATEGORY_ORDER
                .iter()
                .map(|cat| {
                    format!(
                        r#"<a class="ref-card" href="{origin}/api/openapi/spec?group={cat}" target="_blank" rel="noopener noreferrer"><strong>{}</strong><span>?group={cat}</span></a>"#,
                        category_display_label(cat),
                        origin = escape_html_attribute(origin)
                    )
                })
                .collect();
            format!(
                r#"<h2>OpenAPI 3.0.0 Specification</h2>
<p>OneUptime serves a deterministic OpenAPI 3.0.0 specification at <code>{origin}/api/openapi/spec</code> (pass <code>?version=3.1</code> for OpenAPI 3.1.0, and <code>Accept-Encoding: gzip</code> for compressed downloads).</p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre>curl --compressed "{origin}/api/openapi/spec" -o oneuptime-openapi.json</pre></div>
<h2>Scoped Group Specs</h2>
<p>Filter the spec to one or more resource groups with <code>?group=incidents,monitors</code> for faster imports in Swagger Editor, Postman, and code generators:</p>
<div class="ref-card-grid">{group_links}</div>"#,
                origin = escape_html_attribute(origin)
            )
        }
        "status" => format!(
            r#"<h2>Health &amp; Readiness Endpoints</h2>
<p>Use the unauthenticated status routes for load-balancer health checks and Kubernetes liveness/readiness probes:</p>
<ul>
<li><code>GET {origin}/api/status</code> &mdash; overall API status</li>
<li><code>GET {origin}/api/status/live</code> &mdash; process liveness probe</li>
<li><code>GET {origin}/api/status/ready</code> &mdash; database and cache readiness probe</li>
</ul>"#,
            origin = escape_html_attribute(origin)
        ),
        "data-types" => {
            let rows: String = REFERENCE_DATA_TYPES
                .iter()
                .map(|dt| {
                    format!(
                        r#"<tr><td><a href="/reference/{lang}/{}"><code>{}</code></a></td><td>{}</td><td>{}</td></tr>"#,
                        dt.path,
                        escape_html_attribute(dt.name),
                        dt.category.unwrap_or("Core"),
                        escape_html_attribute(dt.description)
                    )
                })
                .collect();
            format!(
                r#"<h2>All OneUptime Data Types ({})</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Type</th><th>Category</th><th>Description</th></tr></thead>
<tbody>{rows}</tbody></table></div>"#,
                REFERENCE_DATA_TYPES.len()
            )
        }
        "master-admin-apis" => {
            let rows: String = MASTER_ADMIN_API_TABLES
                .iter()
                .map(|t| {
                    let slug = pascal_case_to_dashes(t);
                    format!(
                        r#"<li><a href="/reference/{lang}/{slug}"><code>{t}</code></a></li>"#
                    )
                })
                .collect();
            format!(
                r#"<h2>Self-Hosted Master Admin Access</h2>
<p>On self-hosted deployments (where billing is disabled), Master Admin endpoints allow global user, project, and instance administration.</p>
<h3>Master Admin Resources</h3>
<ul>{rows}</ul>"#
            )
        }
        _ => String::new(),
    }
}

fn render_data_type_body_html(dt: &ReferenceDataType) -> String {
    let example_json = match dt.path {
        "object-id" => r#""01900000-0000-7000-8000-000000000001""#,
        "date-time" => r#""2026-01-15T10:30:00.000Z""#,
        "email" => r#""oncall@example.com""#,
        "phone" => r#""+14155550199""#,
        "color" => r##""#3498db""##,
        "domain-name" => r#""status.example.com""#,
        "version" => r#""18.8.0""#,
        "ip" => r#""203.0.113.10""#,
        "url" => r#""https://api.example.com/health""#,
        "route" => r#""/api/health""#,
        "hostname" => r#""api.example.com""#,
        "port" => "443",
        "positive-number" => "5",
        "decimal" => "99.95",
        "equal-to" => r#"{ "_type": "EqualTo", "value": "Website" }"#,
        "equal-to-or-null" => {
            r#"{ "_type": "EqualToOrNull", "value": "01900000-0000-7000-8000-000000000001" }"#
        }
        "not-equal" => r#"{ "_type": "NotEqual", "value": "Manual" }"#,
        "search" => r#"{ "_type": "Search", "value": "production" }"#,
        "greater-than" => r#"{ "_type": "GreaterThan", "value": 100 }"#,
        "greater-than-or-equal" => r#"{ "_type": "GreaterThanOrEqual", "value": 100 }"#,
        "greater-than-or-null" => {
            r#"{ "_type": "GreaterThanOrNull", "value": "2026-01-01T00:00:00.000Z" }"#
        }
        "less-than" => r#"{ "_type": "LessThan", "value": 500 }"#,
        "less-than-or-equal" => r#"{ "_type": "LessThanOrEqual", "value": 500 }"#,
        "less-than-or-null" => {
            r#"{ "_type": "LessThanOrNull", "value": "2026-12-31T23:59:59.000Z" }"#
        }
        "in-between" => {
            r#"{ "_type": "InBetween", "startValue": "2026-01-01T00:00:00.000Z", "endValue": "2026-01-31T23:59:59.000Z" }"#
        }
        "includes" => {
            r#"{ "_type": "Includes", "value": ["01900000-0000-7000-8000-000000000001"] }"#
        }
        "is-null" => r#"{ "_type": "IsNull" }"#,
        "not-null" => r#"{ "_type": "NotNull" }"#,
        "owned-by" => {
            r#"{ "_type": "OwnedBy", "userIds": ["01900000-0000-7000-8000-000000000001"], "teamIds": [] }"#
        }
        "monitor-steps" => {
            r#"{ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [], "defaultMonitorStatusId": "01900000-0000-7000-8000-000000000002" } }"#
        }
        "recurring" => {
            r#"{ "_type": "Recurring", "value": { "intervalType": "Minute", "intervalCount": { "_type": "PositiveNumber", "value": 5 } } }"#
        }
        "filter-condition" => r#""All""#,
        _ => r#"{ "_type": "Object", "value": {} }"#,
    };
    let cat_badge = dt.category.unwrap_or("Core");
    format!(
        r#"<div class="ref-endpoint-badge"><span class="ref-pill">{cat_badge}</span><code>{}</code></div>
<h2>JSON Representation</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JSON Example</span></div><pre>{}</pre></div>"#,
        escape_html_attribute(dt.name),
        escape_html_attribute(example_json)
    )
}

impl ApiReferenceEngine {
    /// Creates a new `ApiReferenceEngine` backed by `ou-schema-ir`.
    pub fn new(
        public_origin: impl Into<String>,
        is_billing_enabled: bool,
        static_root: Option<PathBuf>,
    ) -> Self {
        let locales = load_reference_locales(static_root.as_deref());
        let mut jinja = Environment::new();
        let _ = jinja.add_template("reference_page", REFERENCE_PAGE_TEMPLATE);
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            catalog: ReferenceCatalog::from_schema_ir(is_billing_enabled),
            static_root,
            site_links: None,
            locales,
            page_cache: FutureCache::builder()
                .max_capacity(2000)
                .time_to_live(Duration::from_secs(600))
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            search_index_cache: RwLock::new(HashMap::new()),
            jinja,
        }
    }

    /// The same engine, drawing each page's links as `reader` reads them for its request.
    pub fn with_site_links(mut self, reader: Arc<dyn DocsSiteLinksReader>) -> Self {
        self.site_links = Some(reader);
        self
    }

    /// What a page asked for with `headers` links to (`DocsSiteLinksStore.getLinks`): none
    /// without the server's settings, and the page links to what it always did.
    pub async fn site_links(&self, headers: &HeaderMap) -> Option<DocsSiteLinks> {
        read_links(self.site_links.as_ref(), headers).await
    }

    fn locale_str<'a>(&'a self, lang: &str, key: &str, fallback: &'a str) -> &'a str {
        let lookup = |code: &str| {
            self.locales
                .get(code)?
                .get("ui")?
                .get(key)?
                .as_str()
                .filter(|s| !s.is_empty())
        };
        lookup(lang)
            .or_else(|| lookup(DEFAULT_DOCS_LANGUAGE))
            .unwrap_or(fallback)
    }

    /// Generates `/reference/sitemap.xml`.
    pub fn generate_sitemap_xml(&self) -> String {
        // Sitemap.ts's sitemap, as buildSitemapXml writes one: every page the navigation lists,
        // at its English address, a line for each element.
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
        );
        for page in self.catalog.navigation_pages() {
            let loc = escape_sitemap_text(&format!(
                "{}/reference/{DEFAULT_DOCS_LANGUAGE}/{page}",
                self.public_origin
            ));
            xml.push_str(&format!("  <url>\n    <loc>{loc}</loc>\n  </url>\n"));
        }
        xml.push_str("</urlset>\n");
        xml
    }

    /// Builds and caches the raw + gzipped `/reference/search-index/:lang.json` payload
    /// matching Node's `RenderContext.getSearchIndexPayloadForLanguage` (`{ lang, entries }`,
    /// where `docs.js:1092` reads `payload.entries` with `name`, `slug`, `apiPath`, `section`).
    pub fn get_search_index_payload(&self, lang: &str) -> Arc<CachedSearchIndexPayload> {
        if let Some(cached) = self.search_index_cache.read().get(lang) {
            return Arc::clone(cached);
        }
        let guides_label = self.locale_str(lang, "guides", "Guides").to_string();
        let featured_label = self
            .locale_str(lang, "featuredResources", "Featured")
            .to_string();
        let resources_label = self.locale_str(lang, "resources", "Resources").to_string();
        let data_types_label = self.locale_str(lang, "dataTypes", "Data Types").to_string();

        let mut entries = Vec::new();
        for &(slug, title) in STATIC_GUIDE_PAGES {
            entries.push(ReferenceSearchEntry {
                name: title.to_string(),
                slug: slug.to_string(),
                title: title.to_string(),
                section: guides_label.clone(),
                section_id: "guides".to_string(),
                description: format!("OneUptime API Reference guide for {title}."),
                path: slug.to_string(),
                url: format!("/reference/{lang}/{slug}"),
                api_path: String::new(),
            });
        }
        if !self.catalog.is_billing_enabled {
            entries.push(ReferenceSearchEntry {
                name: MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                slug: MASTER_ADMIN_GUIDE_PAGE.0.to_string(),
                title: MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                section: guides_label,
                section_id: "guides".to_string(),
                description: "Self-hosted Master Admin API authentication and endpoints."
                    .to_string(),
                path: MASTER_ADMIN_GUIDE_PAGE.0.to_string(),
                url: format!("/reference/{lang}/{}", MASTER_ADMIN_GUIDE_PAGE.0),
                api_path: String::new(),
            });
        }
        for dt in REFERENCE_DATA_TYPES {
            entries.push(ReferenceSearchEntry {
                name: dt.name.to_string(),
                slug: dt.path.to_string(),
                title: dt.name.to_string(),
                section: data_types_label.clone(),
                section_id: "data-types".to_string(),
                description: dt.description.to_string(),
                path: dt.path.to_string(),
                url: format!("/reference/{lang}/{}", dt.path),
                api_path: String::new(),
            });
        }
        for res in &self.catalog.resources {
            let desc = ou_schema_ir::find_pg_table(&res.table_name)
                .and_then(|t| t.table_description)
                .filter(|d| !d.is_empty())
                .map_or_else(
                    || format!("API endpoints for {}", res.name),
                    ToString::to_string,
                );
            entries.push(ReferenceSearchEntry {
                name: res.name.clone(),
                slug: res.path.clone(),
                title: res.name.clone(),
                section: if res.is_featured {
                    featured_label.clone()
                } else {
                    resources_label.clone()
                },
                section_id: if res.is_featured {
                    "featured".to_string()
                } else {
                    "resources".to_string()
                },
                description: desc,
                path: res.path.clone(),
                url: format!("/reference/{lang}/{}", res.path),
                api_path: format!("/api{}", res.crud_api_path),
            });
        }
        let envelope = ReferenceSearchIndexResponse {
            lang: lang.to_string(),
            entries,
        };
        let body_vec = serde_json::to_vec(&envelope).unwrap_or_default();
        let gzip_vec = gzip_bytes_level5(&body_vec).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(&body_vec);
        let hash = hex::encode(hasher.finalize());
        let payload = Arc::new(CachedSearchIndexPayload {
            body: Bytes::from(body_vec),
            gzip: Bytes::from(gzip_vec),
            hash,
        });
        self.search_index_cache
            .write()
            .insert(lang.to_string(), Arc::clone(&payload));
        payload
    }

    /// Renders a styled `/reference/:lang/:page` HTML document via `minijinja` with full sidebar
    /// navigation, model fields, permissions, endpoints, guides, and data type documentation.
    ///
    /// Its top bar's chat, Support and GitHub (`links`) follow the server's Help and Support
    /// settings (`views/partials/nav.ejs`): OneUptime's community Slack, the server's own chat
    /// for a signed-in reader, or none; the server's help page, or none; GitHub none once it is
    /// hidden. Without the settings the bar links to what it always did.
    pub async fn render_page_html(
        &self,
        lang: &str,
        page: &str,
        links: Option<&DocsSiteLinks>,
    ) -> Option<String> {
        if !self.catalog.is_valid_page(page) {
            return None;
        }
        let cache_key = format!("{lang}|{page}|{}", DocsSiteLinks::cache_key(links));
        if let Some(cached) = self.page_cache.get(&cache_key).await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return Some(cached);
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);

        let dir = docs_language_direction(lang);
        let mut is_data_type_page = false;
        let mut resource_detail: Option<serde_json::Value> = None;
        let mut body_html = String::new();
        let (title, description, examples) =
            if let Some(&(_, guide_title)) = STATIC_GUIDE_PAGES.iter().find(|&&(s, _)| s == page) {
                body_html = render_guide_body_html(page, lang, &self.public_origin, &self.catalog);
                (
                    guide_title.to_string(),
                    format!("OneUptime API Reference guide for {guide_title}."),
                    None,
                )
            } else if !self.catalog.is_billing_enabled && page == MASTER_ADMIN_GUIDE_PAGE.0 {
                body_html = render_guide_body_html(page, lang, &self.public_origin, &self.catalog);
                (
                    MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                    "Self-hosted Master Admin API authentication and endpoints.".to_string(),
                    None,
                )
            } else if let Some(dt) = self.catalog.data_types_by_path.get(page) {
                is_data_type_page = true;
                body_html = render_data_type_body_html(dt);
                (dt.name.to_string(), dt.description.to_string(), None)
            } else {
                let res = self.catalog.find_resource(page)?;
                let kind = if res.is_analytics {
                    "ClickHouse Analytics"
                } else {
                    "Database"
                };
                let desc = format!(
                    "{kind} resource `{}` served at `/api{}`.",
                    res.table_name, res.crud_api_path
                );
                let ex = generate_model_code_examples(res, &self.public_origin);
                let detail = build_resource_detail_context(res);
                if !detail.is_null() {
                    resource_detail = Some(detail);
                }
                (res.name.clone(), desc, Some(ex))
            };

        let translated = TRANSLATED_REFERENCE_PAGES.contains(&page);
        let canonical_lang = if translated && is_supported_docs_language(lang) {
            lang
        } else {
            DEFAULT_DOCS_LANGUAGE
        };
        let canonical_url = format!("{}/reference/{canonical_lang}/{page}", self.public_origin);
        let x_default_url = format!(
            "{}/reference/{DEFAULT_DOCS_LANGUAGE}/{page}",
            self.public_origin
        );
        let hreflang_alternates: Vec<BTreeMap<&str, String>> = SUPPORTED_DOCS_LANGUAGES
            .iter()
            .filter(|_| translated)
            .map(|l| {
                BTreeMap::from([
                    ("code", l.code.to_string()),
                    (
                        "href",
                        format!("{}/reference/{}/{page}", self.public_origin, l.code),
                    ),
                ])
            })
            .collect();
        let featured: Vec<serde_json::Value> = self
            .catalog
            .featured_resources()
            .into_iter()
            .map(|r| serde_json::json!({ "name": r.name, "path": r.path }))
            .collect();

        let mut nav_guides: Vec<serde_json::Value> = STATIC_GUIDE_PAGES
            .iter()
            .map(|&(slug, gtitle)| serde_json::json!({ "path": slug, "title": gtitle }))
            .collect();
        if !self.catalog.is_billing_enabled {
            nav_guides.push(serde_json::json!({
                "path": MASTER_ADMIN_GUIDE_PAGE.0,
                "title": MASTER_ADMIN_GUIDE_PAGE.1
            }));
        }
        let nav_resource_categories: Vec<serde_json::Value> = API_RESOURCE_CATEGORY_ORDER
            .iter()
            .filter_map(|cat| {
                let items: Vec<serde_json::Value> = self
                    .catalog
                    .resources
                    .iter()
                    .filter(|r| api_resource_category(&r.table_name) == *cat)
                    .map(|r| serde_json::json!({ "name": r.name, "path": r.path }))
                    .collect();
                if items.is_empty() {
                    return None;
                }
                let is_open = items
                    .iter()
                    .any(|it| it.get("path").and_then(|v| v.as_str()) == Some(page));
                Some(serde_json::json!({
                    "id": cat,
                    "label": category_display_label(cat),
                    "is_open": is_open,
                    "items": items
                }))
            })
            .collect();
        let nav_data_types: Vec<serde_json::Value> = REFERENCE_DATA_TYPES
            .iter()
            .map(|dt| serde_json::json!({ "name": dt.name, "path": dt.path }))
            .collect();

        let meta_description = escape_html_attribute(&description);
        // `nav.ejs`'s `referenceChat`, `referenceSupportUrl` and `isReferenceGitHubShown`.
        let chat = match links {
            Some(links) => links.chat.clone(),
            None => Some(ChatLink {
                url: ONEUPTIME_CHAT_URL.to_string(),
                kind: ChatKind::Slack,
                is_one_uptime: true,
            }),
        };
        let chat_title = chat.as_ref().map(|chat| match chat.kind {
            ChatKind::Slack => self.locale_str(lang, "slack", "Slack"),
            ChatKind::MicrosoftTeams => self.locale_str(lang, "microsoftTeams", "Microsoft Teams"),
            ChatKind::Other => self.locale_str(lang, "chat", "Chat"),
        });
        let support_url = match links {
            Some(links) => links.support_url.clone(),
            None => Some(DOCS_DEFAULT_SUPPORT_URL.to_string()),
        };
        let is_support_own = support_url
            .as_deref()
            .is_some_and(|url| url != DOCS_DEFAULT_SUPPORT_URL);
        let is_github_shown = links.is_none_or(|links| links.is_github_shown);
        let page_context = context! {
            lang => lang,
            dir => dir,
            page => page,
            title => title,
            description => description,
            meta_description => meta_description,
            canonical_url => canonical_url,
            x_default_url => x_default_url,
            hreflang_alternates => hreflang_alternates,
            featured => featured,
            nav_guides => nav_guides,
            nav_resource_categories => nav_resource_categories,
            nav_data_types => nav_data_types,
            is_data_type_page => is_data_type_page,
            supported_languages => SUPPORTED_DOCS_LANGUAGES,
            resource_detail => resource_detail,
            examples => examples,
            body_html => body_html,
            is_billing_enabled => self.catalog.is_billing_enabled,
            ui_meta_title_suffix => self.locale_str(lang, "metaTitleSuffix", "OneUptime API Reference"),
            ui_guides => self.locale_str(lang, "guides", "Guides"),
            ui_featured => self.locale_str(lang, "featuredResources", "Featured Resources"),
            ui_data_types => self.locale_str(lang, "dataTypes", "Data Types"),
            ui_search_placeholder => self.locale_str(lang, "searchPlaceholder", "Search the API reference..."),
            ui_switch_language => self.locale_str(lang, "switchLanguage", "Switch language"),
            ui_site_links => self.locale_str(lang, "siteLinksAria", "Site links"),
            ui_home => self.locale_str(lang, "home", "Home"),
            ui_support => self.locale_str(lang, "support", "Support"),
            ui_github => self.locale_str(lang, "github", "GitHub"),
            chat => chat,
            chat_title => chat_title,
            support_url => support_url,
            is_support_own => is_support_own,
            is_github_shown => is_github_shown,
        };
        let template = self.jinja.get_template("reference_page").ok()?;
        let rendered = template.render(page_context).ok()?;

        self.page_cache.insert(cache_key, rendered.clone()).await;
        Some(rendered)
    }

    /// Builds the complete `/reference` Axum router, including `/reference/fonts/*`,
    /// `/reference/assets/*`, and `/reference/favicon.ico` alongside `/reference/static/*`.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/reference", get(reference_root_redirect))
            .route("/reference/sitemap.xml", get(reference_sitemap))
            .route("/reference/favicon.ico", get(reference_favicon_asset))
            .route("/reference/fonts/{*path}", get(reference_fonts_asset))
            .route("/reference/assets/{*path}", get(reference_assets_asset))
            .route(
                "/reference/search-index/{lang_file}",
                get(reference_search_index),
            )
            .route("/reference/static/{*path}", get(reference_static_asset))
            .route("/reference/page-not-found", get(reference_legacy_not_found))
            .route("/reference/{seg}", get(reference_single_segment))
            .route("/reference/{lang}/{page}", get(reference_lang_page))
            .route(
                "/reference/{lang}/{page}/{*rest}",
                get(reference_fallback_not_found),
            )
            .with_state(self)
    }
}

/// A redirect to `location`: a language and a page the reference has, with the request's own
/// query at most, which is always a header value.
fn redirect(status: StatusCode, location: &str) -> Response {
    let headers: HeaderMap = HeaderValue::from_str(location)
        .into_iter()
        .map(|value| (header::LOCATION, value))
        .collect();
    (status, headers).into_response()
}

/// A header value as Node reads it: each byte a character (latin1).
fn latin1(value: &HeaderValue) -> String {
    value.as_bytes().iter().copied().map(char::from).collect()
}

/// A request header as Node reads `req.headers[name]`: a header sent more than once is one
/// value, its values joined with ", "; one not sent is "".
fn node_header(headers: &HeaderMap, name: header::HeaderName) -> String {
    headers
        .get_all(name)
        .iter()
        .map(latin1)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Index.ts's pickLanguage for an address that names no language: the first language of
/// Accept-Language whose primary subtag the reference has, whatever its weight; else English.
fn pick_language(headers: &HeaderMap) -> &'static str {
    pick_docs_language(None, Some(&node_header(headers, header::ACCEPT_LANGUAGE)))
}

fn with_query(target: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{target}?{q}"),
        _ => target.to_string(),
    }
}

fn reference_not_found_html(lang: &str) -> Response {
    let dir = docs_language_direction(lang);
    let html = format!(
        r#"<!DOCTYPE html><html lang="{lang}" dir="{dir}"><head><meta charset="utf-8"><title>Page not found | OneUptime API Reference</title></head><body><h1>404 - Page not found</h1></body></html>"#
    );
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response()
}

async fn reference_root_redirect(headers: HeaderMap) -> Response {
    let lang = pick_language(&headers);
    let mut response = redirect(
        StatusCode::FOUND,
        &format!("/reference/{lang}/introduction"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Language"));
    response
}

async fn reference_sitemap(State(engine): State<Arc<ApiReferenceEngine>>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        engine.generate_sitemap_xml(),
    )
        .into_response()
}

async fn reference_search_index(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    // Express's `:lang.json` takes a name of one character or more; any other name is the
    // reference's catch-all, its 404 page.
    let Some(lang) = lang_file
        .strip_suffix(".json")
        .filter(|lang| !lang.is_empty())
    else {
        return reference_not_found_html(DEFAULT_DOCS_LANGUAGE);
    };
    if !is_supported_docs_language(lang) {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"Unsupported language"}"#,
        )
            .into_response();
    }

    let payload = engine.get_search_index_payload(lang);
    let accepts_gzip = accepted_encodings(
        headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok()),
    )
    .contains(&PrecompressedEncoding::Gzip);

    let etag = payload.etag(accepts_gzip);
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    // A hex digest, with a suffix of its own: always a header value.
    resp_headers.extend(
        HeaderValue::from_str(&etag)
            .ok()
            .map(|value| (header::ETAG, value)),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(REFERENCE_SEARCH_INDEX_CACHE_CONTROL),
    );

    if request_is_fresh(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }

    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if accepts_gzip {
        resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        (
            StatusCode::OK,
            resp_headers,
            Body::from(payload.gzip.clone()),
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            resp_headers,
            Body::from(payload.body.clone()),
        )
            .into_response()
    }
}

fn serve_reference_static_rel(engine: &ApiReferenceEngine, rel: &str) -> Response {
    let Some(ref root) = engine.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rel.contains('\0') || rel.split(['/', '\\']).any(|s| s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let full = root.join(rel);
    if !full.starts_with(root) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match std::fs::read(&full) {
        Ok(data) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type_for_path(&full)),
                (header::CACHE_CONTROL, REFERENCE_STATIC_CACHE_CONTROL),
            ],
            data,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn reference_static_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &rel)
}

async fn reference_favicon_asset(State(engine): State<Arc<ApiReferenceEngine>>) -> Response {
    serve_reference_static_rel(&engine, "favicon.ico")
}

async fn reference_fonts_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &format!("fonts/{rel}"))
}

async fn reference_assets_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &format!("assets/{rel}"))
}

async fn reference_legacy_not_found(headers: HeaderMap) -> Response {
    let lang = pick_language(&headers);
    redirect(
        StatusCode::FOUND,
        &format!("/reference/{lang}/page-not-found"),
    )
}

async fn reference_single_segment(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(seg): AxumPath<String>,
    uri: Uri,
) -> Response {
    if is_supported_docs_language(&seg) {
        let target = with_query(&format!("/reference/{seg}/introduction"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    if engine.catalog.is_valid_page(&seg) {
        let target = with_query(&format!("/reference/{DEFAULT_DOCS_LANGUAGE}/{seg}"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    reference_not_found_html(DEFAULT_DOCS_LANGUAGE)
}

async fn reference_lang_page(
    State(engine): State<Arc<ApiReferenceEngine>>,
    headers: HeaderMap,
    AxumPath((lang, page)): AxumPath<(String, String)>,
) -> Response {
    if !is_supported_docs_language(&lang) {
        return reference_not_found_html(DEFAULT_DOCS_LANGUAGE);
    }
    if page == "page-not-found" {
        return reference_not_found_html(&lang);
    }
    let links = engine.site_links(&headers).await;
    match engine.render_page_html(&lang, &page, links.as_ref()).await {
        Some(html) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            html,
        )
            .into_response(),
        None => reference_not_found_html(&lang),
    }
}

async fn reference_fallback_not_found() -> Response {
    reference_not_found_html(DEFAULT_DOCS_LANGUAGE)
}

#[cfg(test)]
mod tests {
    use super::escape_html_attribute;

    #[test]
    fn escape_html_attribute_escapes_all_attribute_special_chars() {
        assert_eq!(
            escape_html_attribute(r#"A & B <tag> "quoted" 'single'"#),
            "A &amp; B &lt;tag&gt; &quot;quoted&quot; &#39;single&#39;"
        );
        assert_eq!(
            escape_html_attribute("Database resource `Monitor` served at `/api/monitor`."),
            "Database resource `Monitor` served at `/api/monitor`."
        );
    }
}
