//! APIReference resource catalog, data-type catalog and categories.

use super::guides::guides_of;
use ou_db_pg::DatabaseRequestType;
use ou_schema_ir::{ch_tables, pg_tables, ChTableDescriptor, PgTableDescriptor};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

/// What the telemetry resources are. The schema has no such words of an analytics table.
const ANALYTICS_DESCRIPTIONS: [(&str, &str); 10] = [
    (
        "AuditLogV2",
        "Immutable audit-trail records of actions taken within your project.",
    ),
    (
        "ChangeEventV1",
        "Change events (deployments, config changes, scaling) posted by CI/CD pipelines. Rendered as markers on metric charts so spikes can be correlated with what changed.",
    ),
    (
        "CloudCostV1",
        "What each connected cloud account cost: one figure per day, service, Region and, where the cloud reports it, resource, from AWS Cost Explorer, Azure Cost Management or a Google Cloud billing export. Each is kept billed (cost, before credits and refunds), amortized (amortizedCost, commitment fees spread over what they cover) and net (netCost, less credits, refunds and discounts), in the currency it is billed in, and in US dollars as the cloud converted it (costInUsd, amortizedCostInUsd, netCostInUsd; 0 where the cloud gave none). Query sums through /aggregate.",
    ),
    (
        "ExceptionItemV3",
        "Individual exception occurrences captured from your telemetry. Query application errors and their attributes over time.",
    ),
    (
        "KubernetesCostAllocationV1",
        "Kubernetes cost allocations \u{2014} pre-priced cpu/ram/gpu/pv/network cost per workload per time window, as computed by an in-cluster cost engine (OpenCost / Kubecost) and shipped by the OneUptime Kubernetes agent. Query spend by cluster, namespace, controller, pod, or label over time.",
    ),
    (
        "LogItemV3",
        "OpenTelemetry log records ingested from your services. Query, filter, and aggregate structured logs across your project.",
    ),
    (
        "MetricItemV3",
        "OpenTelemetry metric data points. Query and aggregate time-series telemetry for dashboards, alerts, and analysis.",
    ),
    (
        "SecurityEventItemV1",
        "SIEM signals normalized to OCSF and stored beside your observability data. Query, filter, and correlate security events from Google SecOps and other sources across your project.",
    ),
    (
        "SpanItemV3",
        "OpenTelemetry distributed-tracing spans. Each span is one operation within a trace; query and aggregate them to analyze latency and errors.",
    ),
    (
        "ThreatIntelIndicatorItemV1",
        "Normalized indicators of compromise (IOCs) ingested from STIX/TAXII threat-intelligence feeds. Matched against security-event observables to enrich events and open findings.",
    ),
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

/// categorizeApiResource (ApiResourceCategories.ts): a table's category, by the first rule a
/// prefix of which its name (lower case, letters and digits alone) starts with; "project" when
/// none does (single source of truth in `ou-schema-ir`).
pub use ou_schema_ir::api_resource_category;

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
    dashed
        .to_lowercase()
        .trim_matches(ou_config::js::is_whitespace)
        .to_string()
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
        name: "MonitorStepDnsMonitor",
        path: "monitor-step-dns-monitor",
        description: "Configuration for a DNS monitor step, defining the domain to look up, the record type, and the DNS server to ask.",
        category: Some("Monitor"),
    },
    ReferenceDataType {
        name: "MonitorStepSnmpMonitor",
        path: "monitor-step-snmp-monitor",
        description: "Configuration for an SNMP monitor step, defining the SNMP device connection and OIDs to query.",
        category: Some("Monitor"),
    },
];

/// The table that holds a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceTable {
    /// Records, in PostgreSQL.
    Records(&'static PgTableDescriptor),
    /// Telemetry, in ClickHouse.
    Telemetry(&'static ChTableDescriptor),
}

impl ResourceTable {
    /// The name of one of its records, as the server's refusals say it.
    pub(super) fn singular_name(self) -> &'static str {
        match self {
            Self::Records(table) => table.singular_name,
            Self::Telemetry(table) => table.singular_name,
        }
    }

    /// The permissions any one of which allows `operation`: none for one nobody may do.
    pub(super) fn permissions(self, operation: DatabaseRequestType) -> &'static [&'static str] {
        match (self, operation) {
            (Self::Records(table), DatabaseRequestType::Create) => table.create_permissions(),
            (Self::Records(table), DatabaseRequestType::Read) => table.read_permissions(),
            (Self::Records(table), DatabaseRequestType::Update) => table.update_permissions(),
            (Self::Records(table), DatabaseRequestType::Delete) => table.delete_permissions(),
            (Self::Telemetry(table), DatabaseRequestType::Create) => table.create_permissions(),
            (Self::Telemetry(table), DatabaseRequestType::Read) => table.read_permissions(),
            (Self::Telemetry(table), DatabaseRequestType::Update) => table.update_permissions(),
            (Self::Telemetry(table), DatabaseRequestType::Delete) => table.delete_permissions(),
        }
    }
}

/// A documented resource of the API.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// What the resource is, in a sentence or two.
    pub description: String,
    /// Whether a self-hosted server writes its records only with an Enterprise license.
    pub(super) needs_enterprise: bool,
    pub(super) table: ResourceTable,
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

fn pg_table_to_resource(
    t: &'static PgTableDescriptor,
    is_billing_enabled: bool,
) -> ReferenceResource {
    let path = pascal_case_to_dashes(t.table_name);
    // A model without a CRUD route is listed at its path, as RenderContext.ts lists it.
    let crud_api_path = t
        .crud_api_path
        .map_or(format!("/{path}"), ToString::to_string);
    ReferenceResource {
        table_name: t.table_name.to_string(),
        name: t.singular_name.to_string(),
        plural_name: t.plural_name.to_string(),
        path,
        crud_api_path,
        is_analytics: false,
        is_featured: FEATURED_RESOURCE_TABLES.contains(&t.table_name),
        description: t.table_description.unwrap_or_default().to_string(),
        // With billing on, a project's plan decides instead.
        needs_enterprise: t.requires_enterprise && !is_billing_enabled,
        table: ResourceTable::Records(t),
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
    ReferenceResource {
        table_name: t.table_name.to_string(),
        name: t.singular_name.to_string(),
        plural_name: t.plural_name.to_string(),
        path,
        crud_api_path,
        is_analytics: true,
        is_featured: FEATURED_RESOURCE_TABLES.contains(&t.table_name),
        description: ANALYTICS_DESCRIPTIONS
            .iter()
            .find(|(table, _)| *table == t.table_name)
            .map_or_else(String::new, |(_, description)| (*description).to_string()),
        needs_enterprise: false,
        table: ResourceTable::Telemetry(t),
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
            .map(|t| pg_table_to_resource(t, is_billing_enabled))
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

    /// Whether `page` is a guide's, a data type's or a resource's.
    pub fn is_valid_page(&self, page: &str) -> bool {
        guides_of(self.is_billing_enabled).any(|guide| guide.slug == page)
            || self.data_types_by_path.contains_key(page)
            || self.resources_by_path.contains_key(page)
    }

    /// The documented model of the table `table_name`.
    pub(super) fn resource_of(&self, table_name: &str) -> Option<&ReferenceResource> {
        let mut resources = self.resources.iter();
        resources.find(|resource| resource.table_name == table_name)
    }

    /// Looks up a documented model by slug `path`.
    pub fn find_resource(&self, path: &str) -> Option<&ReferenceResource> {
        self.resources_by_path
            .get(path)
            .and_then(|&idx| self.resources.get(idx))
    }
}
