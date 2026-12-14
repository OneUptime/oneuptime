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
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use minijinja::{context, Environment};
use moka::future::Cache as FutureCache;
use ou_schema_ir::{ch_tables, pg_tables, ChTableDescriptor, PgTableDescriptor};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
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

/// Generates deterministic JSON, `curl`, and JavaScript `fetch` examples directly from `resource`.
///
/// These are this crate's own: the Node reference draws a model's examples with its
/// CodeExampleGenerator (Utils/ModelEndpoints.ts), from the model's columns and their
/// documented examples, which the schema IR does not carry.
pub fn generate_model_code_examples(
    resource: &ReferenceResource,
    public_origin: &str,
) -> ModelCodeExamples {
    let base = public_origin.trim_end_matches('/');
    let endpoint_url = format!("{base}/api{}", resource.crud_api_path);

    let mut select_map = serde_json::Map::new();
    let mut create_data = serde_json::Map::new();
    let mut response_item = serde_json::Map::new();

    for col in resource.columns.iter().filter(|c| !c.secret).take(6) {
        select_map.insert(col.name.clone(), serde_json::Value::Bool(true));
        let sample = sample_value_for_type(&col.name, &col.column_type);
        response_item.insert(col.name.clone(), sample.clone());
        if !matches!(
            col.name.as_str(),
            "_id" | "createdAt" | "updatedAt" | "deletedAt" | "version"
        ) {
            create_data.insert(col.name.clone(), sample);
        }
    }
    if !select_map.contains_key("_id") {
        select_map.insert("_id".to_string(), serde_json::Value::Bool(true));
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
    let columns = t
        .columns()
        .iter()
        .map(|c| ReferenceColumnDoc {
            name: c.name.to_string(),
            column_type: c.column_type.unwrap_or(c.sql_type).to_string(),
            required: c.required,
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

/// Entry inside `/reference/search-index/:lang.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSearchEntry {
    /// Entry display title.
    pub title: String,
    /// Section category (`Guides`, `Featured`, `Resources`, `Data Types`).
    pub section: String,
    /// URL slug under `/reference/:lang/`.
    pub path: String,
    /// Localized href (`/reference/:lang/:path`).
    pub url: String,
    /// Optional REST API endpoint path (`/api/...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_path: Option<String>,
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
    /// Optional static asset root, served at `/reference/static/*`. Node's express.static
    /// serves its StaticPath at `/reference/*` (fonts, assets, favicon) ahead of every route;
    /// that mount, and a root in `FrontendHostState::new`, are not ported yet.
    pub static_root: Option<PathBuf>,
    /// Help-links cache discriminant (`ReferencePageCache` key component).
    pub help_links_key: String,
    /// Cached rendered HTML pages keyed by `(lang, page, help_links_key)`.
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
<title>{{ title }} | OneUptime API Reference</title>
<meta name="description" content="{{ meta_description }}">
<link rel="canonical" href="{{ canonical_url }}">
{% for alt in hreflang_alternates %}<link rel="alternate" hreflang="{{ alt.code }}" href="{{ alt.href }}">
{% endfor %}{% if hreflang_alternates %}<link rel="alternate" hreflang="x-default" href="{{ x_default_url }}">
{% endif %}</head>
<body data-page="{{ page }}" data-billing="{{ is_billing_enabled }}">
<nav aria-label="API Reference">
<section data-section="featured">
{% for res in featured %}<a href="/reference/{{ lang }}/{{ res.path }}">{{ res.name }}</a>
{% endfor %}</section>
</nav>
<main>
<h1>{{ title }}</h1>
<p>{{ description }}</p>
{% if examples %}
<section data-endpoint="{{ examples.endpointUrl }}">
<h2>List {{ title }}</h2>
<pre class="code-curl">{{ examples.curlList }}</pre>
<pre class="code-js">{{ examples.jsList }}</pre>
<h2>Create {{ title }}</h2>
<pre class="code-curl">{{ examples.curlCreate }}</pre>
<pre class="code-js">{{ examples.jsCreate }}</pre>
<h2>Example Response</h2>
<pre class="code-json">{{ examples.responseJson }}</pre>
</section>
{% endif %}
</main>
</body>
</html>"#;

impl ApiReferenceEngine {
    /// Creates a new `ApiReferenceEngine` backed by `ou-schema-ir`.
    pub fn new(
        public_origin: impl Into<String>,
        is_billing_enabled: bool,
        static_root: Option<PathBuf>,
    ) -> Self {
        let mut jinja = Environment::new();
        let _ = jinja.add_template("reference_page", REFERENCE_PAGE_TEMPLATE);
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            catalog: ReferenceCatalog::from_schema_ir(is_billing_enabled),
            static_root,
            help_links_key: "default".to_string(),
            page_cache: FutureCache::builder()
                .max_capacity(2000)
                .time_to_live(Duration::from_secs(600))
                .build(),
            search_index_cache: RwLock::new(HashMap::new()),
            jinja,
        }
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

    /// Builds and caches the raw + gzipped `/reference/search-index/:lang.json` payload.
    ///
    /// Not RenderContext.ts's payload yet: Node sends `{lang, entries}`, each entry with its
    /// name, slug, section and section id, description, API path and address, the section
    /// names in the reader's language, and takes the ETag from the digest's base64url. The
    /// schema IR carries no table descriptions and the reference's locales are not ported, so
    /// the entries here are `{title, section, path, url, apiPath}` in English, the ETag the
    /// digest in hex.
    pub fn get_search_index_payload(&self, lang: &str) -> Arc<CachedSearchIndexPayload> {
        if let Some(cached) = self.search_index_cache.read().get(lang) {
            return Arc::clone(cached);
        }
        let mut entries = Vec::new();
        for &(slug, title) in STATIC_GUIDE_PAGES {
            entries.push(ReferenceSearchEntry {
                title: title.to_string(),
                section: "Guides".to_string(),
                path: slug.to_string(),
                url: format!("/reference/{lang}/{slug}"),
                api_path: None,
            });
        }
        if !self.catalog.is_billing_enabled {
            entries.push(ReferenceSearchEntry {
                title: MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                section: "Guides".to_string(),
                path: MASTER_ADMIN_GUIDE_PAGE.0.to_string(),
                url: format!("/reference/{lang}/{}", MASTER_ADMIN_GUIDE_PAGE.0),
                api_path: None,
            });
        }
        for dt in REFERENCE_DATA_TYPES {
            entries.push(ReferenceSearchEntry {
                title: dt.name.to_string(),
                section: "Data Types".to_string(),
                path: dt.path.to_string(),
                url: format!("/reference/{lang}/{}", dt.path),
                api_path: None,
            });
        }
        for res in &self.catalog.resources {
            entries.push(ReferenceSearchEntry {
                title: res.name.clone(),
                section: if res.is_featured {
                    "Featured".to_string()
                } else {
                    "Resources".to_string()
                },
                path: res.path.clone(),
                url: format!("/reference/{lang}/{}", res.path),
                api_path: Some(format!("/api{}", res.crud_api_path)),
            });
        }
        // Neither can fail: the entries are strings, and gzip writes to memory.
        let body_vec = serde_json::to_vec(&entries).unwrap_or_default();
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

    /// Renders a `/reference/:lang/:page` HTML document via `minijinja` and caches it in `ReferencePageCache`.
    ///
    /// The page is this crate's own, not the Node reference's views: its navigation, translated
    /// text, Seo.ts's canonical and alternate addresses and ReferencePageCache.ts's gzip, ETag
    /// and 304 are not ported yet.
    pub async fn render_page_html(&self, lang: &str, page: &str) -> Option<String> {
        if !self.catalog.is_valid_page(page) {
            return None;
        }
        let cache_key = format!("{lang}|{page}|{}", self.help_links_key);
        if let Some(cached) = self.page_cache.get(&cache_key).await {
            return Some(cached);
        }

        let dir = docs_language_direction(lang);
        let (title, description, examples) =
            if let Some(&(_, guide_title)) = STATIC_GUIDE_PAGES.iter().find(|&&(s, _)| s == page) {
                (
                    guide_title.to_string(),
                    format!("OneUptime API Reference guide for {guide_title}."),
                    None,
                )
            } else if !self.catalog.is_billing_enabled && page == MASTER_ADMIN_GUIDE_PAGE.0 {
                (
                    MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                    "Self-hosted Master Admin API authentication and endpoints.".to_string(),
                    None,
                )
            } else if let Some(dt) = self.catalog.data_types_by_path.get(page) {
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
                (res.name.clone(), desc, Some(ex))
            };

        // Seo.ts: a page written in every language is its own canonical page
        // in each, with the others as alternates; any other page's canonical
        // is its English page, with no alternates.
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

        let meta_description = escape_html_attribute(&description);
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
            examples => examples,
            is_billing_enabled => self.catalog.is_billing_enabled,
        };
        // The template is this file's own, added in `new`: it is there, and renders.
        let template = self.jinja.get_template("reference_page").ok()?;
        let rendered = template.render(page_context).ok()?;

        self.page_cache.insert(cache_key, rendered.clone()).await;
        Some(rendered)
    }

    /// Builds the complete `/reference` Axum router.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/reference", get(reference_root_redirect))
            .route("/reference/sitemap.xml", get(reference_sitemap))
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

async fn reference_static_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    let Some(ref root) = engine.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rel.contains('\0') || rel.split(['/', '\\']).any(|s| s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let full = root.join(&rel);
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
    AxumPath((lang, page)): AxumPath<(String, String)>,
) -> Response {
    if !is_supported_docs_language(&lang) {
        return reference_not_found_html(DEFAULT_DOCS_LANGUAGE);
    }
    if page == "page-not-found" {
        return reference_not_found_html(&lang);
    }
    match engine.render_page_html(&lang, &page).await {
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
