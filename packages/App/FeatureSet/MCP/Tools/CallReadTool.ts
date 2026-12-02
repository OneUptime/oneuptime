/**
 * Call Read-Only Tool
 *
 * Strictly read-only, project-scoped dispatcher for the default `core` MCP
 * profile.
 *
 * When a client connects to `/mcp` without `?toolsets=`, `tools/list` returns
 * the curated `core` profile (<= 60 tools) so IDE clients stay within their
 * tool-count and token budgets, while `oneuptime_list_resources` and
 * `oneuptime_describe_resource` advertise all resources in the catalog.
 *
 * Without a read dispatcher, an agent investigating an incident or cross-domain
 * outage could discover `list_security_events`, `get_data_table_lineage`,
 * `get_runbook`, or `list_cloud_budgets` through `oneuptime_list_resources` and
 * inspect their fields with `oneuptime_describe_resource`, yet have no tool in
 * `tools/list` to run them.
 *
 * Security invariants enforced here:
 * - Strictly read-only: refuses every write/create/update/delete tool and every
 *   mutating workflow tool (checks both `RequestGate.getToolAccess` and
 *   `annotations.readOnlyHint`).
 * - Strictly project-scoped (`openWorldHint: false`): refuses open-world and
 *   public tools (which are already listed directly in `core`).
 * - Strictly respects the request's `callableTools`: an explicit `?toolsets=...`
 *   filter scopes `callableTools`, so this tool can never escape an explicit
 *   toolset allowlist or server write policy (`MCP_READ_ONLY`,
 *   `MCP_ALLOW_DESTRUCTIVE`).
 * - Non-recursive: refuses calling itself.
 */

import { JSONSchema, McpToolInfo } from "../Types/McpTypes";

export const CALL_READ_TOOL_NAME: string = "oneuptime_call_read_tool";

export type ReadToolAccessLevel = "public" | "read" | "write";

export interface CallReadToolDefinition {
  name: string;
  title: string;
  description: string;
  inputSchema: JSONSchema;
  readOnly: true;
}

export type ResolveReadToolCallResult =
  | {
      ok: true;
      targetName: string;
      targetArgs: Record<string, unknown>;
    }
  | {
      ok: false;
      error: string;
      suggestion: string;
    };

export function getCallReadToolDefinition(): CallReadToolDefinition {
  return {
    name: CALL_READ_TOOL_NAME,
    title: "Call Read-Only Tool",
    description:
      "Call any project read-only tool outside core (get_*, list_*, count_*, get_data_table_freshness, get_data_table_lineage, query_data_security_proposals, draft_data_security_rule). Discover names with oneuptime_list_resources and fields with oneuptime_describe_resource. Refuses writes.",
    inputSchema: {
      type: "object",
      properties: {
        tool: {
          type: "string",
          description:
            "Read-only tool name, such as list_security_events, get_data_table_lineage, or get_runbook.",
        },
        arguments: {
          type: "object",
          description: "Arguments for the target tool.",
          additionalProperties: true,
        },
      },
      required: ["tool"],
      additionalProperties: false,
    },
    readOnly: true,
  };
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Validate arguments and check whether the target tool is a permitted
 * project-scoped read-only tool inside `callableTools`.
 */
export function resolveReadToolCall(data: {
  args: Record<string, unknown>;
  callableTools: McpToolInfo[];
  getToolAccess: (
    toolName: string,
    tools: McpToolInfo[],
  ) => ReadToolAccessLevel;
  isPublicTool?: ((toolName: string) => boolean) | undefined;
  isMutatingWorkflowTool?: ((toolName: string) => boolean) | undefined;
  getDomainToolsets?: ((tool: McpToolInfo) => Array<string>) | undefined;
}): ResolveReadToolCallResult {
  const rawTool: unknown = data.args["tool"];

  if (typeof rawTool !== "string" || rawTool.trim().length === 0) {
    return {
      ok: false,
      error: "Missing required string parameter 'tool'.",
      suggestion:
        "Pass the name of a read-only tool (such as 'list_security_events', 'get_runbook', or 'get_data_table_lineage'). Use 'oneuptime_list_resources' to discover tool names.",
    };
  }

  const targetName: string = rawTool.trim();
  const rawArguments: unknown = data.args["arguments"];

  if (rawArguments !== undefined && !isPlainObject(rawArguments)) {
    return {
      ok: false,
      error: "Parameter 'arguments' must be a JSON object.",
      suggestion:
        "Pass an object matching the target tool's parameters, or omit 'arguments' if the tool takes none.",
    };
  }

  const targetArgs: Record<string, unknown> =
    (rawArguments as Record<string, unknown> | undefined) || {};

  if (targetName === CALL_READ_TOOL_NAME) {
    return {
      ok: false,
      error: `Cannot invoke '${CALL_READ_TOOL_NAME}' recursively.`,
      suggestion:
        "Pass the name of the read-only resource or workflow tool directly in 'tool'.",
    };
  }

  if (data.isPublicTool && data.isPublicTool(targetName)) {
    return {
      ok: false,
      error: `Tool '${targetName}' is a public tool already listed directly on this server and does not run through '${CALL_READ_TOOL_NAME}'.`,
      suggestion: `Call '${targetName}' directly instead of through '${CALL_READ_TOOL_NAME}'.`,
    };
  }

  const targetTool: McpToolInfo | undefined = data.callableTools.find(
    (candidate: McpToolInfo): boolean => {
      return candidate.name === targetName;
    },
  );

  if (!targetTool) {
    if (
      data.isMutatingWorkflowTool &&
      data.isMutatingWorkflowTool(targetName)
    ) {
      return {
        ok: false,
        error: `Tool '${targetName}' modifies data and cannot be invoked through '${CALL_READ_TOOL_NAME}', which is strictly read-only.`,
        suggestion: `Do not retry write tools through '${CALL_READ_TOOL_NAME}'. Connect with ?toolsets=all (when write tools are enabled on this server) to call '${targetName}' directly.`,
      };
    }

    return {
      ok: false,
      error: `Tool '${targetName}' is not available in the active toolsets (or does not exist).`,
      suggestion:
        "Use 'oneuptime_list_resources' to see available resources and their read-only tools, or connect with ?toolsets=all.",
    };
  }

  const access: ReadToolAccessLevel = data.getToolAccess(
    targetName,
    data.callableTools,
  );

  if (access === "public") {
    return {
      ok: false,
      error: `Tool '${targetName}' is a public tool already listed directly on this server and does not run through '${CALL_READ_TOOL_NAME}'.`,
      suggestion: `Call '${targetName}' directly instead of through '${CALL_READ_TOOL_NAME}'.`,
    };
  }

  if (access !== "read" || targetTool.annotations?.readOnlyHint !== true) {
    const domainToolsets: Array<string> = data.getDomainToolsets
      ? data.getDomainToolsets(targetTool)
      : [];
    const reconnectHint: string =
      domainToolsets.length > 0
        ? `Reconnect with ?toolsets=core,${domainToolsets[0]} or ?toolsets=all to call '${targetName}' directly.`
        : `Reconnect with ?toolsets=all to call '${targetName}' directly.`;

    return {
      ok: false,
      error: `Tool '${targetName}' modifies data and cannot be invoked through '${CALL_READ_TOOL_NAME}', which is strictly read-only.`,
      suggestion: `Do not retry write tools through '${CALL_READ_TOOL_NAME}'. ${reconnectHint}`,
    };
  }

  if (targetTool.annotations?.openWorldHint === true) {
    return {
      ok: false,
      error: `Tool '${targetName}' reaches outside the project and cannot be invoked through '${CALL_READ_TOOL_NAME}'.`,
      suggestion: `Call '${targetName}' directly instead of through '${CALL_READ_TOOL_NAME}'.`,
    };
  }

  return {
    ok: true,
    targetName,
    targetArgs,
  };
}
