//! APIReference resource catalog, data-type catalog, categories, and generated code examples.

use ou_schema_ir::{
    ch_tables, effective_pg_column_create_permissions, effective_pg_column_read_permissions,
    is_api_excluded_permissions, is_pg_column_required_in_create_schema,
    is_pg_relation_required_in_create_schema, pg_fields_required_on_create, pg_tables,
    ChTableDescriptor, PgTableDescriptor,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Cache-Control header emitted for `/reference/search-index/:lang.json`.
use super::*;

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
pub(super) const NAVIGATION_GUIDE_PAGES: &[&str] = &[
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
pub(super) const API_RESOURCE_CATEGORY_ORDER: &[&str] = &[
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
pub(super) fn escape_sitemap_text(text: &str) -> String {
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
pub(super) fn escape_html_attribute(text: &str) -> String {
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

pub(super) fn is_api_excluded_perms(perms: &[&str]) -> bool {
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
