//! Authoritative product categories and OpenAPI spec groups for API resources.
//!
//! Single source of truth matching `packages/Common/Utils/ApiResourceCategories.ts`,
//! shared by both `ou-frontend-host`'s API Reference sidebar and `ou-codegen`'s
//! `GET /api/openapi/spec?group=<category>`.

/// The 20 API resource product categories in display order
/// (`API_RESOURCE_CATEGORIES` in `Common/Utils/ApiResourceCategories.ts`).
pub const API_RESOURCE_CATEGORY_ORDER: &[&str] = &[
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

/// All 21 valid `?group=` values accepted by `GET /api/openapi/spec?group=`:
/// `"core"` followed by all 20 [`API_RESOURCE_CATEGORY_ORDER`] categories
/// (`OPENAPI_SPEC_GROUPS` in `Common/Utils/ApiResourceCategories.ts`).
pub const OPENAPI_SPEC_GROUPS: &[&str] = &[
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

/// Curated subset of the most commonly used SRE resources included in `?group=core`
/// (`CORE_OPENAPI_TABLES` in `Common/Utils/ApiResourceCategories.ts`).
pub const CORE_OPENAPI_TABLES: &[&str] = &[
    "Project",
    "Label",
    "Team",
    "TeamMember",
    "ApiKey",
    "Monitor",
    "MonitorStatus",
    "MonitorStatusTimeline",
    "MonitorGroup",
    "Probe",
    "Incident",
    "IncidentSeverity",
    "IncidentState",
    "IncidentStateTimeline",
    "IncidentPublicNote",
    "IncidentInternalNote",
    "Alert",
    "AlertSeverity",
    "AlertState",
    "AlertStateTimeline",
    "OnCallDutyPolicy",
    "OnCallDutyPolicyEscalationRule",
    "OnCallDutyPolicySchedule",
    "OnCallDutyPolicyScheduleLayer",
    "OnCallDutyPolicyUserOverride",
    "StatusPage",
    "StatusPageResource",
    "StatusPageAnnouncement",
    "StatusPageSubscriber",
    "ScheduledMaintenance",
    "ScheduledMaintenanceState",
    "Service",
    "ServiceLevelObjective",
    "Dashboard",
    "Workflow",
    "Runbook",
    "Host",
    "KubernetesCluster",
    "TelemetryIngestionKey",
    "Log",
    "LogItemV3",
    "Span",
    "SpanItemV3",
    "Metric",
    "MetricItemV3",
    "ExceptionItemV3",
    "MonitorLogV4",
];

/// Ordered prefix rules from `PREFIX_RULES` in `Common/Utils/ApiResourceCategories.ts`:
/// more specific prefixes precede broader ones; the first matching prefix wins.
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

/// Categorizes an API resource by its table name (preferred) or display/slug name,
/// matching `categorizeApiResource` in `Common/Utils/ApiResourceCategories.ts`.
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

/// Returns `true` if `group` is a valid `?group=` OpenAPI spec group key.
pub fn is_valid_openapi_spec_group(group: &str) -> bool {
    OPENAPI_SPEC_GROUPS.contains(&group)
}

/// Returns `true` if `table_name` belongs to at least one of the requested OpenAPI
/// spec groups (`doesTableMatchOpenApiGroups` in `Common/Utils/ApiResourceCategories.ts`).
///
/// An empty group iterator matches all tables.
pub fn table_matches_openapi_groups<'a, I>(table_name: &str, groups: I) -> bool
where
    I: IntoIterator<Item = &'a str>,
{
    let mut saw_any = false;
    let category = api_resource_category(table_name);
    for group in groups {
        saw_any = true;
        if group == "core" && CORE_OPENAPI_TABLES.contains(&table_name) {
            return true;
        }
        if group == category {
            return true;
        }
    }
    !saw_any
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CH_TABLES, PG_TABLES};

    #[test]
    fn categorizes_key_resources_matching_node_rules() {
        for (table, expected) in [
            ("Incident", "incidents"),
            ("Alert", "alerts"),
            ("Monitor", "monitors"),
            ("MonitorLogV4", "monitors"),
            ("OnCallDutyPolicySchedule", "on-call"),
            ("StatusPage", "status-pages"),
            ("ServiceLevelObjective", "slos"),
            ("SloHistory", "slos"),
            ("Dashboard", "slos"),
            ("Service", "services"),
            ("ChangeEventV1", "services"),
            ("KubernetesCluster", "kubernetes"),
            ("KubernetesCostAllocationV1", "cloud-costs"),
            ("CloudBudget", "cloud-costs"),
            ("CloudCostV1", "cloud-costs"),
            ("CloudRequiredTag", "cloud-costs"),
            ("CloudAccount", "cloud"),
            ("DataStore", "data-security"),
            ("DataSecurityIssue", "data-security"),
            ("DataAsset", "data-observability"),
            ("DataCheck", "data-observability"),
            ("DataPipeline", "data-observability"),
            ("DataBiConnection", "data-observability"),
            ("DatabaseServer", "infrastructure"),
            ("DataMigration", "billing"),
            ("LogItemV3", "telemetry"),
            ("Workflow", "workflows"),
            ("SecurityEventItemV1", "security"),
            ("AiAgent", "ai"),
            ("TeamMember", "teams"),
            ("BillingPaymentMethod", "billing"),
            ("Project", "project"),
            ("Label", "project"),
        ] {
            assert_eq!(api_resource_category(table), expected, "{table}");
        }
    }

    #[test]
    fn every_openapi_group_matches_at_least_one_documented_table() {
        assert_eq!(API_RESOURCE_CATEGORY_ORDER.len(), 20);
        assert_eq!(OPENAPI_SPEC_GROUPS.len(), 21);
        assert_eq!(OPENAPI_SPEC_GROUPS[0], "core");
        assert_eq!(&OPENAPI_SPEC_GROUPS[1..], API_RESOURCE_CATEGORY_ORDER);

        for &group in OPENAPI_SPEC_GROUPS {
            assert!(is_valid_openapi_spec_group(group));
            let all_hits = PG_TABLES
                .iter()
                .filter(|t| table_matches_openapi_groups(t.table_name, [group]))
                .count()
                + CH_TABLES
                    .iter()
                    .filter(|t| table_matches_openapi_groups(t.table_name, [group]))
                    .count();
            assert!(
                all_hits > 0,
                "OpenAPI group `{group}` matched 0 schema tables"
            );
            let pg_doc_hits = PG_TABLES
                .iter()
                .filter(|t| t.enable_documentation && t.crud_api_path.is_some())
                .filter(|t| table_matches_openapi_groups(t.table_name, [group]))
                .count();
            let ch_doc_hits = CH_TABLES
                .iter()
                .filter(|t| t.crud_api_path.is_some())
                .filter(|t| table_matches_openapi_groups(t.table_name, [group]))
                .count();
            if group != "billing" {
                assert!(
                    pg_doc_hits + ch_doc_hits > 0,
                    "OpenAPI group `{group}` matched 0 documented tables"
                );
            }
        }
        assert!(table_matches_openapi_groups("Label", std::iter::empty()));
        assert!(!is_valid_openapi_spec_group("bogus"));
    }
}
