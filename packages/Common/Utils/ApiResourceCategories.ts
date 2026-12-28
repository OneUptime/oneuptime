/*
 * Product categories for API resources: shared by the API Reference sidebar
 * (so 550+ resources are grouped by product area instead of one flat list)
 * and by GET /api/openapi/spec?group=<category> (so Swagger Editor, Postman,
 * and SDK generators can load a focused subset instead of the 22+ MB full spec).
 */

export type ApiResourceCategoryKey =
  | "project"
  | "incidents"
  | "alerts"
  | "monitors"
  | "on-call"
  | "status-pages"
  | "telemetry"
  | "slos"
  | "services"
  | "infrastructure"
  | "kubernetes"
  | "cloud"
  | "cloud-costs"
  | "workflows"
  | "security"
  | "data-security"
  | "data-observability"
  | "ai"
  | "teams"
  | "billing";

export type OpenApiSpecGroupKey = "core" | ApiResourceCategoryKey;

export interface ApiResourceCategoryDefinition {
  key: ApiResourceCategoryKey;
  title: string;
  description: string;
}

export interface OpenApiSpecGroupDefinition {
  key: OpenApiSpecGroupKey;
  title: string;
  description: string;
}

export const API_RESOURCE_CATEGORIES: ReadonlyArray<ApiResourceCategoryDefinition> =
  [
    {
      key: "project",
      title: "Project & Core",
      description:
        "Projects, labels, domains, files, forms, audit logs, and shared workspace primitives.",
    },
    {
      key: "incidents",
      title: "Incidents",
      description:
        "Incidents, episodes, severities, states, postmortems, notes, and incident rules.",
    },
    {
      key: "alerts",
      title: "Alerts",
      description:
        "Alerts, alert episodes, severities, states, grouping rules, and alert routing.",
    },
    {
      key: "monitors",
      title: "Monitors & Probes",
      description:
        "Monitors, monitor statuses, groups, probes, secrets, and synthetic check data.",
    },
    {
      key: "on-call",
      title: "On-Call",
      description:
        "On-call policies, escalation rules, schedules, layers, overrides, and incoming call policies.",
    },
    {
      key: "status-pages",
      title: "Status Pages & Maintenance",
      description:
        "Status pages, subscribers, announcements, domains, SSO/SCIM, and maintenance events.",
    },
    {
      key: "telemetry",
      title: "Telemetry & Observability",
      description:
        "Logs, traces, spans, metrics, exceptions, profiles, RUM, ingestion keys, pipelines, and drop/scrub rules.",
    },
    {
      key: "slos",
      title: "SLOs & Dashboards",
      description:
        "Service level objectives, burn-rate rules, error budget policies, and dashboards.",
    },
    {
      key: "services",
      title: "Services & Code",
      description: "Services, code repositories, and change events.",
    },
    {
      key: "infrastructure",
      title: "Infrastructure & Hosts",
      description:
        "Hosts, databases, Docker, VMware, Proxmox, Ceph, XCP-ng, storage arrays, network devices, queues, and IoT.",
    },
    {
      key: "kubernetes",
      title: "Kubernetes",
      description:
        "Kubernetes clusters, resources, AI access, compliance, and workloads.",
    },
    {
      key: "cloud",
      title: "Cloud & Serverless",
      description:
        "Cloud accounts, cloud resources, app platforms, and serverless functions.",
    },
    {
      key: "cloud-costs",
      title: "Cloud Costs",
      description:
        "Cloud budgets, cost reports, commitments, recommendations, off-hours schedules, and tag compliance.",
    },
    {
      key: "workflows",
      title: "Workflows & Runbooks",
      description:
        "Workflows, workflow variables, runbooks, runbook executions, and runners.",
    },
    {
      key: "security",
      title: "Security",
      description:
        "Security events, detections, cases, playbooks, hunts, watchlists, blocks, and threat intelligence.",
    },
    {
      key: "data-security",
      title: "Data Security",
      description:
        "Data stores, findings, scans, residency rules, flows, identities, and data security issues.",
    },
    {
      key: "data-observability",
      title: "Data Observability",
      description:
        "Data assets, pipelines, checks, lineage, reconciliation, alerts, and warehouse jobs.",
    },
    {
      key: "ai",
      title: "AI & Agents",
      description:
        "AI agents, insights, runs, conversations, LLM observability, and external MCP servers.",
    },
    {
      key: "teams",
      title: "Teams, Access & Notifications",
      description:
        "Teams, users, API keys, custom roles, SSO/SCIM, notification channels, and workspace integrations.",
    },
    {
      key: "billing",
      title: "Billing & Administration",
      description:
        "Billing, invoices, enterprise licenses, backups, certificates, and instance administration.",
    },
  ];

export const CORE_OPENAPI_TABLES: ReadonlySet<string> = new Set<string>([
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
]);

export const OPENAPI_SPEC_GROUPS: ReadonlyArray<OpenApiSpecGroupDefinition> = [
  {
    key: "core",
    title: "Core SRE",
    description:
      "Curated subset of the most commonly used resources: monitors, incidents, alerts, on-call policies & schedules, status pages, maintenance, SLOs, services, workflows, runbooks, hosts, and telemetry.",
  },
  ...API_RESOURCE_CATEGORIES,
];

const VALID_OPENAPI_GROUP_KEYS: ReadonlySet<string> = new Set<string>(
  OPENAPI_SPEC_GROUPS.map((group: OpenApiSpecGroupDefinition): string => {
    return group.key;
  }),
);

// Normalized matching against table name (PascalCase) or slug/display name.
function normalizeKey(input: string): string {
  return input.toLowerCase().replace(/[^a-z0-9]/g, "");
}

const PREFIX_RULES: ReadonlyArray<{
  prefixes: ReadonlyArray<string>;
  category: ApiResourceCategoryKey;
}> = [
  // Order matters: more specific prefixes before broader ones.
  {
    prefixes: ["servicelevelobjective", "slohistory", "slo"],
    category: "slos",
  },
  {
    prefixes: ["kubernetescostallocation"],
    category: "cloud-costs",
  },
  {
    prefixes: [
      "cloudbudget",
      "cloudcommitment",
      "cloudcost",
      "cloudoffhours",
      "cloudrequiredtag",
      "cloudsavings",
      "cloudtag",
    ],
    category: "cloud-costs",
  },
  {
    prefixes: ["datasecurity", "datastore"],
    category: "data-security",
  },
  {
    prefixes: [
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
    category: "data-observability",
  },
  {
    prefixes: ["databaseserver"],
    category: "infrastructure",
  },
  {
    prefixes: ["datamigration"],
    category: "billing",
  },
  {
    prefixes: ["incident"],
    category: "incidents",
  },
  {
    prefixes: ["alert"],
    category: "alerts",
  },
  {
    prefixes: ["monitor", "probe", "globalprobe", "incomingemail"],
    category: "monitors",
  },
  {
    prefixes: ["oncall", "incomingcall", "useroncall"],
    category: "on-call",
  },
  {
    prefixes: ["statuspage", "scheduledmaintenance"],
    category: "status-pages",
  },
  {
    prefixes: [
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
    category: "telemetry",
  },
  {
    prefixes: ["dashboard"],
    category: "slos",
  },
  {
    prefixes: ["service", "coderepository", "changeevent"],
    category: "services",
  },
  {
    prefixes: ["kubernetes", "k8s"],
    category: "kubernetes",
  },
  {
    prefixes: ["cloud", "serverless", "vercelmarketplace"],
    category: "cloud",
  },
  {
    prefixes: ["workflow", "runbook", "runner"],
    category: "workflows",
  },
  {
    prefixes: ["security", "detectionrule", "threatintel", "autoremediation"],
    category: "security",
  },
  {
    prefixes: ["ai", "llm", "externalmcp", "mcp"],
    category: "ai",
  },
  {
    prefixes: [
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
    category: "infrastructure",
  },
  {
    prefixes: [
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
    category: "teams",
  },
  {
    prefixes: [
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
    category: "billing",
  },
];

/**
 * Categorize an API resource by its table name (preferred) or display/slug name.
 */
export function categorizeApiResource(
  identifier: string,
): ApiResourceCategoryKey {
  const normalized: string = normalizeKey(identifier);

  for (const rule of PREFIX_RULES) {
    for (const prefix of rule.prefixes) {
      if (normalized.startsWith(prefix)) {
        return rule.category;
      }
    }
  }

  return "project";
}

export function getApiResourceCategoryDefinition(
  key: ApiResourceCategoryKey,
): ApiResourceCategoryDefinition {
  return (
    API_RESOURCE_CATEGORIES.find(
      (category: ApiResourceCategoryDefinition): boolean => {
        return category.key === key;
      },
    ) || API_RESOURCE_CATEGORIES[0]!
  );
}

export function isValidOpenApiSpecGroup(
  group: string,
): group is OpenApiSpecGroupKey {
  return VALID_OPENAPI_GROUP_KEYS.has(group);
}

/**
 * Parse a `?group=` query parameter (single group or comma-separated list).
 * Returns `{ groups, invalid }`. Empty input yields `{ groups: [], invalid: [] }`.
 */
export function parseOpenApiSpecGroups(raw: string): {
  groups: Array<OpenApiSpecGroupKey>;
  invalid: Array<string>;
} {
  const parts: Array<string> = raw
    .split(",")
    .map((part: string): string => {
      return part.trim().toLowerCase();
    })
    .filter((part: string): boolean => {
      return part.length > 0;
    });

  const groups: Array<OpenApiSpecGroupKey> = [];
  const invalid: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const part of parts) {
    if (!isValidOpenApiSpecGroup(part)) {
      invalid.push(part);
      continue;
    }

    if (!seen.has(part)) {
      seen.add(part);
      groups.push(part);
    }
  }

  return { groups, invalid };
}

/**
 * Whether a resource table belongs to at least one of the requested OpenAPI spec groups.
 */
export function doesTableMatchOpenApiGroups(
  tableName: string,
  groups: ReadonlyArray<OpenApiSpecGroupKey>,
): boolean {
  if (groups.length === 0) {
    return true;
  }

  const category: ApiResourceCategoryKey = categorizeApiResource(tableName);

  for (const group of groups) {
    if (group === "core" && CORE_OPENAPI_TABLES.has(tableName)) {
      return true;
    }

    if (group === category) {
      return true;
    }
  }

  return false;
}
