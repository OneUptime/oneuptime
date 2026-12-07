/**
 * SRE & Analytics Intelligence Tools
 *
 * Exposes a curated set of high-signal, strictly read-only SRE and Analytics
 * intelligence tools from OneUptime's internal `AIToolbox` over the public
 * MCP server (`/mcp`).
 *
 * Security invariants:
 * - Strictly read-only: only explicitly curated read-only tools are exposed,
 *   and every tool is verified against `AIToolbox` at both generation and
 *   execution time to have no mutation/setup/prepare hooks (`!isMutation`,
 *   `!setupAction`, `!prepareMutation`, `!asksInEveryMode`).
 * - Strictly tenant-scoped: `projectId` is ALWAYS derived from the
 *   authenticated MCP credential (OAuth grant or project API key), never from
 *   tool arguments. Extra argument keys outside a tool's JSON Schema are
 *   stripped before execution, and `isRoot`, `isMasterAdmin`, and
 *   `isMultiTenantRequest` are never granted.
 * - Full RBAC & privacy enforcement: OAuth calls load the signed-in member's
 *   current team permissions and `userTeamIds` so Postgres/ClickHouse
 *   permission layers and private incident/alert visibility filters
 *   (`PrivateRecordPermission`, `ReadAudiencePermission`,
 *   `TelemetryReadAccess`) enforce the exact boundaries the caller has in the
 *   OneUptime dashboard. API key calls load the key's permissions and enforce
 *   project block & billing plan cutoffs.
 * - Defense-in-depth secret/PII redaction: outputs pass through
 *   `ToolResultSerializer.redactAndOmitEmbeddedData`, and raw unredacted
 *   dashboard widget payloads are never returned over MCP.
 * - Deep-link citations: `citationLabel` and `citationTarget` are preserved
 *   and resolved to validated OneUptime dashboard URLs.
 */

import AccessTokenService from "Common/Server/Services/AccessTokenService";
import ApiKeyService, {
  ResolvedApiKey,
} from "Common/Server/Services/ApiKeyService";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserService from "Common/Server/Services/UserService";
import { DashboardClientUrl } from "Common/Server/EnvironmentConfig";
import { deriveCitationTarget } from "Common/Server/Utils/AI/SRE/InvestigationEvidence";
import AIToolbox, {
  ToolCallOutcome,
} from "Common/Server/Utils/AI/Toolbox/Index";
import ToolResultSerializer from "Common/Server/Utils/AI/Toolbox/Serializer";
import { readArgumentsTheSchemaTakes } from "Common/Server/Utils/AI/Toolbox/SetupActionRunner";
import {
  ObservabilityTool,
  ToolContext,
  ToolExecutionResult,
} from "Common/Server/Utils/AI/Toolbox/ToolTypes";
import APIKeyAccessPermission from "Common/Server/Utils/APIKey/AccessPermission";
import CallerPlan from "Common/Server/Utils/Billing/CallerPlan";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import {
  AIChatCitationTarget,
  AIChatCitationTargetType,
  AIToolRefusal,
} from "Common/Types/AI/AIChatTypes";
import { AIResourceType } from "Common/Types/AI/AIResourceContext";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanCutoffCredential } from "Common/Types/Billing/PlanCutoffCredentials";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import UserType from "Common/Types/UserType";
import { OneUptimeApiError } from "../Services/OneUptimeApiService";
import McpCredentialUtil, {
  McpCredential,
  McpCredentialInput,
  McpCredentialType,
} from "../Types/McpCredential";
import { JSONSchema, JSONSchemaProperty, McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import { readOnlyToolAnnotations } from "./ToolAnnotations";

export interface CuratedSreToolSpec {
  /** Exact tool name in `Common/Server/Utils/AI/Toolbox/Index.ts`. */
  name: string;
  /** Human-readable display title (used in `title` and `annotations.title`). */
  title: string;
  /** Concise MCP-tailored description stating what read-only SRE signal it returns. */
  description: string;
  /** Domain toolsets (in addition to `all`) that expose this tool. Always includes `"sre"`. */
  domainToolsets: ReadonlyArray<string>;
  /** Whether to include this flagship tool directly in the default `core` toolset. */
  includeInCore?: boolean | undefined;
  /**
   * Security telemetry tools preserve observable IPs, emails, phones, and file
   * hashes while still redacting secrets/tokens/keys/cards/SSNs (matching
   * `ToolResultSerializer`'s `SECURITY_OBSERVABLE_RULE_NAMES`).
   */
  keepSecurityObservables?: boolean | undefined;
}

export interface SreCitation {
  label: string;
  url?: string | undefined;
  target?:
    | {
        type: AIChatCitationTargetType;
        params?: Record<string, string> | undefined;
      }
    | undefined;
}

export interface ExecuteSreToolOptions {
  /** Optional pre-resolved context (for unit testing pure execution boundaries). */
  ctx?: ToolContext | undefined;
  /** Optional override for the OneUptime dashboard base URL when formatting deep links. */
  dashboardBaseUrl?: string | undefined;
}

/**
 * Curated read-only SRE and Analytics intelligence tools exposed from
 * `AIToolbox`. None of these tools mutate state, and none collide with
 * generated CRUD tools (`create_*`/`get_*`/`list_*`/`update_*`/`delete_*`/`count_*`)
 * or existing workflow/setup/docs/data-security MCP tools.
 */
export const CURATED_SRE_TOOL_SPECS: ReadonlyArray<CuratedSreToolSpec> = [
  // Context discovery
  {
    name: "lookup_context",
    title: "Lookup Telemetry Context",
    description:
      "Discover telemetry services (name to ID), metric names, and attribute keys for logs, traces, metrics, or exceptions.",
    domainToolsets: ["sre", "telemetry"],
  },

  // Traces & distributed latency
  {
    name: "get_trace",
    title: "Get Trace Waterfall",
    description:
      "Get the full span waterfall for a traceId with durations, statuses, parent-child hierarchy, and exceptions.",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "query_traces",
    title: "Query Trace Latency",
    description:
      "Aggregate span latency percentiles (avg, p50, p90, p95, p99), counts, and errors grouped by operation, service, kind, or status.",
    domainToolsets: ["sre", "telemetry"],
  },
  {
    name: "query_feature_flag_impact",
    title: "Query Feature Flag Impact",
    description:
      "Compare error rate, p99 latency, and exception rate across OTel feature_flag.* variants to detect flag-induced regressions.",
    domainToolsets: ["sre", "telemetry"],
  },

  // Metrics & statistical anomaly detection
  {
    name: "baseline_anomaly",
    title: "Detect Metric Anomaly",
    description:
      "Check whether a metric is anomalous against its learned hour-of-week rolling baseline (mean +/- sigma band).",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "query_metrics",
    title: "Query Aggregated Metrics",
    description:
      "Query aggregated metric time series (avg, min, max, sum, count), filtered or grouped by service, host, or attributes.",
    domainToolsets: ["sre", "telemetry"],
  },

  // Exceptions & source-code correlation
  {
    name: "top_exceptions",
    title: "Top Exceptions",
    description:
      "Get top exceptions grouped by fingerprint, ranked by occurrence count with first-seen and last-seen timestamps.",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "find_code_for_exception",
    title: "Find Code For Exception",
    description:
      "Map an exception ID from top_exceptions to its connected repository, source files, and stack-trace line numbers.",
    domainToolsets: ["sre", "telemetry"],
  },
  {
    name: "search_code",
    title: "Search Connected Code",
    description:
      "Search file paths in a connected repository by file or directory name fragment.",
    domainToolsets: ["sre"],
  },
  {
    name: "read_code_file",
    title: "Read Connected Code File",
    description:
      "Read source lines from a file in a connected repository, with line numbers and optional startLine/endLine or aroundLine window.",
    domainToolsets: ["sre"],
  },

  // Logs & log analytics
  {
    name: "log_histogram",
    title: "Log Volume Histogram",
    description:
      "Get time-bucketed log counts split by severity to spot error spikes and onset timestamps.",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "search_logs",
    title: "Search Logs",
    description:
      "Search recent log lines by time range, severity, body substring, traceId, serviceId, or attributes.",
    domainToolsets: ["sre", "telemetry"],
  },

  // Continuous profiling
  {
    name: "get_profile_hotspots",
    title: "Get Profile Hotspots",
    description:
      "Find CPU or memory hotspot functions from continuous profiling, ranked by self and total share with source locations.",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "compare_profiles",
    title: "Compare Profile Windows",
    description:
      "Diff continuous profiles across two time windows (or around a deploy changeTime) to find CPU/memory regressions.",
    domainToolsets: ["sre", "telemetry"],
  },
  {
    name: "get_profile_function",
    title: "Get Profile Function Callers",
    description:
      "Inspect a profiled function's callers, callees, and share of CPU or memory in a time window.",
    domainToolsets: ["sre", "telemetry"],
  },

  // Changes & deploy correlation
  {
    name: "recent_changes",
    title: "Recent Changes Feed",
    description:
      "Chronological feed of deploys, K8s rollouts, config changes, cloud activity, new exceptions, monitor flips, and maintenance.",
    domainToolsets: ["sre", "telemetry"],
    includeInCore: true,
  },
  {
    name: "get_change_details",
    title: "Get Change Details",
    description:
      "Inspect one change event by changeId (from recent_changes), including shipped commits, PRs, and touched files.",
    domainToolsets: ["sre", "telemetry"],
  },

  // SLOs, monitors & on-call operations
  {
    name: "query_slos",
    title: "Query SLOs and Error Budgets",
    description:
      "Query SLO compliance, error budget remaining, burn rates, deploy-freeze policy tiers, and burn-rate rules.",
    domainToolsets: ["sre", "slos"],
  },
  {
    name: "query_monitors",
    title: "Query Monitor Health",
    description:
      "Query monitors ordered problems-first with status, disabled/unchecked flags, owners, and status timelines.",
    domainToolsets: ["sre", "monitors"],
  },
  {
    name: "get_on_call_status",
    title: "Get Current On-Call Status",
    description:
      "See who is currently on call across on-call policies, schedules, and escalation levels.",
    domainToolsets: ["sre", "on-call"],
  },
  {
    name: "query_on_call_pages",
    title: "Query On-Call Pages",
    description:
      "Query recent on-call execution logs, escalations, notified responders, and acknowledgement status.",
    domainToolsets: ["sre", "on-call"],
  },
  {
    name: "query_on_call_policies",
    title: "Query On-Call Policies",
    description:
      "Query on-call policies, escalation rules, schedules, and on-call routing definitions.",
    domainToolsets: ["sre", "on-call"],
  },

  // Incident, alert & AI investigation intelligence
  {
    name: "query_incidents",
    title: "Query Incidents Summary",
    description:
      "Query active, resolved, or single incidents with state, severity, owners, affected monitors/SLOs, root cause, and telemetry window.",
    domainToolsets: ["sre", "incidents"],
  },
  {
    name: "search_incidents",
    title: "Search Incidents",
    description:
      "Search historical and active incidents by symptom, title, or root-cause keywords.",
    domainToolsets: ["sre", "incidents"],
  },
  {
    name: "get_incident_timeline",
    title: "Get Incident Timeline",
    description:
      "Get the merged chronological timeline of state transitions, notes, and feed events for an incident.",
    domainToolsets: ["sre", "incidents"],
  },
  {
    name: "query_alerts",
    title: "Query Alerts Summary",
    description:
      "Query active, resolved, or single alerts with state, severity, source monitor/SLO, description, and owners.",
    domainToolsets: ["sre", "alerts"],
  },
  {
    name: "search_alerts",
    title: "Search Alerts",
    description: "Search alerts by symptom, title, or description keywords.",
    domainToolsets: ["sre", "alerts"],
  },
  {
    name: "get_alert_timeline",
    title: "Get Alert Timeline",
    description:
      "Get the merged chronological timeline of state transitions, notes, and feed events for an alert.",
    domainToolsets: ["sre", "alerts"],
  },
  {
    name: "get_ai_investigation",
    title: "Get AI Investigation",
    description:
      "Read an incident's or alert's autonomous AI root-cause investigation, TL;DR, code-fix recommendation, and verdict.",
    domainToolsets: ["sre", "incidents", "alerts"],
  },
  {
    name: "query_ai_insights",
    title: "Query AI Insights",
    description:
      "Query proactive AI insight findings (deploy regressions, anomalies, and reliability risks).",
    domainToolsets: ["sre", "telemetry"],
  },

  // Infrastructure, containers, RUM, runbooks & security analytics
  {
    name: "query_telemetry_resources",
    title: "Query Infrastructure Resources",
    description:
      "List monitored infrastructure resources (hosts, K8s clusters, Docker/Podman hosts, databases, cloud resources).",
    domainToolsets: ["sre", "infrastructure"],
  },
  {
    name: "query_resource_telemetry",
    title: "Query Resource Telemetry",
    description:
      "Query aggregated metrics, logs, or traces scoped to a specific infrastructure resource.",
    domainToolsets: ["sre", "infrastructure", "telemetry"],
  },
  {
    name: "query_containers",
    title: "Query Host Containers",
    description:
      "Inspect containers on a Docker or Podman host: busiest CPU/memory consumers, restarts, and stopped containers.",
    domainToolsets: ["sre", "infrastructure"],
  },
  {
    name: "query_rum_applications",
    title: "Query RUM Applications",
    description:
      "List Real User Monitoring (RUM) browser and mobile applications with ingestion status and IDs.",
    domainToolsets: ["sre", "telemetry"],
  },
  {
    name: "query_rum_web_vitals",
    title: "Query RUM Web Vitals",
    description:
      "Query Core Web Vitals (LCP, INP, CLS, TTFB, FCP) and frontend performance metrics for a RUM application.",
    domainToolsets: ["sre", "telemetry"],
  },
  {
    name: "query_runbooks",
    title: "Query Runbooks",
    description:
      "Read runbooks and their documented diagnostic and remediation steps.",
    domainToolsets: ["sre", "workflows"],
  },
  {
    name: "search_security_events",
    title: "Search Security Events",
    description:
      "Search OCSF-normalized SIEM security events by time range, severity, class, actor, host, process, or observable.",
    domainToolsets: ["sre", "security"],
    keepSecurityObservables: true,
  },
  {
    name: "security_event_summary",
    title: "Security Event Summary",
    description:
      "Aggregate SIEM security event counts by severity, class, host, user, or time buckets.",
    domainToolsets: ["sre", "security"],
    keepSecurityObservables: true,
  },
];

const CURATED_SRE_TOOL_SPEC_BY_NAME: ReadonlyMap<string, CuratedSreToolSpec> =
  new Map<string, CuratedSreToolSpec>(
    CURATED_SRE_TOOL_SPECS.map(
      (spec: CuratedSreToolSpec): [string, CuratedSreToolSpec] => {
        return [spec.name, spec];
      },
    ),
  );

export const SRE_INTELLIGENCE_TOOL_NAMES: ReadonlyArray<string> =
  CURATED_SRE_TOOL_SPECS.map((spec: CuratedSreToolSpec): string => {
    return spec.name;
  });

export const CORE_SRE_INTELLIGENCE_TOOL_NAMES: ReadonlyArray<string> =
  CURATED_SRE_TOOL_SPECS.filter((spec: CuratedSreToolSpec): boolean => {
    return spec.includeInCore === true;
  }).map((spec: CuratedSreToolSpec): string => {
    return spec.name;
  });

const VALID_TRACE_ID_REGEX: RegExp = /^[0-9a-fA-F]{16,64}$/;
const SAFE_PROFILE_TYPE_REGEX: RegExp = /^[a-zA-Z0-9._:/-]{1,64}$/;
const MAX_PROPERTY_DESCRIPTION_LENGTH: number = 48;

const COMPACT_PROPERTY_DESCRIPTIONS: Readonly<Record<string, string>> = {
  startTime: "ISO 8601 start.",
  endTime: "ISO 8601 end.",
  atTime: "ISO 8601 time (default now).",
  serviceId: "Service UUID.",
  entityId: "Service, host, or monitor UUID.",
  traceId: "Trace ID.",
  limit: "Max results.",
  skip: "Pagination offset.",
  limitPerSource: "Max items per source.",
  bucketMinutes: "Bucket size in minutes.",
  profileType: "Profile kind.",
  onlyOwnCode: "Only app code.",
  includeResolved: "Include resolved.",
  lastSeenWithinHours: "Lookback hours.",
  windowDays: "Baseline window days.",
  sensitivity: "Sigma band width.",
  cloudResourceId: "Cloud resource UUID.",
  cloudAccountId: "Cloud account ID.",
  flagKey: "Feature flag key.",
  onlyRegressions: "Only regressed flags.",
};

const TELEMETRY_RESOURCE_SEGMENTS: Readonly<Record<string, string>> = {
  [AIResourceType.Host]: "host",
  [AIResourceType.DockerHost]: "docker",
  [AIResourceType.PodmanHost]: "podman",
  [AIResourceType.KubernetesCluster]: "kubernetes",
  [AIResourceType.DockerSwarmCluster]: "docker-swarm",
  [AIResourceType.ProxmoxCluster]: "proxmox",
  [AIResourceType.OpenStackCloud]: "openstack",
  [AIResourceType.VMwareVCenter]: "vmware",
  [AIResourceType.XcpNgPool]: "xcp-ng",
  [AIResourceType.CephCluster]: "ceph",
  [AIResourceType.StorageArray]: "storage-arrays",
  [AIResourceType.ServerlessFunction]: "serverless",
  [AIResourceType.CloudResource]: "cloud",
  [AIResourceType.IoTFleet]: "iot",
  [AIResourceType.NetworkDevice]: "network-devices",
  [AIResourceType.DatabaseServer]: "databases",
};

/**
 * Strictly checks whether a toolbox tool is eligible for exposure via
 * `SreIntelligenceTools`: it MUST be in the curated allowlist and MUST carry
 * no mutation/setup/prepare/approval flags.
 */
export function isAllowedReadOnlyToolboxTool(
  tool: ObservabilityTool | undefined,
): tool is ObservabilityTool {
  if (!tool) {
    return false;
  }

  if (!CURATED_SRE_TOOL_SPEC_BY_NAME.has(tool.name)) {
    return false;
  }

  if (
    tool.isMutation === true ||
    Boolean(tool.setupAction) ||
    Boolean(tool.prepareMutation) ||
    Boolean(tool.asksInEveryMode)
  ) {
    return false;
  }

  return true;
}

export function isSreIntelligenceTool(toolName: string): boolean {
  return CURATED_SRE_TOOL_SPEC_BY_NAME.has(toolName);
}

export function getSreIntelligenceToolDomainToolsets(
  toolName: string,
): ReadonlyArray<string> {
  return CURATED_SRE_TOOL_SPEC_BY_NAME.get(toolName)?.domainToolsets || [];
}

export function getSreIntelligenceToolsForDomainToolset(
  toolsetName: string,
): ReadonlyArray<string> {
  return CURATED_SRE_TOOL_SPECS.filter((spec: CuratedSreToolSpec): boolean => {
    return spec.domainToolsets.includes(toolsetName);
  }).map((spec: CuratedSreToolSpec): string => {
    return spec.name;
  });
}

function compactSchemaDescription(
  raw: unknown,
  propertyName?: string | undefined,
): string | undefined {
  if (
    propertyName &&
    Object.prototype.hasOwnProperty.call(
      COMPACT_PROPERTY_DESCRIPTIONS,
      propertyName,
    )
  ) {
    return COMPACT_PROPERTY_DESCRIPTIONS[propertyName];
  }

  if (typeof raw !== "string") {
    return undefined;
  }

  const normalized: string = raw.replace(/\s+/g, " ").trim();
  if (!normalized) {
    return undefined;
  }

  if (normalized.length <= MAX_PROPERTY_DESCRIPTION_LENGTH) {
    return normalized;
  }

  const firstSentenceEnd: number = normalized.indexOf(". ");
  if (
    firstSentenceEnd > 12 &&
    firstSentenceEnd + 1 <= MAX_PROPERTY_DESCRIPTION_LENGTH
  ) {
    return normalized.slice(0, firstSentenceEnd + 1);
  }

  return `${normalized.slice(0, MAX_PROPERTY_DESCRIPTION_LENGTH - 1).trimEnd()}…`;
}

function sanitizeSchemaProperty(
  raw: unknown,
  propertyName?: string | undefined,
): JSONSchemaProperty {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { type: "string" };
  }

  const source: JSONObject = raw as JSONObject;
  const out: JSONSchemaProperty = {};

  if (typeof source["type"] === "string") {
    out.type = source["type"];
  }

  const description: string | undefined = compactSchemaDescription(
    source["description"],
    propertyName,
  );
  if (description) {
    out.description = description;
  }

  if (Array.isArray(source["enum"])) {
    const primitives: Array<string | number | boolean> = [];
    for (const entry of source["enum"]) {
      if (
        typeof entry === "string" ||
        typeof entry === "number" ||
        typeof entry === "boolean"
      ) {
        primitives.push(entry);
      }
    }
    if (primitives.length > 0) {
      out.enum = primitives;
    }
  }

  if (Array.isArray(source["anyOf"])) {
    out.anyOf = source["anyOf"].map((variant: unknown): JSONSchemaProperty => {
      return sanitizeSchemaProperty(variant);
    });
  }

  if (source["items"] && typeof source["items"] === "object") {
    out.items = sanitizeSchemaProperty(source["items"]);
  }

  if (
    source["properties"] &&
    typeof source["properties"] === "object" &&
    !Array.isArray(source["properties"])
  ) {
    const nestedProperties: Record<string, JSONSchemaProperty> = {};
    for (const [key, value] of Object.entries(
      source["properties"] as JSONObject,
    )) {
      nestedProperties[key] = sanitizeSchemaProperty(value, key);
    }
    out.properties = nestedProperties;
  }

  if (typeof source["additionalProperties"] === "boolean") {
    out.additionalProperties = source["additionalProperties"];
  } else if (
    source["additionalProperties"] &&
    typeof source["additionalProperties"] === "object" &&
    !Array.isArray(source["additionalProperties"])
  ) {
    out.additionalProperties = sanitizeSchemaProperty(
      source["additionalProperties"],
    );
  }

  if (Array.isArray(source["required"])) {
    const req: string[] = [];
    for (const item of source["required"]) {
      if (typeof item === "string" && item.length > 0) {
        req.push(item);
      }
    }
    if (req.length > 0) {
      out.required = req;
    }
  }

  if (source["default"] !== undefined) {
    out.default = source["default"];
  }

  if (typeof source["format"] === "string") {
    out.format = source["format"];
  }

  if (typeof source["minimum"] === "number") {
    out.minimum = source["minimum"];
  }

  if (typeof source["maximum"] === "number") {
    out.maximum = source["maximum"];
  }

  if (typeof source["minLength"] === "number") {
    out.minLength = source["minLength"];
  }

  if (typeof source["maxLength"] === "number") {
    out.maxLength = source["maxLength"];
  }

  if (typeof source["pattern"] === "string") {
    out.pattern = source["pattern"];
  }

  return out;
}

/**
 * Convert an internal `AIToolbox` `inputSchema` into a strict, Ajv-valid MCP
 * JSON Schema (no `example` keys, `additionalProperties: false` on root,
 * validated `required` list).
 */
export function convertInputSchema(rawSchema: JSONObject): JSONSchema {
  const rawProps: unknown = rawSchema["properties"];
  const properties: Record<string, JSONSchemaProperty> = {};

  if (rawProps && typeof rawProps === "object" && !Array.isArray(rawProps)) {
    for (const [key, value] of Object.entries(rawProps as JSONObject)) {
      properties[key] = sanitizeSchemaProperty(value, key);
    }
  }

  const rawRequired: unknown = rawSchema["required"];
  const required: string[] = Array.isArray(rawRequired)
    ? rawRequired.filter((item: unknown): item is string => {
        return (
          typeof item === "string" &&
          Object.prototype.hasOwnProperty.call(properties, item)
        );
      })
    : [];

  return {
    type: "object",
    properties,
    ...(required.length > 0 ? { required } : {}),
    additionalProperties: false,
  };
}

let cachedTools: Array<McpToolInfo> | null = null;

/**
 * Build MCP tool definitions for all curated read-only SRE & Analytics
 * intelligence tools from `AIToolbox`. Built lazily on first call to respect
 * `AIToolbox`'s lazy initialization graph.
 */
export function generateSreIntelligenceTools(): McpToolInfo[] {
  if (cachedTools) {
    return cachedTools;
  }

  const generated: McpToolInfo[] = [];

  for (const spec of CURATED_SRE_TOOL_SPECS) {
    const toolboxTool: ObservabilityTool | undefined = AIToolbox.getToolByName(
      spec.name,
    );

    if (!isAllowedReadOnlyToolboxTool(toolboxTool)) {
      continue;
    }

    generated.push({
      name: toolboxTool.name,
      title: spec.title,
      description: spec.description,
      inputSchema: convertInputSchema(toolboxTool.inputSchema),
      annotations: readOnlyToolAnnotations({ idempotent: true }),
      modelName: "SreIntelligence",
      operation: OneUptimeOperation.Read,
      modelType: ModelType.Database,
      singularName: spec.title,
      pluralName: spec.title,
      tableName: "SreIntelligence",
      apiPath: "",
    });
  }

  cachedTools = generated;
  return generated;
}

function validUuid(value: string | undefined): string | null {
  if (!value) {
    return null;
  }
  const trimmed: string = value.trim();
  return ObjectID.isValidUUID(trimmed) ? trimmed : null;
}

function validIsoDate(value: string | undefined): string | null {
  if (!value) {
    return null;
  }
  const trimmed: string = value.trim();
  if (!trimmed || trimmed.length > 64) {
    return null;
  }
  const parsed: Date = new Date(trimmed);
  return Number.isNaN(parsed.getTime()) ? null : parsed.toISOString();
}

function resolveDashboardBaseUrl(override?: string | undefined): string | null {
  const candidate: string = (
    override !== undefined ? override : DashboardClientUrl?.toString() || ""
  )
    .trim()
    .replace(/\/+$/, "");

  if (!candidate) {
    return null;
  }

  return candidate;
}

/**
 * Convert a server-minted `AIChatCitationTarget` into a validated OneUptime
 * Dashboard deep-link URL for the authenticated project. Returns `null` when
 * the target cannot be safely mapped or the dashboard URL is unavailable.
 */
export function buildCitationDeepLink(data: {
  projectId: ObjectID;
  target: AIChatCitationTarget | undefined;
  dashboardBaseUrl?: string | undefined;
}): string | null {
  const target: AIChatCitationTarget | undefined = data.target;
  if (!target) {
    return null;
  }

  const base: string | null = resolveDashboardBaseUrl(data.dashboardBaseUrl);
  if (!base) {
    return null;
  }

  const pid: string = encodeURIComponent(data.projectId.toString());
  const params: Record<string, string> = target.params || {};

  let subPath: string | null = null;
  let queryString: string = "";

  switch (target.type) {
    case AIChatCitationTargetType.Logs:
      subPath = "logs";
      break;
    case AIChatCitationTargetType.Traces:
      subPath = "traces";
      break;
    case AIChatCitationTargetType.TraceView: {
      const traceId: string | undefined = params["traceId"]?.trim();
      subPath =
        traceId && VALID_TRACE_ID_REGEX.test(traceId)
          ? `traces/view/${encodeURIComponent(traceId)}`
          : "traces";
      break;
    }
    case AIChatCitationTargetType.Metrics:
      subPath = "metrics";
      break;
    case AIChatCitationTargetType.Exceptions:
      subPath = "exceptions/unresolved";
      break;
    case AIChatCitationTargetType.Incidents:
      subPath = "incidents";
      break;
    case AIChatCitationTargetType.IncidentView: {
      const id: string | null = validUuid(params["incidentId"]);
      subPath = id ? `incidents/${id}` : "incidents";
      break;
    }
    case AIChatCitationTargetType.Alerts:
      subPath = "alerts";
      break;
    case AIChatCitationTargetType.AlertView: {
      const id: string | null = validUuid(params["alertId"]);
      subPath = id ? `alerts/${id}` : "alerts";
      break;
    }
    case AIChatCitationTargetType.Monitors:
      subPath = "monitors";
      break;
    case AIChatCitationTargetType.MonitorView: {
      const id: string | null = validUuid(params["monitorId"]);
      subPath = id ? `monitors/${id}` : "monitors";
      break;
    }
    case AIChatCitationTargetType.ScheduledMaintenanceEvents:
      subPath = "scheduled-maintenance-events";
      break;
    case AIChatCitationTargetType.ScheduledMaintenanceView: {
      const id: string | null = validUuid(params["scheduledMaintenanceId"]);
      subPath = id
        ? `scheduled-maintenance-events/${id}`
        : "scheduled-maintenance-events";
      break;
    }
    case AIChatCitationTargetType.OnCallPolicies:
      subPath = "on-call-duty/policies";
      break;
    case AIChatCitationTargetType.OnCallPolicyView: {
      const id: string | null = validUuid(
        params["onCallDutyPolicyId"] || params["onCallPolicyId"],
      );
      subPath = id ? `on-call-duty/policies/${id}` : "on-call-duty/policies";
      break;
    }
    case AIChatCitationTargetType.StatusPages:
      subPath = "status-pages";
      break;
    case AIChatCitationTargetType.StatusPageView: {
      const id: string | null = validUuid(params["statusPageId"]);
      subPath = id ? `status-pages/${id}` : "status-pages";
      break;
    }
    case AIChatCitationTargetType.Slos:
      subPath = "slos";
      break;
    case AIChatCitationTargetType.SloView: {
      const id: string | null = validUuid(params["sloId"]);
      subPath = id ? `slos/${id}` : "slos";
      break;
    }
    case AIChatCitationTargetType.Runbooks:
      subPath = "runbooks";
      break;
    case AIChatCitationTargetType.RunbookView: {
      const id: string | null = validUuid(params["runbookId"]);
      subPath = id ? `runbooks/${id}` : "runbooks";
      break;
    }
    case AIChatCitationTargetType.Workflows:
      subPath = "workflows";
      break;
    case AIChatCitationTargetType.WorkflowView: {
      const id: string | null = validUuid(params["workflowId"]);
      subPath = id ? `workflows/${id}` : "workflows";
      break;
    }
    case AIChatCitationTargetType.Probes:
      subPath = "monitors/settings/probes";
      break;
    case AIChatCitationTargetType.Teams:
      subPath = "teams";
      break;
    case AIChatCitationTargetType.SecurityEvents:
      subPath = "security-events";
      break;
    case AIChatCitationTargetType.SecurityCases:
      subPath = "security-events/cases";
      break;
    case AIChatCitationTargetType.SecurityCaseView: {
      const id: string | null = validUuid(params["securityCaseId"]);
      subPath = id ? `security-events/cases/${id}` : "security-events/cases";
      break;
    }
    case AIChatCitationTargetType.ThreatIntel:
      subPath = "security-events/threat-intel";
      break;
    case AIChatCitationTargetType.SecurityPlaybooks:
      subPath = "security-events/playbooks";
      break;
    case AIChatCitationTargetType.RumApplications:
      subPath = "rum";
      break;
    case AIChatCitationTargetType.RumApplicationView: {
      const id: string | null = validUuid(params["rumApplicationId"]);
      subPath = id ? `rum/${id}` : "rum";
      break;
    }
    case AIChatCitationTargetType.ServiceView: {
      const id: string | null = validUuid(params["serviceId"]);
      subPath = id ? `service/${id}` : null;
      break;
    }
    case AIChatCitationTargetType.Profiles: {
      subPath = "profiles";
      const search: URLSearchParams = new URLSearchParams();
      const serviceId: string | null = validUuid(params["serviceId"]);
      if (serviceId) {
        search.set("serviceId", serviceId);
      }
      const profileType: string | undefined = params["profileType"]?.trim();
      if (profileType && SAFE_PROFILE_TYPE_REGEX.test(profileType)) {
        search.set("profileType", profileType);
      }
      const startTime: string | null = validIsoDate(params["startTime"]);
      if (startTime) {
        search.set("startTime", startTime);
      }
      const endTime: string | null = validIsoDate(params["endTime"]);
      if (endTime) {
        search.set("endTime", endTime);
      }
      const encoded: string = search.toString();
      if (encoded) {
        queryString = `?${encoded}`;
      }
      break;
    }
    case AIChatCitationTargetType.TelemetryResources:
    case AIChatCitationTargetType.TelemetryResourceView: {
      const resourceType: string | undefined = params["resourceType"];
      const segment: string | undefined = resourceType
        ? TELEMETRY_RESOURCE_SEGMENTS[resourceType]
        : undefined;
      if (!segment) {
        return null;
      }
      const resourceId: string | null = validUuid(params["resourceId"]);
      subPath =
        target.type === AIChatCitationTargetType.TelemetryResourceView &&
        resourceId
          ? `${segment}/${resourceId}`
          : segment;
      break;
    }
    case AIChatCitationTargetType.DataStores:
      subPath = "data-security/stores";
      break;
    case AIChatCitationTargetType.DataStoreView: {
      const id: string | null = validUuid(params["dataStoreId"]);
      subPath = id ? `data-security/stores/${id}` : "data-security/stores";
      break;
    }
    case AIChatCitationTargetType.DataSecurityIssues:
      subPath = "data-security/issues";
      break;
    case AIChatCitationTargetType.DataSecurityIssueView: {
      const id: string | null = validUuid(params["dataSecurityIssueId"]);
      subPath = id ? `data-security/issues/${id}` : "data-security/issues";
      break;
    }
    case AIChatCitationTargetType.DataSecurityAccess:
      subPath = "data-security/access";
      break;
    case AIChatCitationTargetType.DataTableView: {
      const id: string | null = validUuid(params["dataAssetId"]);
      subPath = id ? `data-observability/tables/${id}` : null;
      break;
    }
    case AIChatCitationTargetType.DataTableLineageView: {
      const id: string | null = validUuid(params["dataAssetId"]);
      subPath = id ? `data-observability/tables/${id}/lineage` : null;
      break;
    }
    case AIChatCitationTargetType.DashboardPage: {
      const rawPath: string | undefined = params["path"];
      if (!rawPath || !rawPath.startsWith("/dashboard/:projectId/")) {
        return null;
      }
      let relative: string = rawPath.slice("/dashboard/:projectId/".length);
      if (relative.includes(":id")) {
        const recordId: string | null = validUuid(params["recordId"]);
        if (!recordId) {
          return null;
        }
        relative = relative.replace(":id", recordId);
      }
      if (relative.includes(":")) {
        return null;
      }
      subPath = relative;
      break;
    }
    default:
      return null;
  }

  if (!subPath) {
    return null;
  }

  return `${base}/${pid}/${subPath}${queryString}`;
}

/**
 * Defense-in-depth secret & PII redaction pass over SRE intelligence output.
 * Reuses `ToolResultSerializer.redactAndOmitEmbeddedData` and avoids
 * double-counting already-redacted placeholders when the text did not change.
 */
export function redactSreToolOutput(data: {
  text: string;
  baseRedactionCount: number;
  keepSecurityObservables?: boolean | undefined;
}): { text: string; redactionCount: number } {
  const pass: { text: string; count: number } =
    ToolResultSerializer.redactAndOmitEmbeddedData(data.text, {
      keepSecurityObservables: data.keepSecurityObservables,
    });

  const additionalRedactions: number =
    pass.text === data.text ? 0 : Math.max(1, pass.count);

  return {
    text: pass.text,
    redactionCount: data.baseRedactionCount + additionalRedactions,
  };
}

/**
 * Verify that an execution context is strictly single-tenant, non-root,
 * non-master-admin, and read-only before invoking any toolbox tool.
 */
export function assertScopedSingleTenantContext(ctx: ToolContext): void {
  if (ctx.props.isRoot || ctx.props.isMasterAdmin) {
    throw new OneUptimeApiError(
      "SRE intelligence MCP tools cannot execute with root or master-admin privileges.",
      403,
    );
  }

  if (ctx.props.isMultiTenantRequest) {
    throw new OneUptimeApiError(
      "SRE intelligence MCP tools must be scoped to a single project.",
      403,
    );
  }

  if (
    !ctx.projectId ||
    !ctx.props.tenantId ||
    ctx.props.tenantId.toString() !== ctx.projectId.toString()
  ) {
    throw new OneUptimeApiError(
      "SRE intelligence MCP tools require a valid single-project tenant scope.",
      403,
    );
  }
}

/**
 * Resolve an authenticated MCP credential (OAuth principal or project API key)
 * into a strictly single-project, read-only `ToolContext` carrying fresh
 * RBAC permissions and team memberships.
 */
export async function resolveSreToolContext(
  credentialInput: McpCredentialInput,
): Promise<ToolContext> {
  const credential: McpCredential = McpCredentialUtil.from(credentialInput);

  if (credential.type === McpCredentialType.None) {
    throw new OneUptimeApiError(
      "API key or OAuth sign-in is required to run SRE intelligence tools.",
      401,
    );
  }

  if (credential.type === McpCredentialType.OAuth) {
    const projectId: ObjectID | undefined =
      credential.principal.grant.projectId;
    const userId: ObjectID | undefined = credential.principal.user.id;

    if (!projectId || !userId) {
      throw new OneUptimeApiError(
        "The OAuth sign-in is missing project or user context.",
        401,
      );
    }

    if (await UserService.isUserBlocked(userId)) {
      throw new OneUptimeApiError("Your user account has been blocked.", 401);
    }

    if (await ProjectService.isProjectBlocked(projectId)) {
      throw new OneUptimeApiError("This project has been blocked.", 403);
    }

    const userGlobalAccessPermissionPromise: Promise<UserGlobalAccessPermission | null> =
      AccessTokenService.getUserGlobalAccessPermission(userId);

    const [
      userGlobalAccessPermission,
      userTenantAccessPermission,
      userTeamIds,
    ]: [
      UserGlobalAccessPermission | null,
      UserTenantAccessPermission | null,
      Array<ObjectID>,
    ] = await Promise.all([
      userGlobalAccessPermissionPromise,
      AccessTokenService.getUserTenantAccessPermission(userId, projectId, {
        userGlobalAccessPermission: userGlobalAccessPermissionPromise,
      }),
      TeamMemberService.getTeamIdsForUser(userId, projectId),
    ]);

    if (!userTenantAccessPermission) {
      throw new OneUptimeApiError(
        "You are no longer a member of the project this MCP client is connected to.",
        401,
      );
    }

    const rawProps: DatabaseCommonInteractionProps = {
      tenantId: projectId,
      userId,
      userType: UserType.User,
      isMasterAdmin: false,
      isReadOnlyCredential: true,
      userTeamIds,
      ...(userGlobalAccessPermission
        ? {
            userGlobalAccessPermission: {
              ...userGlobalAccessPermission,
              projectIds: [projectId],
            },
          }
        : {}),
      userTenantAccessPermission: {
        [projectId.toString()]: userTenantAccessPermission,
      },
      ...(credential.principal.grant.id
        ? { mcpOAuthGrantId: credential.principal.grant.id }
        : {}),
      ...(credential.principal.grant.name
        ? { mcpClientName: credential.principal.grant.name }
        : {}),
    };

    const props: DatabaseCommonInteractionProps =
      await CallerPlan.withPlan(rawProps);

    return {
      projectId,
      props,
      isOutsideChat: true,
    };
  }

  // Project API key credential
  const rawKey: string = credential.apiKey.trim();
  if (!ObjectID.isValidUUID(rawKey)) {
    throw new OneUptimeApiError("Invalid API Key.", 401);
  }

  const apiKeyRow: ResolvedApiKey | null = await ApiKeyService.findApiKey(
    new ObjectID(rawKey),
  );

  if (!apiKeyRow || !apiKeyRow.projectId) {
    throw new OneUptimeApiError("Invalid API Key.", 401);
  }

  if (await ProjectService.isProjectBlocked(apiKeyRow.projectId)) {
    throw new OneUptimeApiError("This project has been blocked.", 403);
  }

  const planRefusal: PaymentRequiredException | null =
    await PlanCutoffCredentialAccess.getRefusal({
      projectId: apiKeyRow.projectId,
      credential: PlanCutoffCredential.ApiKey,
    });

  if (planRefusal) {
    throw new OneUptimeApiError(planRefusal.message, 402);
  }

  const projectId: ObjectID = apiKeyRow.projectId;
  const [userGlobalAccessPermission, userTenantAccessPermission]: [
    UserGlobalAccessPermission,
    UserTenantAccessPermission | null,
  ] = await Promise.all([
    APIKeyAccessPermission.getDefaultApiGlobalPermission(projectId),
    APIKeyAccessPermission.getApiTenantAccessPermission(
      projectId,
      apiKeyRow.id,
    ),
  ]);

  if (!userTenantAccessPermission) {
    throw new OneUptimeApiError(
      "This API key has no permissions in its project.",
      403,
    );
  }

  // Fire-and-forget throttled usage tracking, matching ProjectMiddleware.
  void ApiKeyService.markUsed(apiKeyRow.id);

  const rawProps: DatabaseCommonInteractionProps = {
    tenantId: projectId,
    userType: UserType.API,
    apiKeyId: apiKeyRow.id,
    ...(apiKeyRow.name ? { apiKeyName: apiKeyRow.name } : {}),
    isMasterAdmin: false,
    isReadOnlyCredential: true,
    userGlobalAccessPermission,
    userTenantAccessPermission: {
      [projectId.toString()]: userTenantAccessPermission,
    },
  };

  const props: DatabaseCommonInteractionProps =
    await CallerPlan.withPlan(rawProps);

  return {
    projectId,
    props,
    isOutsideChat: true,
  };
}

function outcomeToApiError(outcome: ToolCallOutcome): OneUptimeApiError {
  const rawMessage: string = (
    outcome.errorMessage ||
    outcome.textForLlm ||
    "Tool execution failed."
  ).trim();
  const safeMessage: string =
    ToolResultSerializer.redactAndOmitEmbeddedData(rawMessage).text;

  switch (outcome.refusal) {
    case AIToolRefusal.Plan:
      return new OneUptimeApiError(safeMessage, 402);
    case AIToolRefusal.Permission:
    case AIToolRefusal.TeamBlock:
    case AIToolRefusal.NotAllowed:
    case AIToolRefusal.ProductOff:
      return new OneUptimeApiError(safeMessage, 403);
    default:
      return new OneUptimeApiError(safeMessage, 400);
  }
}

/**
 * Execute one curated read-only SRE intelligence tool under the caller's
 * authenticated MCP credential, returning a redacted, cited MCP envelope.
 */
export async function executeTool(
  toolName: string,
  args: Record<string, unknown>,
  credential: McpCredentialInput,
  options?: ExecuteSreToolOptions | undefined,
): Promise<JSONObject> {
  const spec: CuratedSreToolSpec | undefined =
    CURATED_SRE_TOOL_SPEC_BY_NAME.get(toolName);

  if (!spec) {
    throw new OneUptimeApiError(
      `Tool '${toolName}' is not a curated read-only SRE intelligence tool.`,
      403,
    );
  }

  const toolboxTool: ObservabilityTool | undefined =
    AIToolbox.getToolByName(toolName);

  if (!isAllowedReadOnlyToolboxTool(toolboxTool)) {
    throw new OneUptimeApiError(
      `Tool '${toolName}' is not permitted for read-only MCP execution.`,
      403,
    );
  }

  if (
    args !== undefined &&
    (args === null || typeof args !== "object" || Array.isArray(args))
  ) {
    throw new OneUptimeApiError(
      `Arguments for '${toolName}' must be a JSON object.`,
      400,
    );
  }

  const sanitizedArgs: JSONObject = readArgumentsTheSchemaTakes(
    toolboxTool,
    (args || {}) as JSONObject,
  );

  const ctx: ToolContext = options?.ctx
    ? {
        ...options.ctx,
        props: {
          ...options.ctx.props,
          isReadOnlyCredential: true,
        },
        isOutsideChat: true,
      }
    : await resolveSreToolContext(credential);

  assertScopedSingleTenantContext(ctx);

  const outcome: ToolCallOutcome = await AIToolbox.executeTool({
    name: toolboxTool.name,
    args: sanitizedArgs,
    ctx,
  });

  if (!outcome.success || !outcome.result) {
    throw outcomeToApiError(outcome);
  }

  const result: ToolExecutionResult = outcome.result;
  const redactedData: { text: string; redactionCount: number } =
    redactSreToolOutput({
      text: result.dataForLlm,
      baseRedactionCount: result.redactionCount,
      keepSecurityObservables: spec.keepSecurityObservables,
    });

  const redactedLabel: string = ToolResultSerializer.redactAndOmitEmbeddedData(
    result.citationLabel || spec.title,
    { keepSecurityObservables: spec.keepSecurityObservables },
  ).text;

  const citationTarget: AIChatCitationTarget | undefined =
    result.citationTarget ??
    deriveCitationTarget(toolboxTool.name, sanitizedArgs);

  const deepLinkUrl: string | null = buildCitationDeepLink({
    projectId: ctx.projectId,
    target: citationTarget,
    dashboardBaseUrl: options?.dashboardBaseUrl,
  });

  const citation: JSONObject = {
    label: redactedLabel,
    ...(deepLinkUrl ? { url: deepLinkUrl } : {}),
    ...(citationTarget
      ? {
          target: {
            type: citationTarget.type,
            ...(citationTarget.params
              ? { params: citationTarget.params as unknown as JSONValue }
              : {}),
          } as JSONObject,
        }
      : {}),
  };

  return {
    success: true,
    tool: toolboxTool.name,
    rowCount: result.rowCount,
    isTruncated: result.isTruncated,
    redactionCount: redactedData.redactionCount,
    data: redactedData.text,
    citation,
  } as JSONObject;
}

export const handleSreIntelligenceTool: typeof executeTool = executeTool;

export default class SreIntelligenceTools {
  public static generateTools(): McpToolInfo[] {
    return generateSreIntelligenceTools();
  }

  public static isSreIntelligenceTool(toolName: string): boolean {
    return isSreIntelligenceTool(toolName);
  }

  public static async executeTool(
    toolName: string,
    args: Record<string, unknown>,
    credential: McpCredentialInput,
    options?: ExecuteSreToolOptions | undefined,
  ): Promise<JSONObject> {
    return await executeTool(toolName, args, credential, options);
  }
}
