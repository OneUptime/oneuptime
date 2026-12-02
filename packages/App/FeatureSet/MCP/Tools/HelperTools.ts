/**
 * Helper Tools
 * Provides utility tools for agents to discover and understand OneUptime MCP capabilities
 */

import { McpToolInfo } from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import ModelType from "../Types/ModelType";
import { sanitizeToolName } from "./SchemaConverter";
import { readOnlyToolAnnotations } from "./ToolAnnotations";
import { CALL_READ_TOOL_NAME } from "./CallReadTool";
import { describeResource } from "./DescribeResource";
import {
  MOVE_IN_LIST_TOOL_NAME,
  findMovableList,
  isMovableTable,
} from "./MoveInList";
import {
  AVAILABLE_TOOLSET_NAMES,
  CORE_TOOL_NAMES,
  McpToolsetName,
  filterToolsByToolsets,
  getDomainToolsetsForTable,
} from "./Toolsets";

export const DEFAULT_UNFILTERED_RESOURCES_LIMIT: number = 25;
export const MAX_LIST_RESOURCES_LIMIT: number = 200;

export const DESCRIBE_RESOURCE_TOOL_NAME: string =
  "oneuptime_describe_resource";

export interface ResourceInfo {
  name: string;
  singularName: string;
  pluralName: string;
  // What its tools are named by, when it differs (McpToolInfo).
  apiSingularName?: string | undefined;
  apiPluralName?: string | undefined;
  description: string;
  operations: string[];
  modelType: ModelType;
}

// The resources behind the tools generated for models.
function getResources(resourceTools: McpToolInfo[]): ResourceInfo[] {
  const resources: Map<string, ResourceInfo> = new Map();

  for (const tool of resourceTools) {
    if (!resources.has(tool.tableName)) {
      resources.set(tool.tableName, {
        name: tool.tableName,
        singularName: tool.singularName,
        pluralName: tool.pluralName,
        apiSingularName: tool.apiSingularName,
        apiPluralName: tool.apiPluralName,
        description: getResourceDescription(tool.singularName),
        operations: [],
        modelType: tool.modelType,
      });
    }
    const resource: ResourceInfo | undefined = resources.get(tool.tableName);
    if (resource) {
      resource.operations.push(tool.operation);
    }
  }

  return Array.from(resources.values());
}

/**
 * Generate helper tools for MCP
 */
export function generateHelperTools(): McpToolInfo[] {
  return [
    createHelpTool(),
    createResourceInfoTool(),
    createDescribeResourceTool(),
  ];
}

/*
 * What oneuptime_list_resources says a resource is, by its model's
 * singularName - the name it is looked up by. A key that is no model's
 * singularName is never shown: "Scheduled Maintenance" waited here unused
 * until #6817 named the model "Maintenance Event". HelperTools.test holds
 * every key to a model's name.
 */
export const RESOURCE_DESCRIPTIONS: Readonly<Record<string, string>> = {
  Incident:
    "Represents service disruptions or issues affecting your systems. Track incident lifecycle from creation to resolution.",
  Monitor:
    "Defines what to monitor (websites, APIs, servers) and how to check their health and availability.",
  Alert:
    "Notifications triggered when monitors detect issues. Configures who gets notified and how.",
  "Status Page":
    "Public-facing page showing the status of your services to your customers.",
  "Maintenance Event":
    "Planned downtime events that inform users about expected service interruptions.",
  Team: "Groups of users with shared access to project resources.",
  "On-Call Policy":
    "Defines escalation rules and schedules for incident response.",
  "Incident State":
    "Represents the lifecycle states of incidents (e.g., Created, Acknowledged, Resolved).",
  "Monitor Status":
    "Represents the health states of monitors (e.g., Operational, Degraded, Offline).",
  "Incident Severity":
    "Severity levels for incidents (e.g., Critical, Major, Minor). List these to find the incidentSeverityId required by create_incident.",
  "Alert State":
    "Lifecycle states of alerts (e.g., Created, Acknowledged, Resolved).",
  "Alert Severity":
    "Severity levels for alerts. List these to find the alertSeverityId required by create_alert.",
  "Incident State Timeline":
    "History of state changes for incidents. Creating an entry changes the incident's state (this is how acknowledge/resolve work).",
  "Alert State Timeline":
    "History of state changes for alerts. Creating an entry changes the alert's state.",
  "Incident Public Note":
    "Status-page-visible notes on incidents, seen by customers and subscribers.",
  "Incident Internal Note":
    "Internal notes on incidents. Only the people who can see the incident can read them.",
  "Incident Alert":
    "Links an alert to an incident (many-to-many). Create one to link an alert to an incident, delete it to unlink. List these by incidentId to see an incident's linked alerts, or by alertId to see the incidents an alert is linked to.",
  "Alert Internal Note":
    "Internal notes on alerts. Only the people who can see the alert can read them.",
  "Status Page Announcement": "Announcements posted to your status pages.",
  "Scheduled Maintenance State":
    "Lifecycle states for maintenance events (e.g., Scheduled, Ongoing, Completed).",
  Label: "Labels for organizing and filtering project resources.",
  "Monitor Status Event":
    "History of monitor status changes — useful for investigating when a monitor went down or recovered.",
  Log: "OpenTelemetry log records from your services. Filter by time range and service.",
  Metric: "OpenTelemetry metrics from your services.",
  Span: "OpenTelemetry trace spans from your services.",
  "Exception Instance": "Application exceptions captured via telemetry.",
  "Monitor Log":
    "Raw probe results for monitors — explains why a monitor check passed or failed.",
  "Service Level Objective":
    "Service Level Objectives (SLOs) with reliability targets, compliance windows, and error budgets.",
  "On-Call Schedule":
    "On-call rotation schedules defining who is on call at any time across layers and handoffs.",
  Workflow:
    "Automated workflows connecting OneUptime events to webhooks, Slack, Jira, and external systems.",
  Runbook:
    "Reusable response checklists and scripted procedures that can be attached to incidents, alerts, or maintenance.",
  Service:
    "Applications and microservices tracked in your project, linking telemetry, monitors, SLOs, incidents, and owners.",
  Host: "Servers and virtual machines monitored in your project.",
};

function getResourceDescription(singularName: string): string {
  return (
    RESOURCE_DESCRIPTIONS[singularName] ||
    `Manages ${singularName} resources in OneUptime.`
  );
}

function createHelpTool(): McpToolInfo {
  return {
    name: "oneuptime_help",
    description: `Get help and guidance for using the OneUptime MCP server. Returns information about available resources and common operations. Use this tool first to understand what you can do with OneUptime.

COMMON WORKFLOWS:
1. Orient yourself: Use oneuptime_whoami to see your project, oneuptime_list_resources to see what you can work with
2. List incidents: Use list_incidents to see current incidents
3. Respond: Use acknowledge_incident / resolve_incident / add_incident_note
4. Investigate: Use list_logs, list_metrics, list_spans, list_monitor_logs (always with a time-range filter)
5. Create incident: Use list_incident_severities to get a severity ID, then create_incident
6. Filter or sort on a field: Use ${DESCRIBE_RESOURCE_TOOL_NAME} to see a resource's fields
7. Read any other resource: Use ${CALL_READ_TOOL_NAME} for read-only tools not listed in core
8. Set up monitoring: Use set_up_website_monitoring, set_up_paging and publish_status_page, one call each`,
    inputSchema: {
      type: "object",
      properties: {
        topic: {
          type: "string",
          description: "Optional topic to get help on.",
          enum: [
            "resources",
            "incidents",
            "monitors",
            "alerts",
            "workflows",
            "examples",
          ],
        },
      },
      additionalProperties: false,
    },
    title: "OneUptime Help",
    annotations: readOnlyToolAnnotations(),
    modelName: "Help",
    operation: OneUptimeOperation.Read,
    modelType: ModelType.Database,
    singularName: "Help",
    pluralName: "Help",
    tableName: "Help",
    apiPath: "",
  };
}

function createResourceInfoTool(): McpToolInfo {
  return {
    name: "oneuptime_list_resources",
    description: "List available OneUptime resources and their tools.",
    inputSchema: {
      type: "object",
      properties: {
        search: {
          type: "string",
          description: "Filter by name or tool.",
        },
        toolset: {
          type: "string",
          description: "Filter by toolset name.",
        },
        limit: {
          type: "number",
          description: `Max results (default ${DEFAULT_UNFILTERED_RESOURCES_LIMIT}).`,
        },
      },
      additionalProperties: false,
    },
    title: "List OneUptime Resources",
    annotations: readOnlyToolAnnotations(),
    modelName: "ResourceInfo",
    operation: OneUptimeOperation.List,
    modelType: ModelType.Database,
    singularName: "Resource",
    pluralName: "Resources",
    tableName: "ResourceInfo",
    apiPath: "",
  };
}

function createDescribeResourceTool(): McpToolInfo {
  return {
    name: "oneuptime_describe_resource",
    description:
      "Get the fields of one OneUptime resource: what each means, and how to filter, sort and select on it. Use it before filtering or sorting a list_ or count_ tool, or to understand a field of a create_ or update_ tool.",
    inputSchema: {
      type: "object",
      properties: {
        resource: {
          type: "string",
          description:
            'The resource, or any of its tools. Examples: "Incident", "list_incidents".',
        },
      },
      required: ["resource"],
      additionalProperties: false,
    },
    title: "Describe OneUptime Resource",
    annotations: readOnlyToolAnnotations(),
    modelName: "ResourceDescription",
    operation: OneUptimeOperation.Read,
    modelType: ModelType.Database,
    singularName: "Resource Description",
    pluralName: "Resource Descriptions",
    tableName: "ResourceDescription",
    apiPath: "",
  };
}

/**
 * Handle helper tool execution
 */
export function handleHelperTool(
  toolName: string,
  args: Record<string, unknown>,
  resourceTools: McpToolInfo[],
  readOnlyWorkflowTools?: McpToolInfo[] | undefined,
): string {
  const resourceList: ResourceInfo[] = getResources(resourceTools);

  if (toolName === "oneuptime_help") {
    return handleHelpTool(args, resourceList);
  } else if (toolName === "oneuptime_list_resources") {
    return handleListResourcesTool(
      resourceList,
      args,
      resourceTools,
      readOnlyWorkflowTools,
    );
  } else if (toolName === DESCRIBE_RESOURCE_TOOL_NAME) {
    return handleDescribeResourceTool(args, resourceList);
  }

  return JSON.stringify({ error: "Unknown helper tool" });
}

function handleHelpTool(
  args: Record<string, unknown>,
  resourceList: ResourceInfo[],
): string {
  const topic: string = (args["topic"] as string) || "general";

  const response: Record<string, unknown> = {
    success: true,
    topic,
    data: {} as Record<string, unknown>,
  };

  switch (topic) {
    case "resources":
      (response["data"] as Record<string, unknown>)["resources"] =
        resourceList.map((r: ResourceInfo) => {
          return {
            name: r.name,
            singularName: r.singularName,
            pluralName: r.pluralName,
            description: r.description,
            availableOperations: r.operations,
          };
        });
      (response["data"] as Record<string, unknown>)["hint"] =
        `Use the specific tool for each operation (e.g. list_incidents, create_incident, get_incident). Any read-only tool (get_*, list_*, count_*) not listed directly in the default core toolset can be invoked via ${CALL_READ_TOOL_NAME}.`;
      break;

    case "incidents":
      (response["data"] as Record<string, unknown>)["description"] =
        "Incidents represent service disruptions or issues. They have states (Created, Acknowledged, Resolved) and severities.";
      (response["data"] as Record<string, unknown>)["commonOperations"] = [
        {
          tool: "list_incidents",
          description:
            "List all incidents, optionally filtered by state or severity",
        },
        {
          tool: "create_incident",
          description:
            "Create a new incident. Requires incidentSeverityId — get one from list_incident_severities first. projectId is inferred from your API key.",
        },
        {
          tool: "acknowledge_incident / resolve_incident",
          description: "Move an incident through its lifecycle in one call",
        },
        {
          tool: "add_incident_note",
          description:
            "Add an internal note (only the people who can see the incident can read it) or a public note (on the status page) to an incident",
        },
        {
          tool: "count_incidents",
          description: "Get count of incidents by state",
        },
      ];
      (response["data"] as Record<string, unknown>)["example"] = {
        createIncident: {
          title: "Database connection failure",
          description: "Production database is not responding to queries",
          incidentSeverityId: "<uuid from list_incident_severities>",
        },
      };
      break;

    case "monitors":
      (response["data"] as Record<string, unknown>)["description"] =
        "Monitors check the health and availability of your services (websites, APIs, servers).";
      (response["data"] as Record<string, unknown>)["commonOperations"] = [
        {
          tool: "list_monitors",
          description: "List all monitors and their current status",
        },
        {
          tool: "set_up_website_monitoring",
          description:
            "Monitor a website or API address in one call, with the criteria the website guided setup gives it (signed in with OAuth)",
        },
        {
          tool: "set_up_service_monitor",
          description:
            "One of the monitors the telemetry guided setup recommends for a service that sends telemetry: errors, slow_requests, exceptions or error_logs (signed in with OAuth)",
        },
        {
          tool: "who_is_told",
          description:
            "Who is paged and emailed when a monitor goes down, and what would stop them being reached",
        },
        {
          tool: "create_monitor",
          description: "Create a new monitor to watch a service",
        },
        {
          tool: "update_monitor",
          description: "Update monitor configuration or enable/disable",
        },
        { tool: "count_monitors", description: "Get total number of monitors" },
      ];
      break;

    case "alerts":
      (response["data"] as Record<string, unknown>)["description"] =
        "Alerts are notifications sent when monitors detect issues.";
      (response["data"] as Record<string, unknown>)["commonOperations"] = [
        {
          tool: "list_alerts",
          description: "List all alerts and their status",
        },
        { tool: "count_alerts", description: "Get count of alerts" },
      ];
      break;

    case "workflows":
      (response["data"] as Record<string, unknown>)["workflows"] = [
        {
          name: "Monitor a website, page me and show it on a status page",
          steps: [
            "1. Use set_up_website_monitoring with the address",
            "2. Use set_up_paging in a project that pages nobody yet (who is paged, and how they asked to be reached), or add_to_on_call_policy to add people to a policy it has",
            "3. Use set_how_to_reach_me for how pages reach the person, such as a text, then a call after five minutes",
            "4. Use publish_status_page with the monitor, or add_monitors_to_status_page for a page the project has",
            "5. Use who_is_told with the monitor to check who is told when it goes down",
          ],
        },
        {
          name: "Monitor a service that sends telemetry",
          steps: [
            "1. Use set_up_service_monitor once for each recommended monitor: errors, slow_requests, exceptions and error_logs",
            "2. Each opens an alert for the team: who is told is the project's on-call rules for alerts",
          ],
        },
        {
          name: "Bring someone new on call",
          steps: [
            "1. Use invite_people with their email address: OneUptime emails them an invitation",
            "2. Once they join, use add_to_on_call_policy to add them to a policy",
          ],
        },
        {
          name: "Check system status",
          steps: [
            "1. Use count_incidents to see if there are active incidents",
            "2. Use list_monitors with query to find any monitors with issues",
            "3. Use list_incidents to get details of any active incidents",
          ],
        },
        {
          name: "Respond to an incident",
          steps: [
            "1. Use acknowledge_incident to signal you are on it and list_incident_internal_notes to read existing responder notes",
            "2. Investigate: list_monitor_logs and list_monitor_status_events for failing monitors, list_change_events for recent deploys, and list_logs / list_exception_instances / list_spans for the affected service (always filter by time range)",
            "3. Use add_incident_note (visibility: public) to post a status update",
            "4. Use resolve_incident once fixed",
          ],
        },
        {
          name: "Create and manage incident",
          steps: [
            "1. Use list_incident_severities to get a severity ID",
            "2. Use create_incident with title, description, and incidentSeverityId (projectId is inferred from your API key)",
            "3. Use acknowledge_incident / resolve_incident as the incident progresses",
          ],
        },
        {
          name: "Incident summary report",
          steps: [
            "1. Use count_incidents to get total count",
            "2. Use list_incidents with sort by createdAt descending",
            "3. Group and summarize the results",
          ],
        },
      ];
      break;

    case "examples":
      (response["data"] as Record<string, unknown>)["examples"] = {
        listRecentIncidents: {
          tool: "list_incidents",
          args: { limit: 10, sort: { createdAt: "DESC" } },
        },
        recentErrorLogs: {
          tool: "list_logs",
          args: {
            query: {
              time: { _type: "GreaterThan", value: "<ISO-8601 timestamp>" },
              severityText: "Error",
            },
            limit: 20,
            sort: { time: "DESC" },
          },
        },
        countActiveIncidents: {
          tool: "count_incidents",
          args: { query: {} },
        },
        getSpecificIncident: {
          tool: "get_incident",
          args: { id: "<incident-uuid>" },
        },
        updateIncidentTitle: {
          tool: "update_incident",
          args: { id: "<incident-uuid>", title: "Updated title" },
        },
        acknowledgeIncident: {
          tool: "acknowledge_incident",
          args: { incidentId: "<incident-uuid>" },
        },
        postPublicUpdate: {
          tool: "add_incident_note",
          args: {
            incidentId: "<incident-uuid>",
            note: "We have identified the issue and are working on a fix.",
            visibility: "public",
          },
        },
      };
      break;

    default:
      (response["data"] as Record<string, unknown>)["welcome"] =
        "Welcome to OneUptime MCP Server!";
      (response["data"] as Record<string, unknown>)["description"] =
        "OneUptime is an open-source monitoring platform. This MCP server lets you manage incidents, monitors, alerts, and more.";
      (response["data"] as Record<string, unknown>)["availableTopics"] = [
        "resources",
        "incidents",
        "monitors",
        "alerts",
        "workflows",
        "examples",
      ];
      (response["data"] as Record<string, unknown>)["quickStart"] = [
        "1. Use 'oneuptime_whoami' to see which project your API key belongs to",
        "2. Use 'oneuptime_list_resources' to see all available resources",
        "3. Use 'list_*' tools to browse existing data",
        `4. Use '${DESCRIBE_RESOURCE_TOOL_NAME}' to see a resource's fields before filtering or sorting`,
        "5. Use 'acknowledge_incident', 'resolve_incident', 'add_incident_note' for incident response",
        "6. Use 'list_logs', 'list_metrics', 'list_spans', 'list_change_events' to investigate telemetry (always filter by time range)",
        `7. Use '${CALL_READ_TOOL_NAME}' to invoke any read-only tool discovered via 'oneuptime_list_resources' that is not listed directly in the default core profile`,
        "8. Connect with ?toolsets=core,incidents,monitors,telemetry (or ?toolsets=all) to choose which tool groups appear in tools/list",
      ];
      (response["data"] as Record<string, unknown>)["resourceCount"] =
        resourceList.length;
      break;
  }

  return JSON.stringify(response);
}

// A resource's tools by operation.
function getResourceTools(resource: ResourceInfo): Record<string, string> {
  // Tool names must match ToolGenerator exactly — always sanitize
  const singular: string = sanitizeToolName(
    resource.apiSingularName || resource.singularName,
  );
  const plural: string = sanitizeToolName(
    resource.apiPluralName || resource.pluralName,
  );
  const operations: string[] = resource.operations;

  const tools: Record<string, string> = {};
  if (operations.includes(OneUptimeOperation.Create)) {
    tools["create"] = `create_${singular}`;
  }
  if (operations.includes(OneUptimeOperation.Read)) {
    tools["get"] = `get_${singular}`;
  }
  if (operations.includes(OneUptimeOperation.List)) {
    tools["list"] = `list_${plural}`;
  }
  if (operations.includes(OneUptimeOperation.Update)) {
    tools["update"] = `update_${singular}`;
  }
  if (operations.includes(OneUptimeOperation.Delete)) {
    tools["delete"] = `delete_${singular}`;
  }
  if (operations.includes(OneUptimeOperation.Count)) {
    tools["count"] = `count_${plural}`;
  }

  return tools;
}

/*
 * A resource's tools as the help tools list them: its own, and the move of a
 * row past others when its rows are a list in order (MoveInList) - a tool
 * every such list shares, so it is listed here and never found by.
 */
function getListedTools(resource: ResourceInfo): Record<string, string> {
  return {
    ...getResourceTools(resource),
    ...(isMovableTable(resource.name) ? { move: MOVE_IN_LIST_TOOL_NAME } : {}),
  };
}

function isCoreResource(resource: ResourceInfo): boolean {
  const tools: Record<string, string> = getResourceTools(resource);
  return Object.values(tools).some((toolName: string): boolean => {
    return CORE_TOOL_NAMES.has(toolName);
  });
}

function buildToolsetSummary(
  resources: ResourceInfo[],
): Array<{ toolset: string; resourceCount: number }> {
  const counts: Map<string, number> = new Map();

  for (const resource of resources) {
    for (const domain of getDomainToolsetsForTable(resource.name)) {
      counts.set(domain, (counts.get(domain) || 0) + 1);
    }
  }

  return Array.from(counts.entries())
    .sort((a: [string, number], b: [string, number]): number => {
      return a[0].localeCompare(b[0]);
    })
    .map(
      ([toolset, resourceCount]: [string, number]): {
        toolset: string;
        resourceCount: number;
      } => {
        return { toolset, resourceCount };
      },
    );
}

function handleListResourcesTool(
  resources: ResourceInfo[],
  args: Record<string, unknown> = {},
  resourceTools: McpToolInfo[] = [],
  readOnlyWorkflowTools?: McpToolInfo[] | undefined,
): string {
  const rawSearch: unknown = args["search"];
  const rawToolset: unknown = args["toolset"];
  const rawLimit: unknown = args["limit"];

  const search: string | undefined =
    typeof rawSearch === "string" && rawSearch.trim().length > 0
      ? rawSearch.trim().toLowerCase()
      : undefined;

  let toolset: McpToolsetName | undefined = undefined;
  if (typeof rawToolset === "string" && rawToolset.trim().length > 0) {
    const normalizedToolset: string = rawToolset.trim().toLowerCase();
    if (
      !AVAILABLE_TOOLSET_NAMES.includes(normalizedToolset as McpToolsetName)
    ) {
      throw new Error(
        `Unknown toolset "${rawToolset}". Valid toolsets are: ${AVAILABLE_TOOLSET_NAMES.join(", ")}.`,
      );
    }
    toolset = normalizedToolset as McpToolsetName;
  }

  let requestedLimit: number | undefined = undefined;
  if (typeof rawLimit === "number" && Number.isFinite(rawLimit)) {
    requestedLimit = Math.max(
      1,
      Math.min(Math.floor(rawLimit), MAX_LIST_RESOURCES_LIMIT),
    );
  }

  let filtered: ResourceInfo[] = resources;

  if (toolset && toolset !== "all") {
    const matchingTools: McpToolInfo[] = filterToolsByToolsets(resourceTools, [
      toolset,
    ]);
    const matchingTables: Set<string> = new Set<string>(
      matchingTools.map((t: McpToolInfo): string => {
        return t.tableName;
      }),
    );
    filtered = filtered.filter((r: ResourceInfo): boolean => {
      return matchingTables.has(r.name);
    });
  }

  if (search) {
    filtered = filtered.filter((r: ResourceInfo): boolean => {
      const toolNames: Array<string> = Object.values(getListedTools(r));
      return (
        r.name.toLowerCase().includes(search) ||
        r.singularName.toLowerCase().includes(search) ||
        r.pluralName.toLowerCase().includes(search) ||
        (r.apiSingularName?.toLowerCase().includes(search) ?? false) ||
        (r.apiPluralName?.toLowerCase().includes(search) ?? false) ||
        r.description.toLowerCase().includes(search) ||
        toolNames.some((toolName: string): boolean => {
          return toolName.toLowerCase().includes(search);
        })
      );
    });
  }

  const isUnfiltered: boolean = !search && !toolset;

  // When unfiltered on a large catalog, surface core SRE resources first.
  const ordered: ResourceInfo[] =
    isUnfiltered && filtered.length > DEFAULT_UNFILTERED_RESOURCES_LIMIT
      ? [...filtered].sort((a: ResourceInfo, b: ResourceInfo): number => {
          const aCore: number = isCoreResource(a) ? 0 : 1;
          const bCore: number = isCoreResource(b) ? 0 : 1;
          return aCore - bCore;
        })
      : filtered;

  const effectiveLimit: number =
    requestedLimit !== undefined
      ? requestedLimit
      : isUnfiltered
        ? DEFAULT_UNFILTERED_RESOURCES_LIMIT
        : MAX_LIST_RESOURCES_LIMIT;

  const limited: ResourceInfo[] = ordered.slice(0, effectiveLimit);
  const truncated: boolean = limited.length < filtered.length;

  const response: Record<string, unknown> = {
    success: true,
    totalResources: filtered.length,
    returnedCount: limited.length,
    ...(truncated ? { truncated: true } : {}),
    ...(search ? { search } : {}),
    ...(toolset ? { toolset } : {}),
    resources: limited.map((r: ResourceInfo) => {
      return {
        name: r.name,
        singularName: r.singularName,
        pluralName: r.pluralName,
        description: r.description,
        operations: r.operations,
        tools: getListedTools(r),
      };
    }),
  };

  const readOnlyCallHint: string = `Any read-only tool (get_*, list_*, count_*) listed can be invoked via '${CALL_READ_TOOL_NAME}' even when not listed directly in the default core toolset. To call write tools outside core, connect with ?toolsets=all or the relevant domain toolset.`;

  if (truncated) {
    response["toolsetSummary"] = buildToolsetSummary(resources);
    response["hint"] =
      `Showing ${limited.length} of ${filtered.length} resources. Pass { search: "keyword" } or { toolset: "<name>" } (or a higher { limit }) to inspect specific domains. ${readOnlyCallHint}`;
  } else {
    response["hint"] = readOnlyCallHint;
  }

  if (readOnlyWorkflowTools && readOnlyWorkflowTools.length > 0) {
    let matchingWorkflowReads: McpToolInfo[] = readOnlyWorkflowTools;
    if (toolset && toolset !== "all") {
      matchingWorkflowReads = filterToolsByToolsets(matchingWorkflowReads, [
        toolset,
      ]);
    }
    if (search) {
      matchingWorkflowReads = matchingWorkflowReads.filter(
        (tool: McpToolInfo): boolean => {
          return (
            tool.name.toLowerCase().includes(search) ||
            (tool.title?.toLowerCase().includes(search) ?? false) ||
            tool.description.toLowerCase().includes(search)
          );
        },
      );
    }
    if (matchingWorkflowReads.length > 0) {
      response["readOnlyWorkflowTools"] = matchingWorkflowReads.map(
        (tool: McpToolInfo) => {
          return {
            name: tool.name,
            title: tool.title || tool.name,
          };
        },
      );
    }
  }

  return JSON.stringify(response);
}

// A resource by its name, in any form, or by the name of one of its tools.
function findResource(
  name: string,
  resources: ResourceInfo[],
): ResourceInfo | undefined {
  const wanted: string = sanitizeToolName(name);

  return resources.find((resource: ResourceInfo): boolean => {
    return (
      [
        resource.name,
        resource.singularName,
        resource.pluralName,
        // A renamed resource is found by the names it had, too.
        resource.apiSingularName || "",
        resource.apiPluralName || "",
      ]
        .filter(Boolean)
        .map(sanitizeToolName)
        .includes(wanted) ||
      Object.values(getResourceTools(resource)).includes(wanted)
    );
  });
}

function handleDescribeResourceTool(
  args: Record<string, unknown>,
  resources: ResourceInfo[],
): string {
  const name: unknown = args["resource"];
  const resource: ResourceInfo | undefined =
    typeof name === "string" ? findResource(name, resources) : undefined;

  if (!resource) {
    // Thrown, so the agent reads it as a failed call: see handleCallTool.
    throw new Error(
      `Unknown resource ${JSON.stringify(name)}. Use oneuptime_list_resources to see the resources.`,
    );
  }

  return describeResource({
    name: resource.name,
    singularName: resource.singularName,
    modelType: resource.modelType,
    tools: getListedTools(resource),
    listColumn: findMovableList(resource.name)?.column,
  });
}

/**
 * Check if a tool is a helper tool (doesn't require API key)
 */
export function isHelperTool(toolName: string): boolean {
  return (
    toolName === "oneuptime_help" ||
    toolName === "oneuptime_list_resources" ||
    toolName === DESCRIBE_RESOURCE_TOOL_NAME
  );
}

/**
 * Check if a tool doesn't require API key (helper or public status page tool)
 */
export function isPublicTool(toolName: string): boolean {
  // Import check is done in ToolHandler to avoid circular dependencies
  return isHelperTool(toolName);
}
