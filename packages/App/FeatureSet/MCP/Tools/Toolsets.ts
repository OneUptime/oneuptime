/**
 * MCP Toolsets / Profiles
 *
 * Many MCP clients enforce tool-count or prompt-size limits (Cursor caps at
 * ~40 tools, VS Code Copilot at 128 tools, and every non-deferred client pays
 * the full `tools/list` payload in tokens on every connection).
 *
 * Clients can connect with `?toolsets=core,incidents,monitors,telemetry` (or
 * `?toolsets=all` for the full catalog). When `?toolsets=` is omitted against
 * the full catalog, `tools/list` defaults to the curated `core` profile (<= 60
 * tools, < 64 KB) while keeping every tool callable by name for backward
 * compatibility. Passing `?toolsets=...` explicitly scopes both `tools/list`
 * and `tools/call`.
 */

import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import { McpToolInfo } from "../Types/McpTypes";
import {
  CLOSED_LOOP_TOOLSET_TOOL_NAMES,
  getClosedLoopToolsForDomainToolset,
} from "./ClosedLoopTools";
import {
  CORE_SRE_INTELLIGENCE_TOOL_NAMES,
  getSreIntelligenceToolsForDomainToolset,
  SRE_INTELLIGENCE_TOOL_NAMES,
} from "./SreIntelligenceTools";

export type McpToolsetName =
  | "core"
  | "sre"
  | "closed-loop"
  | "incidents"
  | "alerts"
  | "monitors"
  | "telemetry"
  | "on-call"
  | "status-pages"
  | "slos"
  | "workflows"
  | "infrastructure"
  | "security"
  | "data-security"
  | "data-observability"
  | "cloud-costs"
  | "setup"
  | "all";

export interface McpToolsetDefinition {
  name: McpToolsetName;
  description: string;
}

export const MCP_TOOLSET_DEFINITIONS: ReadonlyArray<McpToolsetDefinition> = [
  {
    name: "core",
    description:
      "Curated default SRE profile (<= 60 tools): incidents, alerts, monitors, on-call, status pages, telemetry, SRE intelligence (trace waterfall, anomaly detection, top exceptions, log histogram, profile hotspots, recent changes), SLOs, services, hosts, workflows, runbooks, setup health, docs, and cross-domain read access via oneuptime_call_read_tool.",
  },
  {
    name: "sre",
    description:
      "Curated read-only AI SRE & Analytics intelligence tools (also aliased as 'intelligence'): trace waterfalls, metric anomaly detection, top exceptions, log histograms, continuous profiling, recent deploys/changes, code correlation, SLOs, timelines, AI investigations, insights, code tasks, PR production verdicts, auto-remediation suggestions, and AI outcomes.",
  },
  {
    name: "closed-loop",
    description:
      "Curated Closed-Loop AI SRE & Automation tools (also aliased as 'ai'): read AI investigations, AI Insights, Code Tasks, Auto-Remediation suggestions, PR production verdicts, and AI outcomes, plus record deployments, confirm/dismiss insights, start Code Tasks, watch PRs in production, and trigger Runbooks or Workflows.",
  },
  {
    name: "incidents",
    description:
      "Incidents, states, severities, notes, timelines, postmortems, and incident response workflow tools.",
  },
  {
    name: "alerts",
    description:
      "Alerts, states, severities, notes, timelines, and alert response workflow tools.",
  },
  {
    name: "monitors",
    description:
      "Monitors, monitor statuses, status events, probe logs, and monitor setup tools.",
  },
  {
    name: "telemetry",
    description:
      "Logs, traces (spans), metrics, exceptions, change events, services, hosts, and SLOs.",
  },
  {
    name: "on-call",
    description:
      "On-call policies, on-call schedules, teams, paging setup, and escalation checks.",
  },
  {
    name: "status-pages",
    description:
      "Status pages, announcements, scheduled maintenance, and public status page tools.",
  },
  {
    name: "slos",
    description: "Service Level Objectives (SLOs) and Services.",
  },
  {
    name: "workflows",
    description: "Workflows and Runbooks.",
  },
  {
    name: "infrastructure",
    description: "Hosts, Services, Monitors, and Monitor Logs.",
  },
  {
    name: "security",
    description:
      "Security cases, evidence, notes, tasks, detections, playbooks, security events, and threat intelligence.",
  },
  {
    name: "data-security",
    description:
      "Data stores, findings, issues, residency rules, scans, compliance settings, and Data Security action tools.",
  },
  {
    name: "data-observability",
    description:
      "Data assets, checks, pipelines, products, reconciliations, BI dashboards, freshness, and lineage.",
  },
  {
    name: "cloud-costs",
    description:
      "Cloud budgets, cost views, cost groups, cost line items, reports, required tags, and Kubernetes cost allocation.",
  },
  {
    name: "setup",
    description:
      "Guided one-call setup tools (monitoring, paging, status pages, invitations) and Setup Health checks.",
  },
  {
    name: "all",
    description: "Every tool exposed by this OneUptime MCP server.",
  },
];

export const AVAILABLE_TOOLSET_NAMES: ReadonlyArray<McpToolsetName> =
  MCP_TOOLSET_DEFINITIONS.map((def: McpToolsetDefinition): McpToolsetName => {
    return def.name;
  });

const VALID_TOOLSET_SET: ReadonlySet<string> = new Set<string>(
  AVAILABLE_TOOLSET_NAMES,
);

/**
 * Aliases accepted in `?toolsets=` and `oneuptime_list_resources({ toolset })`.
 */
export const TOOLSET_ALIASES: Readonly<Record<string, McpToolsetName>> = {
  intelligence: "sre",
  ai: "closed-loop",
};

/**
 * Normalize a raw toolset name (resolving aliases such as `intelligence` -> `sre`).
 */
export function normalizeToolsetName(raw: string): McpToolsetName | undefined {
  const normalized: string = raw.trim().toLowerCase();
  if (!normalized) {
    return undefined;
  }
  if (VALID_TOOLSET_SET.has(normalized)) {
    return normalized as McpToolsetName;
  }
  return TOOLSET_ALIASES[normalized];
}

/**
 * Maximum number of tools in the curated default `core` toolset.
 */
export const CORE_TOOLSET_MAX_TOOLS: number = 60;

/**
 * Shared discovery/orientation tools included in every domain toolset so an
 * agent can always inspect fields, read docs, or identify its project.
 */
const ALWAYS_INCLUDED_HELPER_TOOLS: ReadonlySet<string> = new Set<string>([
  "oneuptime_help",
  "oneuptime_list_resources",
  "oneuptime_describe_resource",
  "oneuptime_whoami",
  "search_docs",
  "read_docs",
]);

/**
 * Curated `core` profile: covers everyday SRE workflows in <= 60 tools and
 * < 64 KB of `tools/list` payload so clients like Cursor, VS Code Copilot, and
 * Claude connect cleanly out of the box.
 *
 * The plugins (ChatGPT's, and the coding agent plugin for Cursor and Claude)
 * connect to `/mcp` with no `?toolsets=`, and a client calls only the tools it
 * is shown, so this is every tool a plugin can call. It holds each tool their
 * skills and ChatGPT's review test cases call: ChatGPTPlugin.test.ts and
 * CodingAgentPlugin.test.ts fail on one that is missing.
 */
export const CORE_TOOL_NAMES: ReadonlySet<string> = new Set<string>([
  // Discovery, orientation, cross-domain read, setup health & docs (8)
  "oneuptime_help",
  "oneuptime_list_resources",
  "oneuptime_describe_resource",
  "oneuptime_call_read_tool",
  "oneuptime_whoami",
  "get_setup_health",
  "search_docs",
  "read_docs",

  // Incidents (9)
  "list_incidents",
  "get_incident",
  "create_incident",
  "list_incident_states",
  "list_incident_severities",
  "list_incident_internal_notes",
  "acknowledge_incident",
  "resolve_incident",
  "add_incident_note",

  // Alerts (4)
  "list_alerts",
  "acknowledge_alert",
  "resolve_alert",
  "add_alert_note",

  // Monitors (8)
  "list_monitors",
  "get_monitor",
  "list_monitor_statuses",
  "list_monitor_status_events",
  "list_monitor_logs",
  "create_monitor",
  "set_up_website_monitoring",
  "set_up_service_monitor",

  // On-call, Teams & people (8)
  "list_on_call_duty_policies",
  "list_on_call_duty_policy_schedules",
  "list_teams",
  "who_is_told",
  "set_up_paging",
  "add_to_on_call_policy",
  "set_how_to_reach_me",
  "invite_people",

  // Status Pages & Public Status Pages (7)
  "list_status_pages",
  "publish_status_page",
  "add_monitors_to_status_page",
  "get_public_status_page_overview",
  "get_public_status_page_incidents",
  "get_public_status_page_scheduled_maintenance",
  "get_public_status_page_announcements",

  // Telemetry & changes (5)
  "list_logs",
  "list_spans",
  "list_metrics",
  "list_exception_instances",
  "list_change_events",

  // Flagship SRE Intelligence tools (6)
  ...CORE_SRE_INTELLIGENCE_TOOL_NAMES,

  // SLOs, Services, Hosts, Workflows, Runbooks (5)
  "list_service_level_objectives",
  "list_services",
  "list_hosts",
  "list_workflows",
  "list_runbooks",
]);

interface DomainToolsetRule {
  tables: ReadonlySet<string>;
  tools: ReadonlySet<string>;
}

const DOMAIN_TOOLSET_RULES: Record<
  Exclude<McpToolsetName, "core" | "all">,
  DomainToolsetRule
> = {
  sre: {
    tables: new Set(),
    tools: new Set([
      ...SRE_INTELLIGENCE_TOOL_NAMES,
      ...getClosedLoopToolsForDomainToolset("sre"),
    ]),
  },
  "closed-loop": {
    tables: new Set(),
    tools: new Set(CLOSED_LOOP_TOOLSET_TOOL_NAMES),
  },
  incidents: {
    tables: new Set([
      "Incident",
      "IncidentState",
      "IncidentSeverity",
      "IncidentStateTimeline",
      "IncidentPublicNote",
      "IncidentInternalNote",
      "IncidentAlert",
      "IncidentPostmortemActionItem",
      "IncidentPostmortemComment",
      "IncidentPostmortemStatus",
      "IncidentPostmortemVersion",
      "Label",
    ]),
    tools: new Set([
      "acknowledge_incident",
      "resolve_incident",
      "add_incident_note",
      "oneuptime_move_in_list",
      ...getSreIntelligenceToolsForDomainToolset("incidents"),
      ...getClosedLoopToolsForDomainToolset("incidents"),
    ]),
  },
  alerts: {
    tables: new Set([
      "Alert",
      "AlertState",
      "AlertSeverity",
      "AlertStateTimeline",
      "AlertInternalNote",
      "IncidentAlert",
      "Label",
    ]),
    tools: new Set([
      "acknowledge_alert",
      "resolve_alert",
      "add_alert_note",
      "oneuptime_move_in_list",
      ...getSreIntelligenceToolsForDomainToolset("alerts"),
      ...getClosedLoopToolsForDomainToolset("alerts"),
    ]),
  },
  monitors: {
    tables: new Set([
      "Monitor",
      "MonitorStatus",
      "MonitorStatusTimeline",
      AnalyticsTableName.MonitorLog,
      "Label",
    ]),
    tools: new Set([
      "set_up_website_monitoring",
      "set_up_monitor",
      "set_up_service_monitor",
      "who_is_told",
      "oneuptime_move_in_list",
      ...getSreIntelligenceToolsForDomainToolset("monitors"),
    ]),
  },
  telemetry: {
    tables: new Set([
      AnalyticsTableName.Log,
      AnalyticsTableName.Metric,
      AnalyticsTableName.Span,
      AnalyticsTableName.ExceptionInstance,
      AnalyticsTableName.MonitorLog,
      AnalyticsTableName.ChangeEvent,
      "Service",
      "Host",
      "ServiceLevelObjective",
    ]),
    tools: new Set([
      "set_up_service_monitor",
      ...getSreIntelligenceToolsForDomainToolset("telemetry"),
      ...getClosedLoopToolsForDomainToolset("telemetry"),
    ]),
  },
  "on-call": {
    tables: new Set(["OnCallDutyPolicy", "OnCallDutyPolicySchedule", "Team"]),
    tools: new Set([
      "set_up_paging",
      "add_to_on_call_policy",
      "invite_people",
      "set_how_to_reach_me",
      "who_is_told",
      ...getSreIntelligenceToolsForDomainToolset("on-call"),
    ]),
  },
  "status-pages": {
    tables: new Set([
      "StatusPage",
      "StatusPageAnnouncement",
      "ScheduledMaintenance",
      "ScheduledMaintenanceState",
      "ScheduledMaintenanceStateTimeline",
      "Label",
    ]),
    tools: new Set([
      "get_public_status_page_overview",
      "get_public_status_page_incidents",
      "get_public_status_page_scheduled_maintenance",
      "get_public_status_page_announcements",
      "publish_status_page",
      "add_monitors_to_status_page",
      "oneuptime_move_in_list",
    ]),
  },
  slos: {
    tables: new Set(["ServiceLevelObjective", "Service", "Monitor", "Label"]),
    tools: new Set([
      "set_up_slo",
      ...getSreIntelligenceToolsForDomainToolset("slos"),
    ]),
  },
  workflows: {
    tables: new Set(["Workflow", "Runbook", "Label"]),
    tools: new Set([
      ...getSreIntelligenceToolsForDomainToolset("workflows"),
      ...getClosedLoopToolsForDomainToolset("workflows"),
    ]),
  },
  infrastructure: {
    tables: new Set([
      "Host",
      "Service",
      "Monitor",
      "MonitorStatus",
      "MonitorStatusTimeline",
      AnalyticsTableName.MonitorLog,
      "Label",
    ]),
    tools: new Set([
      ...getSreIntelligenceToolsForDomainToolset("infrastructure"),
    ]),
  },
  security: {
    tables: new Set([
      "SecurityCase",
      "SecurityCaseEvidence",
      "SecurityCaseNote",
      "SecurityCasePriority",
      "SecurityCaseStatus",
      "SecurityCaseTask",
      "SecurityDetection",
      "SecurityPlaybook",
      AnalyticsTableName.SecurityEvent,
      AnalyticsTableName.ThreatIntelIndicator,
      "Label",
    ]),
    tools: new Set([
      "oneuptime_move_in_list",
      ...getSreIntelligenceToolsForDomainToolset("security"),
    ]),
  },
  "data-security": {
    tables: new Set([
      "DataStore",
      "DataStoreFinding",
      "DataStoreAccess",
      "DataSecurityIdentity",
      "DataSecurityFlow",
      "DataSecurityIssue",
      "DataSecurityScan",
      "DataSecuritySetting",
      "DataSecurityCheckSetting",
      "DataSecurityComplianceSetting",
      "DataSecurityCustomDataType",
      "DataSecurityResidencyRule",
      "Label",
    ]),
    tools: new Set([
      "query_data_security_proposals",
      "draft_data_security_rule",
      "scrub_data_security_finding",
      "judge_data_security_finding",
      "change_data_security_issue",
      "set_data_store_owners",
      "save_data_security_rule",
      "respond_on_data_store",
      "fix_data_security_issue_with_ai",
      "decide_data_security_proposal",
    ]),
  },
  "data-observability": {
    tables: new Set([
      "DataAsset",
      "DataCheck",
      "DataObservabilitySetting",
      "DataPipeline",
      "DataProduct",
      "DataReconciliation",
      "DataBiConnection",
      "DataDashboard",
      "DataWarehouseJob",
      "Label",
    ]),
    tools: new Set(["get_data_table_freshness", "get_data_table_lineage"]),
  },
  "cloud-costs": {
    tables: new Set([
      "CloudBudget",
      "CloudCostGroup",
      "CloudCostLineItem",
      "CloudCostReport",
      "CloudCostView",
      "CloudRequiredTag",
      AnalyticsTableName.KubernetesCostAllocation,
      "Label",
    ]),
    tools: new Set(),
  },
  setup: {
    tables: new Set(["Team", "OnCallDutyPolicy", "Monitor", "StatusPage"]),
    tools: new Set([
      "get_setup_health",
      "apply_setup_health_fix",
      "set_up_website_monitoring",
      "set_up_monitor",
      "set_up_service_monitor",
      "set_up_slo",
      "set_up_paging",
      "add_to_on_call_policy",
      "invite_people",
      "set_how_to_reach_me",
      "publish_status_page",
      "add_monitors_to_status_page",
      "who_is_told",
    ]),
  },
};

export interface ParsedToolsets {
  /** Whether the caller explicitly provided a non-empty `toolsets` parameter. */
  explicit: boolean;
  toolsets: McpToolsetName[];
  invalid: string[];
}

/**
 * Parse a `?toolsets=` query parameter (string or array of strings from Express).
 */
export function parseToolsetsQuery(raw: unknown): ParsedToolsets {
  const parts: string[] = [];

  if (typeof raw === "string") {
    parts.push(...raw.split(","));
  } else if (Array.isArray(raw)) {
    for (const entry of raw) {
      if (typeof entry === "string") {
        parts.push(...entry.split(","));
      }
    }
  }

  const cleaned: string[] = parts
    .map((part: string): string => {
      return part.trim().toLowerCase();
    })
    .filter((part: string): boolean => {
      return part.length > 0;
    });

  if (cleaned.length === 0) {
    return {
      explicit: false,
      toolsets: ["core"],
      invalid: [],
    };
  }

  const toolsets: McpToolsetName[] = [];
  const invalid: string[] = [];
  const seenResolved: Set<string> = new Set();
  const seenInvalid: Set<string> = new Set();

  for (const name of cleaned) {
    const resolved: McpToolsetName | undefined = normalizeToolsetName(name);

    if (resolved) {
      if (!seenResolved.has(resolved)) {
        seenResolved.add(resolved);
        toolsets.push(resolved);
      }
    } else if (!seenInvalid.has(name)) {
      seenInvalid.add(name);
      invalid.push(name);
    }
  }

  return {
    explicit: true,
    toolsets,
    invalid,
  };
}

function toolMatchesToolset(
  tool: McpToolInfo,
  toolset: McpToolsetName,
): boolean {
  if (toolset === "all") {
    return true;
  }

  if (toolset === "core") {
    return CORE_TOOL_NAMES.has(tool.name);
  }

  if (ALWAYS_INCLUDED_HELPER_TOOLS.has(tool.name)) {
    return true;
  }

  const rule: DomainToolsetRule = DOMAIN_TOOLSET_RULES[toolset];
  return (
    rule.tools.has(tool.name) ||
    (Boolean(tool.apiPath) && rule.tables.has(tool.tableName))
  );
}

const DOMAIN_TOOLSET_NAMES: ReadonlyArray<
  Exclude<McpToolsetName, "core" | "all">
> = Object.keys(DOMAIN_TOOLSET_RULES) as Array<
  Exclude<McpToolsetName, "core" | "all">
>;

/**
 * Return the toolset names (excluding "all") that include the given tool,
 * listing specific domain toolsets before "core" so callers know the most
 * targeted `?toolsets=<name>` to add.
 */
export function getToolsetsForTool(tool: McpToolInfo): McpToolsetName[] {
  const directToolMatches: McpToolsetName[] = [];
  const tableMatches: McpToolsetName[] = [];

  for (const name of DOMAIN_TOOLSET_NAMES) {
    const rule: DomainToolsetRule = DOMAIN_TOOLSET_RULES[name];
    if (rule.tools.has(tool.name)) {
      directToolMatches.push(name);
    } else if (Boolean(tool.apiPath) && rule.tables.has(tool.tableName)) {
      tableMatches.push(name);
    }
  }

  const ordered: McpToolsetName[] = [...directToolMatches, ...tableMatches];

  if (CORE_TOOL_NAMES.has(tool.name)) {
    ordered.push("core");
  }

  return ordered;
}

/**
 * Return the domain toolsets (excluding "core" and "all") that cover a table.
 */
export function getDomainToolsetsForTable(
  tableName: string,
): Array<Exclude<McpToolsetName, "core" | "all">> {
  return DOMAIN_TOOLSET_NAMES.filter(
    (name: Exclude<McpToolsetName, "core" | "all">): boolean => {
      return DOMAIN_TOOLSET_RULES[name].tables.has(tableName);
    },
  );
}

/**
 * Filter a tool catalog down to the union of the requested toolsets, preserving
 * original tool ordering.
 */
export function filterToolsByToolsets(
  tools: McpToolInfo[],
  toolsets: ReadonlyArray<McpToolsetName>,
): McpToolInfo[] {
  if (toolsets.includes("all")) {
    return tools;
  }

  return tools.filter((tool: McpToolInfo): boolean => {
    return toolsets.some((toolset: McpToolsetName): boolean => {
      return toolMatchesToolset(tool, toolset);
    });
  });
}

export interface ResolvedRequestTools {
  /** Tools advertised in `tools/list` (and `GET /mcp/tools`). */
  listedTools: McpToolInfo[];
  /** Tools allowed in `tools/call` (and checked by RequestGate). */
  callableTools: McpToolInfo[];
  /** Active toolset names used for `listedTools`. */
  activeToolsets: McpToolsetName[];
  /** Unknown toolset names when validation fails. */
  invalidToolsets: string[];
}

/**
 * Resolve which tools should be listed and callable for an HTTP request.
 *
 * - Explicit `?toolsets=...`: strictly scopes BOTH `listedTools` and
 *   `callableTools` to the requested toolsets (with `?toolsets=all` returning
 *   every tool).
 * - Omitted `?toolsets=` on the full catalog (> CORE_TOOLSET_MAX_TOOLS):
 *   lists the curated `core` profile (<= 60 tools) while keeping all tools
 *   callable by name for backward compatibility with existing integrations.
 * - Omitted `?toolsets=` on a small custom tool array (<= CORE_TOOLSET_MAX_TOOLS,
 *   such as unit-test fixtures): exposes the provided tools unchanged.
 */
export function resolveRequestTools(
  allTools: McpToolInfo[],
  rawToolsetsParam: unknown,
): ResolvedRequestTools {
  const parsed: ParsedToolsets = parseToolsetsQuery(rawToolsetsParam);

  if (parsed.invalid.length > 0) {
    return {
      listedTools: [],
      callableTools: [],
      activeToolsets: [],
      invalidToolsets: parsed.invalid,
    };
  }

  if (parsed.explicit) {
    const filtered: McpToolInfo[] = filterToolsByToolsets(
      allTools,
      parsed.toolsets,
    );
    return {
      listedTools: filtered,
      callableTools: filtered,
      activeToolsets: parsed.toolsets,
      invalidToolsets: [],
    };
  }

  if (allTools.length > CORE_TOOLSET_MAX_TOOLS) {
    const coreTools: McpToolInfo[] = filterToolsByToolsets(allTools, ["core"]);
    if (coreTools.length > 0) {
      return {
        listedTools: coreTools,
        callableTools: allTools,
        activeToolsets: ["core"],
        invalidToolsets: [],
      };
    }
  }

  return {
    listedTools: allTools,
    callableTools: allTools,
    activeToolsets: ["all"],
    invalidToolsets: [],
  };
}
