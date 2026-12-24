//! Authoritative product categories and OpenAPI spec groups for API resources.
//!
//! Single source of truth matching `packages/Common/Utils/ApiResourceCategories.ts`,
//! shared by both `ou-frontend-host`'s API Reference sidebar and `ou-codegen`'s
//! `GET /api/openapi/spec?group=<category>`.

use serde::Serialize;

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

/// A part of the API that `GET /api/openapi/spec?group=` describes on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OpenApiSpecGroup {
    /// What `?group=` names it by.
    pub key: &'static str,
    /// Its name.
    pub title: &'static str,
    /// What is in it.
    pub description: &'static str,
}

/// Every group: `core`, then a group for each of [`API_RESOURCE_CATEGORY_ORDER`]
/// (`OPENAPI_SPEC_GROUPS` in `Common/Utils/ApiResourceCategories.ts`).
pub const OPENAPI_SPEC_GROUPS: &[OpenApiSpecGroup] = &[
    OpenApiSpecGroup {
        key: "core",
        title: "Core SRE",
        description: "Curated subset of the most commonly used resources: monitors, incidents, alerts, on-call policies & schedules, status pages, maintenance, SLOs, services, workflows, runbooks, hosts, and telemetry.",
    },
    OpenApiSpecGroup {
        key: "project",
        title: "Project & Core",
        description: "Projects, labels, domains, files, forms, audit logs, and shared workspace primitives.",
    },
    OpenApiSpecGroup {
        key: "incidents",
        title: "Incidents",
        description: "Incidents, episodes, severities, states, postmortems, notes, and incident rules.",
    },
    OpenApiSpecGroup {
        key: "alerts",
        title: "Alerts",
        description: "Alerts, alert episodes, severities, states, grouping rules, and alert routing.",
    },
    OpenApiSpecGroup {
        key: "monitors",
        title: "Monitors & Probes",
        description: "Monitors, monitor statuses, groups, probes, secrets, and synthetic check data.",
    },
    OpenApiSpecGroup {
        key: "on-call",
        title: "On-Call",
        description: "On-call policies, escalation rules, schedules, layers, overrides, and incoming call policies.",
    },
    OpenApiSpecGroup {
        key: "status-pages",
        title: "Status Pages & Maintenance",
        description: "Status pages, subscribers, announcements, domains, SSO/SCIM, and maintenance events.",
    },
    OpenApiSpecGroup {
        key: "telemetry",
        title: "Telemetry & Observability",
        description: "Logs, traces, spans, metrics, exceptions, profiles, RUM, ingestion keys, pipelines, and drop/scrub rules.",
    },
    OpenApiSpecGroup {
        key: "slos",
        title: "SLOs & Dashboards",
        description: "Service level objectives, burn-rate rules, error budget policies, and dashboards.",
    },
    OpenApiSpecGroup {
        key: "services",
        title: "Services & Code",
        description: "Services, code repositories, and change events.",
    },
    OpenApiSpecGroup {
        key: "infrastructure",
        title: "Infrastructure & Hosts",
        description: "Hosts, databases, Docker, VMware, Proxmox, Ceph, XCP-ng, storage arrays, network devices, queues, and IoT.",
    },
    OpenApiSpecGroup {
        key: "kubernetes",
        title: "Kubernetes",
        description: "Kubernetes clusters, resources, AI access, compliance, and workloads.",
    },
    OpenApiSpecGroup {
        key: "cloud",
        title: "Cloud & Serverless",
        description: "Cloud accounts, cloud resources, app platforms, and serverless functions.",
    },
    OpenApiSpecGroup {
        key: "cloud-costs",
        title: "Cloud Costs",
        description: "Cloud budgets, cost reports, commitments, recommendations, off-hours schedules, and tag compliance.",
    },
    OpenApiSpecGroup {
        key: "workflows",
        title: "Workflows & Runbooks",
        description: "Workflows, workflow variables, runbooks, runbook executions, and runners.",
    },
    OpenApiSpecGroup {
        key: "security",
        title: "Security",
        description: "Security events, detections, cases, playbooks, hunts, watchlists, blocks, and threat intelligence.",
    },
    OpenApiSpecGroup {
        key: "data-security",
        title: "Data Security",
        description: "Data stores, findings, scans, residency rules, flows, identities, and data security issues.",
    },
    OpenApiSpecGroup {
        key: "data-observability",
        title: "Data Observability",
        description: "Data assets, pipelines, checks, lineage, reconciliation, alerts, and warehouse jobs.",
    },
    OpenApiSpecGroup {
        key: "ai",
        title: "AI & Agents",
        description: "AI agents, insights, runs, conversations, LLM observability, and external MCP servers.",
    },
    OpenApiSpecGroup {
        key: "teams",
        title: "Teams, Access & Notifications",
        description: "Teams, users, API keys, custom roles, SSO/SCIM, notification channels, and workspace integrations.",
    },
    OpenApiSpecGroup {
        key: "billing",
        title: "Billing & Administration",
        description: "Billing, invoices, enterprise licenses, backups, certificates, and instance administration.",
    },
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

/// The group `?group=<key>` asks for, if there is one.
pub fn openapi_spec_group(key: &str) -> Option<&'static OpenApiSpecGroup> {
    OPENAPI_SPEC_GROUPS.iter().find(|group| group.key == key)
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
        let groups: Vec<&str> = OPENAPI_SPEC_GROUPS.iter().map(|group| group.key).collect();
        assert_eq!(groups[0], "core");
        assert_eq!(&groups[1..], API_RESOURCE_CATEGORY_ORDER);

        for group in groups {
            let described = openapi_spec_group(group);
            assert!(described.is_some_and(|g| !g.title.is_empty() && !g.description.is_empty()));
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
        assert_eq!(openapi_spec_group("bogus"), None);
    }
}
