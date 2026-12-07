/**
 * Tool Handler
 * Handles MCP tool execution and response formatting
 */

import {
  CallToolRequestSchema,
  CallToolRequest,
  ErrorCode,
  ListToolsRequestSchema,
  McpError,
} from "@modelcontextprotocol/sdk/types.js";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import {
  McpToolInfo,
  OneUptimeToolCallArgs,
  JSONSchema,
  ToolAnnotations,
} from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import OneUptimeApiService, {
  OneUptimeApiError,
} from "../Services/OneUptimeApiService";
import { LIST_DEFAULT_LIMIT } from "../Config/ServerConfig";
import {
  CALL_READ_TOOL_NAME,
  ResolveReadToolCallResult,
  resolveReadToolCall,
} from "../Tools/CallReadTool";
import ClosedLoopTools, {
  generateClosedLoopTools,
  isClosedLoopTool,
  isReadOnlyClosedLoopTool,
} from "../Tools/ClosedLoopTools";
import { isDocsTool, handleDocsTool } from "../Tools/DocsTools";
import {
  DESCRIBE_RESOURCE_TOOL_NAME,
  isHelperTool,
  handleHelperTool,
} from "../Tools/HelperTools";
import { getFilterProblem } from "../Tools/FilterCheck";
import {
  isPublicStatusPageTool,
  handlePublicStatusPageTool,
} from "../Tools/PublicStatusPageTools";
import SreIntelligenceTools, {
  isSreIntelligenceTool,
} from "../Tools/SreIntelligenceTools";
import {
  generateWorkflowTools,
  isReadOnlyWorkflowTool,
  isWorkflowTool,
  handleWorkflowTool,
} from "../Tools/WorkflowTools";
import {
  applyWritePolicy,
  getServerWritePolicy,
  getWritePolicyRefusal,
  WritePolicy,
} from "../Tools/ToolGenerator";
import { sanitizeToolName } from "../Tools/SchemaConverter";
import { getListedToolAnnotations } from "../Tools/ToolAnnotations";
import { getToolsetsForTool, McpToolsetName } from "../Tools/Toolsets";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import McpCredentialUtil, {
  McpCredential,
  McpCredentialInput,
} from "../Types/McpCredential";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  ASKS_IN_EVERY_MODE_REFUSAL_PREFIX,
  ASKS_IN_EVERY_MODE_SUGGESTION,
} from "Common/Types/AI/AIDataSecurityActions";
import FieldsLeftOut from "Common/Types/API/FieldsLeftOut";
import Headers from "Common/Types/API/Headers";
import logger from "Common/Server/Utils/Logger";
import Telemetry, { Span, SpanStatusCode } from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import {
  DeleteChoice,
  DeleteChoiceError,
  DeleteChoiceWay,
  getDeleteChoiceWays,
  isRefusedForDeleteChoices,
  readDeleteChoices,
} from "Common/Utils/DeveloperDocs/DeleteChoices";

/*
 * Result shape for MCP tools/call responses. The index signature keeps the
 * type assignable to the SDK's ServerResult union.
 */
export interface ToolCallResult {
  [key: string]: unknown;
  content: Array<{ type: string; text: string }>;
  structuredContent?: JSONObject;
  isError?: boolean;
}

// Tool shape for MCP tools/list responses
interface ListedTool {
  name: string;
  description: string;
  inputSchema: JSONSchema;
  title?: string;
  annotations?: ToolAnnotations;
}

/**
 * Register tool handlers on the MCP server.
 *
 * `credential` is what the request that created this (stateless) server
 * instance arrived with: an API key (a bare string, as it has always been) or
 * the credential of a client that signed in with OAuth. The call-tool handler
 * closes over it so each request uses its own — avoiding the race condition
 * that a process-global "current API key" would create under concurrent
 * requests.
 */
export function registerToolHandlers(
  mcpServer: McpServer,
  tools: McpToolInfo[],
  credential: McpCredentialInput,
  listedTools?: McpToolInfo[] | undefined,
  allServerTools?: McpToolInfo[] | undefined,
): void {
  const toolsForListing: McpToolInfo[] = listedTools ?? tools;
  const fullCatalog: McpToolInfo[] = allServerTools ?? tools;

  // Register list tools handler
  mcpServer.server.setRequestHandler(ListToolsRequestSchema, async () => {
    return handleListTools(toolsForListing);
  });

  // Register call tool handler
  mcpServer.server.setRequestHandler(
    CallToolRequestSchema,
    async (request: CallToolRequest) => {
      return handleCallTool(
        request,
        tools,
        McpCredentialUtil.from(credential),
        fullCatalog,
      );
    },
  );

  logger.debug(
    `Registered handlers for ${tools.length} callable tools (${toolsForListing.length} listed)`,
  );
}

/**
 * Handle list tools request
 */
function handleListTools(tools: McpToolInfo[]): {
  tools: ListedTool[];
} {
  const mcpTools: ListedTool[] = tools.map((tool: McpToolInfo): ListedTool => {
    // Its hints, and its title again, for the Claude Connectors Directory.
    const annotations: ToolAnnotations | undefined =
      getListedToolAnnotations(tool);

    return {
      name: tool.name,
      description: tool.description,
      inputSchema: tool.inputSchema,
      ...(tool.title ? { title: tool.title } : {}),
      ...(annotations ? { annotations } : {}),
    };
  });

  logger.debug(`Listing ${mcpTools.length} available tools`);
  return { tools: mcpTools };
}

/**
 * Wrap a response envelope as an MCP tool result: compact JSON text for
 * every client plus structuredContent for clients that consume it.
 */
function toToolResult(envelope: JSONObject): ToolCallResult {
  return {
    content: [
      {
        type: "text",
        text: JSON.stringify(envelope),
      },
    ],
    structuredContent: envelope,
  };
}

/**
 * Wrap raw JSON text (from helper/public tools) as an MCP tool result.
 */
function textToToolResult(responseText: string): ToolCallResult {
  let structured: JSONObject | undefined = undefined;
  try {
    const parsed: unknown = JSON.parse(responseText);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      structured = parsed as JSONObject;
    }
  } catch {
    // Not JSON — return text only
  }

  return {
    content: [
      {
        type: "text",
        text: responseText,
      },
    ],
    ...(structured ? { structuredContent: structured } : {}),
  };
}

/**
 * Build an isError tool result so the calling agent sees the failure text
 * and can self-correct (per MCP spec, execution errors should be in-band
 * results, not JSON-RPC protocol errors).
 */
function buildErrorResult(
  toolName: string,
  error: unknown,
  credential?: McpCredential | undefined,
  // What to try next, when the default for this kind of error would mislead.
  suggestion?: string | undefined,
): ToolCallResult {
  const payload: JSONObject = {
    success: false,
    tool: toolName,
    error: error instanceof Error ? error.message : String(error),
  };

  if (error instanceof OneUptimeApiError) {
    payload["statusCode"] = error.statusCode;
    if (error.details !== undefined && error.details !== null) {
      payload["details"] = error.details as JSONValue;
    }
    payload["suggestion"] =
      suggestion ||
      getSuggestionForStatusCode(
        error.statusCode,
        McpCredentialUtil.isOAuth(credential),
      );
  } else {
    payload["suggestion"] =
      suggestion ||
      "Check the tool's input schema for required parameters. Use 'oneuptime_help' for guidance.";
  }

  const result: ToolCallResult = {
    content: [
      {
        type: "text",
        text: JSON.stringify(payload),
      },
    ],
    structuredContent: payload,
    isError: true,
  };
  return result;
}

/*
 * What to try next when a delete was refused for what it says besides the
 * record (Common/Utils/DeveloperDocs/DeleteChoices.ts, #9949): a choice the
 * call gave that the server would refuse (a DeleteChoiceError, before any
 * request), or none where OneUptime needs one - the API's refusal names what
 * depends on the record, and the choice as the API takes it
 * (miscDataProps.workflowsRunAs), which no tool input is called. Says how in
 * the tool's own inputs, and to ask the user: the choice changes what
 * depends on the record, so an agent never picks it alone. Undefined for
 * any other error, which the default suggestion covers.
 */
export function getDeleteChoicesSuggestion(data: {
  tool: McpToolInfo | undefined;
  args: Record<string, unknown>;
  error: unknown;
}): string | undefined {
  const tool: McpToolInfo | undefined = data.tool;

  if (
    !tool ||
    tool.operation !== OneUptimeOperation.Delete ||
    getDeleteChoiceWays(tool.tableName).length === 0
  ) {
    return undefined;
  }

  if (data.error instanceof DeleteChoiceError) {
    return `Nothing was deleted. Fix what the error names and call ${tool.name} again, with what the user chose: ask them if they have not said.`;
  }

  if (
    !(data.error instanceof OneUptimeApiError) ||
    !isRefusedForDeleteChoices({
      tableName: tool.tableName,
      refusal: data.error.message,
      sent: sentDeleteChoices(tool.tableName, data.args),
    })
  ) {
    return undefined;
  }

  const ways: Array<string> = getDeleteChoiceWays(tool.tableName).map(
    (way: DeleteChoiceWay): string => {
      const withIt: Array<string> = way.with.map(
        (companion: DeleteChoice): string => {
          return companion.relatedTableName
            ? `${companion.key} set to an ID`
            : companion.key;
        },
      );

      return `${way.key} set to "${way.value}"${withIt.length > 0 ? ` and ${withIt.join(" and ")}` : ""}`;
    },
  );

  return `Nothing was deleted: the error names what depends on it. Ask the user which they want, then call ${tool.name} again with ${ways.join(", or with ")}. Do not choose for them.`;
}

/*
 * What to try next when a change was refused because OneUptime asks a
 * person before it in every mode: a Data Security action the API refused
 * (#10378), or a record's write this server refused before sending it,
 * since it makes the same change (Tools/AlwaysAskWrites, #11177). Not
 * again, and not another way - the person makes it in OneUptime, on the
 * page the refusal names. Undefined for every other error.
 *
 * The API's refusal reaches here inside the words every failed request is
 * wrapped in - "API request failed: 403 - " and then the API's message
 * (OneUptimeApiService) - so the refusal is read after them, never only at
 * the very start, where it never is for an action the API refused.
 */
const API_FAILURE_WRAPPER: RegExp = /^API request failed: \d+ - /;

export function getAsksAPersonSuggestion(error: unknown): string | undefined {
  const message: string = error instanceof Error ? error.message : "";

  return message
    .replace(API_FAILURE_WRAPPER, "")
    .startsWith(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)
    ? ASKS_IN_EVERY_MODE_SUGGESTION
    : undefined;
}

// What a delete's inputs said besides the record: {} when nothing, or what could not be read.
function sentDeleteChoices(
  tableName: string,
  args: Record<string, unknown>,
): JSONObject {
  try {
    return readDeleteChoices({
      tableName,
      given: args,
      deletedId: typeof args["id"] === "string" ? args["id"] : undefined,
      nameOf: (key: string): string => {
        return key;
      },
    });
  } catch {
    return {};
  }
}

/*
 * What to try next, worded for the credential in use. An agent that signed in
 * with OAuth has no key to fix: it acts as a person, so a refusal is about
 * that person's permissions in the project.
 */
function getSuggestionForStatusCode(
  statusCode: number,
  isOAuth: boolean,
): string {
  switch (statusCode) {
    case 400:
      return "The request was invalid. Check required parameters and value formats against the tool's input schema; the details field usually names the offending field. oneuptime_describe_resource lists a resource's fields and how to filter on them.";
    case 401:
      return isOAuth
        ? "The sign-in was not accepted for this request. The user may have left the project or been blocked; ask them to connect this MCP client again."
        : "The API key was rejected. Verify the key is correct and not expired (sent via the x-api-key header).";
    /*
     * The project's billing does not allow what was asked, and the error says
     * why: a plan the project is not on - for an API key, possibly the key
     * itself, as below the plan that sells API keys every request made with
     * one is refused (Common/Types/Billing/PlanCutoffCredentials) - an unpaid
     * subscription, or a balance to add. Retrying cannot help.
     */
    case 402:
      return "The project's billing does not allow this, and the error says why: a plan the project is not on, an unpaid subscription, or a balance to add. Do not retry: ask a Project Owner to resolve it in Project Settings > Billing and Invoices > Billing.";
    case 403:
      return isOAuth
        ? "The signed-in user lacks permission for this operation in this project. Ask a Project Admin to grant their team the relevant permission."
        : "The API key lacks permission for this operation. Ask a Project Admin to grant the relevant permission to the key.";
    case 404:
      return "The resource was not found. Use the corresponding list tool to find valid IDs.";
    case 429:
      return "Rate limited. Wait a moment and retry.";
    default:
      return "Use 'oneuptime_help' for guidance on available tools and workflows.";
  }
}

function levenshteinDistance(a: string, b: string): number {
  const m: number = a.length;
  const n: number = b.length;

  if (m === 0) {
    return n;
  }
  if (n === 0) {
    return m;
  }

  let prev: Array<number> = Array.from(
    { length: n + 1 },
    (_v: unknown, i: number): number => {
      return i;
    },
  );
  let curr: Array<number> = new Array<number>(n + 1).fill(0);

  for (let i: number = 1; i <= m; i++) {
    curr[0] = i;
    const ca: string = a.charAt(i - 1);

    for (let j: number = 1; j <= n; j++) {
      const cost: number = ca === b.charAt(j - 1) ? 0 : 1;
      curr[j] = Math.min(
        (prev[j] as number) + 1,
        (curr[j - 1] as number) + 1,
        (prev[j - 1] as number) + cost,
      );
    }

    const tmp: Array<number> = prev;
    prev = curr;
    curr = tmp;
  }

  return prev[n] as number;
}

/**
 * Compute up to `maxResults` closest fuzzy-matched tool names for an unknown
 * tool request using edit distance plus underscore-token overlap.
 */
export function findClosestToolNames(
  query: string,
  candidates: ReadonlyArray<string>,
  maxResults: number = 5,
): string[] {
  const needle: string = query.trim().toLowerCase();
  if (!needle || candidates.length === 0) {
    return [];
  }

  const needleTokens: Set<string> = new Set(
    needle.split(/[^a-z0-9]+/).filter((tok: string): boolean => {
      return tok.length > 0;
    }),
  );

  const scored: Array<{ name: string; score: number }> = [];

  for (const candidate of candidates) {
    const lower: string = candidate.toLowerCase();
    const maxLen: number = Math.max(needle.length, lower.length);
    const editSim: number = 1 - levenshteinDistance(needle, lower) / maxLen;

    const candTokens: Array<string> = lower
      .split(/[^a-z0-9]+/)
      .filter((tok: string): boolean => {
        return tok.length > 0;
      });
    let matchedTokens: number = 0;
    for (const tok of candTokens) {
      if (needleTokens.has(tok)) {
        matchedTokens++;
      } else {
        for (const nt of needleTokens) {
          if (
            nt.length >= 3 &&
            (tok.startsWith(nt) ||
              nt.startsWith(tok) ||
              levenshteinDistance(nt, tok) <= 1)
          ) {
            matchedTokens += 0.7;
            break;
          }
        }
      }
    }

    const tokenUnion: number = Math.max(
      1,
      new Set([...needleTokens, ...candTokens]).size,
    );
    const tokenSim: number = matchedTokens / tokenUnion;

    const containsBonus: number =
      lower.includes(needle) || needle.includes(lower) ? 0.2 : 0;

    const score: number = editSim * 0.55 + tokenSim * 0.45 + containsBonus;

    if (score >= 0.45) {
      scored.push({ name: candidate, score });
    }
  }

  scored.sort(
    (
      a: { name: string; score: number },
      b: { name: string; score: number },
    ): number => {
      if (b.score !== a.score) {
        return b.score - a.score;
      }
      return a.name.localeCompare(b.name);
    },
  );

  return scored
    .slice(0, maxResults)
    .map((entry: { name: string; score: number }): string => {
      return entry.name;
    });
}

function isCrudToolDisabledByWritePolicy(
  name: string,
  catalog: McpToolInfo[],
  policy: WritePolicy,
): boolean {
  if (!policy.readOnly && policy.allowDestructive) {
    return false;
  }

  const isDeleteName: boolean = name.startsWith("delete_");
  const isCreateOrUpdateName: boolean =
    name.startsWith("create_") || name.startsWith("update_");

  if (!isDeleteName && !isCreateOrUpdateName) {
    return false;
  }

  if (isCreateOrUpdateName && !policy.readOnly) {
    return false;
  }

  const targetSuffix: string = name.slice(name.indexOf("_") + 1);
  if (!targetSuffix) {
    return false;
  }

  return catalog.some((candidate: McpToolInfo): boolean => {
    if (!candidate.apiPath) {
      return false;
    }
    const singular: string = sanitizeToolName(
      candidate.apiSingularName || candidate.singularName,
    );
    return singular === targetSuffix;
  });
}

function resolveUnavailableTool(data: {
  name: string;
  tools: McpToolInfo[];
  fullCatalog: McpToolInfo[];
  credential: McpCredential;
}): ToolCallResult {
  const { name, tools, fullCatalog, credential } = data;
  const policy: WritePolicy = getServerWritePolicy();

  // 1. Check whether the tool exists as a workflow or closed-loop tool disabled by server write policy
  const wfTool: McpToolInfo | undefined = [
    ...generateWorkflowTools(),
    ...generateClosedLoopTools(),
  ].find((candidate: McpToolInfo): boolean => {
    return candidate.name === name;
  });
  if (wfTool && applyWritePolicy([wfTool], policy).length === 0) {
    return buildErrorResult(
      name,
      new Error(getWritePolicyRefusal(policy)),
      credential,
      "Do not retry this tool: it is turned off on this server. The tools it lists still work.",
    );
  }

  // 2. Check whether a generated CRUD write/delete tool was disabled by write policy
  if (isCrudToolDisabledByWritePolicy(name, fullCatalog, policy)) {
    return buildErrorResult(
      name,
      new Error(getWritePolicyRefusal(policy)),
      credential,
      "Do not retry this tool: it is turned off on this server. The tools it lists still work.",
    );
  }

  // 3. Check whether the tool exists in another toolset not enabled for this request
  const otherToolsetTool: McpToolInfo | undefined =
    fullCatalog.find((candidate: McpToolInfo): boolean => {
      return candidate.name === name;
    }) || wfTool;

  if (otherToolsetTool) {
    const toolsets: McpToolsetName[] = getToolsetsForTool(otherToolsetTool);
    if (toolsets.length > 0) {
      const primary: McpToolsetName = toolsets[0]!;
      const extraHint: string =
        toolsets.length > 1
          ? ` (available in: ${toolsets.join(", ")}, or use ?toolsets=all)`
          : " (or use ?toolsets=all)";
      throw new McpError(
        ErrorCode.MethodNotFound,
        `Tool '${name}' is not enabled in the requested toolsets. Connect with ?toolsets=${primary}${extraHint} to enable it.`,
      );
    }

    throw new McpError(
      ErrorCode.MethodNotFound,
      `Tool '${name}' is not enabled in the requested toolsets. Connect with ?toolsets=all to enable every tool.`,
    );
  }

  // 4. Truly unknown tool: suggest closest available tools
  const availableNames: Array<string> = tools.map((t: McpToolInfo): string => {
    return t.name;
  });
  const suggestions: Array<string> = findClosestToolNames(
    name,
    availableNames,
    5,
  );
  const didYouMean: string =
    suggestions.length > 0 ? ` Did you mean: ${suggestions.join(", ")}?` : "";

  throw new McpError(
    ErrorCode.MethodNotFound,
    `Unknown tool: ${name}.${didYouMean} Use 'oneuptime_list_resources' or 'oneuptime_help' to see available tools.`,
  );
}

/**
 * Handle tool call request
 */
async function handleCallTool(
  request: CallToolRequest,
  tools: McpToolInfo[],
  credential: McpCredential,
  fullCatalog: McpToolInfo[] = tools,
): Promise<ToolCallResult> {
  const { name } = request.params;
  const startNs: bigint = process.hrtime.bigint();
  const isKnownTool: boolean =
    isHelperTool(name) ||
    isPublicStatusPageTool(name) ||
    isDocsTool(name) ||
    isWorkflowTool(name) ||
    isSreIntelligenceTool(name) ||
    isClosedLoopTool(name) ||
    tools.some((t: McpToolInfo): boolean => {
      return t.name === name;
    });
  const metricToolName: string = isKnownTool ? name : "unknown";

  const recordToolMetric: (outcome: "success" | "error" | "refused") => void = (
    outcome: "success" | "error" | "refused",
  ): void => {
    try {
      if (
        typeof Telemetry.isMetricsEnabled !== "function" ||
        !Telemetry.isMetricsEnabled()
      ) {
        return;
      }
      const attrs: Record<string, string> = {
        "mcp.tool.name": metricToolName,
        outcome,
      };
      if (typeof AppMetrics.getMcpToolCallCounter === "function") {
        AppMetrics.getMcpToolCallCounter().add(1, attrs);
      }
      if (typeof AppMetrics.getMcpToolCallDuration === "function") {
        AppMetrics.getMcpToolCallDuration().record(
          Number(process.hrtime.bigint() - startNs) / 1e6,
          attrs,
        );
      }
    } catch {
      // Metrics must never disrupt MCP tool execution.
    }
  };

  return Telemetry.startActiveSpan<Promise<ToolCallResult>>({
    name: `mcp.tool ${metricToolName}`,
    options: {
      attributes: {
        "mcp.tool.name": metricToolName,
      },
    },
    fn: async (span: Span): Promise<ToolCallResult> => {
      try {
        const result: ToolCallResult = await executeCallTool(
          request,
          tools,
          credential,
          fullCatalog,
        );
        const outcome: "success" | "refused" = result.isError
          ? "refused"
          : "success";
        recordToolMetric(outcome);
        span.setAttribute("mcp.tool.outcome", outcome);
        span.setStatus({ code: SpanStatusCode.OK });
        return result;
      } catch (err) {
        recordToolMetric("error");
        span.setAttribute("mcp.tool.outcome", "error");
        Telemetry.recordExceptionOnSpan({ span, exception: err });
        throw err;
      } finally {
        Telemetry.endSpan(span);
      }
    },
  });
}

async function executeCallTool(
  request: CallToolRequest,
  tools: McpToolInfo[],
  credential: McpCredential,
  fullCatalog: McpToolInfo[] = tools,
): Promise<ToolCallResult> {
  const { name } = request.params;
  // `arguments` is optional in the MCP CallToolRequest — normalize once here.
  const args: Record<string, unknown> = (request.params.arguments ||
    {}) as Record<string, unknown>;

  try {
    /*
     * A client that signed in read-only calling a tool that changes things.
     * The HTTP layer refuses this with a 403 challenge before the SDK runs
     * (OAuth/RequestGate), which is what lets the client ask its user for
     * more access; this is the same rule held a second time, so that no path
     * to a tool handler - whatever it is - skips it.
     */
    if (
      RequestGate.getToolAccess(name, tools) === McpToolAccess.Write &&
      !McpCredentialUtil.canWrite(credential)
    ) {
      return buildErrorResult(
        name,
        new Error(
          "This connection was authorized as read-only, and this tool makes changes. The user must authorize read and write access to use it.",
        ),
        credential,
        // Nothing is wrong with the arguments, so the default would mislead.
        "Do not retry this tool. Ask the user to connect this MCP client again and choose read and write access. The get, list and count tools still work.",
      );
    }

    // Check if this is a helper tool (doesn't require API key)
    if (isHelperTool(name)) {
      logger.debug(`Executing helper tool: ${name}`);
      const responseText: string = handleHelperTool(
        name,
        args,
        tools.filter((t: McpToolInfo) => {
          return (
            !isHelperTool(t.name) &&
            !isPublicStatusPageTool(t.name) &&
            !isDocsTool(t.name) &&
            !isWorkflowTool(t.name) &&
            !isSreIntelligenceTool(t.name) &&
            !isClosedLoopTool(t.name)
          );
        }),
        tools.filter((t: McpToolInfo) => {
          return (
            (isWorkflowTool(t.name) &&
              isReadOnlyWorkflowTool(t.name) &&
              t.name !== CALL_READ_TOOL_NAME) ||
            isSreIntelligenceTool(t.name) ||
            (isClosedLoopTool(t.name) && isReadOnlyClosedLoopTool(t.name))
          );
        }),
      );
      return textToToolResult(responseText);
    }

    // Check if this is a public status page tool (doesn't require API key)
    if (isPublicStatusPageTool(name)) {
      logger.debug(`Executing public status page tool: ${name}`);
      const responseText: string = await handlePublicStatusPageTool(name, args);
      return textToToolResult(responseText);
    }

    // Check if this is a built-in docs search/read tool (doesn't require API key)
    if (isDocsTool(name)) {
      logger.debug(`Executing docs tool: ${name}`);
      const responseText: string = await handleDocsTool(name, args);
      return textToToolResult(responseText);
    }

    // Workflow tools (acknowledge/resolve/notes/whoami/setup/data-security) require an API key or a sign-in
    if (isWorkflowTool(name)) {
      /*
       * A workflow tool is found by its name in every definition there is,
       * so one the server's write policy took off the list (MCP_READ_ONLY,
       * MCP_ALLOW_DESTRUCTIVE) — or one excluded by an explicit `?toolsets=`
       * filter — must not run when a client calls it by name.
       */
      if (
        !tools.some((offered: McpToolInfo): boolean => {
          return offered.name === name;
        })
      ) {
        return resolveUnavailableTool({
          name,
          tools,
          fullCatalog,
          credential,
        });
      }

      logger.debug(`Executing workflow tool: ${name}`);
      if (!McpCredentialUtil.isPresent(credential)) {
        return buildErrorResult(
          name,
          new Error(
            "API key is required. Please provide the x-api-key header in your MCP server configuration.",
          ),
        );
      }

      if (name === CALL_READ_TOOL_NAME) {
        const resolved: ResolveReadToolCallResult = resolveReadToolCall({
          args,
          callableTools: tools,
          getToolAccess: (toolName: string, catalog: McpToolInfo[]) => {
            return RequestGate.getToolAccess(toolName, catalog);
          },
          isPublicTool: (toolName: string): boolean => {
            return (
              isHelperTool(toolName) ||
              isDocsTool(toolName) ||
              isPublicStatusPageTool(toolName)
            );
          },
          isMutatingWorkflowTool: (toolName: string): boolean => {
            return (
              (isWorkflowTool(toolName) && !isReadOnlyWorkflowTool(toolName)) ||
              (isClosedLoopTool(toolName) &&
                !isReadOnlyClosedLoopTool(toolName))
            );
          },
          getDomainToolsets: (candidate: McpToolInfo): Array<string> => {
            return getToolsetsForTool(candidate).filter(
              (toolsetName: McpToolsetName): boolean => {
                return toolsetName !== "core" && toolsetName !== "all";
              },
            );
          },
        });

        if (!resolved.ok) {
          return buildErrorResult(
            CALL_READ_TOOL_NAME,
            new Error(resolved.error),
            credential,
            resolved.suggestion,
          );
        }

        return executeCallTool(
          {
            ...request,
            params: {
              ...request.params,
              name: resolved.targetName,
              arguments: resolved.targetArgs,
            },
          },
          tools,
          credential,
          fullCatalog,
        );
      }

      const envelope: JSONObject = await handleWorkflowTool(
        name,
        args,
        credential,
      );
      return toToolResult(envelope);
    }

    // Curated read-only SRE & Analytics intelligence tools backed by AIToolbox
    if (isSreIntelligenceTool(name)) {
      if (
        !tools.some((offered: McpToolInfo): boolean => {
          return offered.name === name;
        })
      ) {
        return resolveUnavailableTool({
          name,
          tools,
          fullCatalog,
          credential,
        });
      }

      logger.debug(`Executing SRE intelligence tool: ${name}`);
      if (!McpCredentialUtil.isPresent(credential)) {
        return buildErrorResult(
          name,
          new Error(
            "API key is required. Please provide the x-api-key header in your MCP server configuration.",
          ),
        );
      }

      const envelope: JSONObject = await SreIntelligenceTools.executeTool(
        name,
        args,
        credential,
      );
      return toToolResult(envelope);
    }

    // Curated Closed-Loop AI SRE & Automation tools
    if (isClosedLoopTool(name)) {
      if (
        !tools.some((offered: McpToolInfo): boolean => {
          return offered.name === name;
        })
      ) {
        return resolveUnavailableTool({
          name,
          tools,
          fullCatalog,
          credential,
        });
      }

      logger.debug(`Executing closed-loop MCP tool: ${name}`);
      if (!McpCredentialUtil.isPresent(credential)) {
        return buildErrorResult(
          name,
          new Error(
            "API key is required. Please provide the x-api-key header in your MCP server configuration.",
          ),
        );
      }

      const envelope: JSONObject = await ClosedLoopTools.executeTool(
        name,
        args,
        credential,
      );
      return toToolResult(envelope);
    }

    // Find the tool by name
    const tool: McpToolInfo | undefined = tools.find((t: McpToolInfo) => {
      return t.name === name;
    });

    if (!tool) {
      return resolveUnavailableTool({
        name,
        tools,
        fullCatalog,
        credential,
      });
    }

    logger.debug(`Executing tool: ${name} for model: ${tool.modelName}`);

    // Validate a credential is available for this request
    if (!McpCredentialUtil.isPresent(credential)) {
      return buildErrorResult(
        name,
        new Error(
          "API key is required. Please provide the x-api-key header in your MCP server configuration. Use 'oneuptime_help' to learn more.",
        ),
      );
    }

    // A filter the API would not read as one never reaches it (Tools/FilterCheck).
    if (
      tool.operation === OneUptimeOperation.List ||
      tool.operation === OneUptimeOperation.Count
    ) {
      const filterProblem: string | null = getFilterProblem(
        tool,
        args["query"],
      );

      if (filterProblem) {
        return buildErrorResult(
          name,
          new Error(filterProblem),
          credential,
          `Write the filter again and retry. ${DESCRIBE_RESOURCE_TOOL_NAME} lists each field's operators and how each is written.`,
        );
      }
    }

    // What a create left out because only OneUptime writes it (#10136).
    let fieldsLeftOut: Array<string> = [];

    // Execute the OneUptime operation with this request's credential
    const result: unknown = await OneUptimeApiService.executeOperation(
      tool.tableName,
      tool.operation,
      tool.modelType,
      tool.apiPath || "",
      args as OneUptimeToolCallArgs,
      credential,
      (headers: Headers): void => {
        fieldsLeftOut = FieldsLeftOut.fromHeaders(headers);
      },
      tool.name,
    );

    // Format the response
    const envelope: JSONObject = formatToolResponse(
      tool,
      result,
      args as OneUptimeToolCallArgs,
      fieldsLeftOut,
    );

    return toToolResult(envelope);
  } catch (error) {
    logger.error(`Error executing tool ${name}: ${error}`);

    // Protocol errors (unknown tool) stay protocol errors
    if (error instanceof McpError) {
      throw error;
    }

    // Execution errors are returned in-band so the agent can self-correct
    return buildErrorResult(
      name,
      error,
      credential,
      /*
       * A Data Security action that asks a person in every mode, refused
       * here (#10378): never retried, and the person sent to OneUptime.
       * A delete refused for what it says besides the record says how in
       * its inputs.
       */
      getAsksAPersonSuggestion(error) ||
        getDeleteChoicesSuggestion({
          tool: tools.find((each: McpToolInfo): boolean => {
            return each.name === name;
          }),
          args,
          error,
        }),
    );
  }
}

/**
 * Format tool response based on operation type
 */
export function formatToolResponse(
  tool: McpToolInfo,
  result: unknown,
  args: OneUptimeToolCallArgs,
  // What a create left out because only OneUptime writes it (#10136).
  fieldsLeftOut: Array<string> = [],
): JSONObject {
  const operation: OneUptimeOperation = tool.operation;
  const modelName: string = tool.singularName;
  const pluralName: string = tool.pluralName;

  switch (operation) {
    case OneUptimeOperation.Create:
      return formatCreateResponse(modelName, result, fieldsLeftOut);

    case OneUptimeOperation.Read:
      return formatReadResponse(tool, result, args.id);

    case OneUptimeOperation.List:
      return formatListResponse(modelName, pluralName, result, args);

    case OneUptimeOperation.Update:
      return formatUpdateResponse(tool, args.id);

    case OneUptimeOperation.Delete:
      return formatDeleteResponse(modelName, args.id);

    case OneUptimeOperation.Count:
      return formatCountResponse(pluralName, result);

    default:
      return {
        success: true,
        operation: operation,
        data: result as JSONValue,
      } as JSONObject;
  }
}

/*
 * A create that left out a field only OneUptime writes - as a copy of a
 * record read before carries one - says so (#10136): the fields, and a note
 * in its message, so an agent that copied a record knows the new one has
 * OneUptime's values of them. A create that left nothing out answers as it
 * always did.
 */
function formatCreateResponse(
  modelName: string,
  result: unknown,
  fieldsLeftOut: Array<string> = [],
): JSONObject {
  const note: string | null = FieldsLeftOut.getNote(fieldsLeftOut);

  return {
    success: true,
    operation: "create",
    resourceType: modelName,
    message: note
      ? `Successfully created ${modelName}. ${note}`
      : `Successfully created ${modelName}`,
    ...(note ? { fieldsLeftOut: fieldsLeftOut } : {}),
    data: result as JSONValue,
  } as JSONObject;
}

function formatReadResponse(
  tool: McpToolInfo,
  result: unknown,
  id: string | undefined,
): JSONObject {
  const modelName: string = tool.singularName;

  if (result) {
    return {
      success: true,
      operation: "read",
      resourceType: modelName,
      resourceId: id ?? null,
      data: result as JSONValue,
    } as JSONObject;
  }

  return {
    success: false,
    operation: "read",
    resourceType: modelName,
    resourceId: id ?? null,
    error: `${modelName} not found with ID: ${id}`,
    suggestion: `Use list_${sanitizeToolName(tool.apiPluralName || tool.pluralName)} to find valid IDs`,
  } as JSONObject;
}

function formatListResponse(
  modelName: string,
  pluralName: string,
  result: unknown,
  args: OneUptimeToolCallArgs,
): JSONObject {
  /*
   * BaseAPI get-list returns { data: [...], count: <total matching rows>,
   * skip, limit } — but the echoed skip/limit reflect the query string only,
   * so pagination math must use our own request args plus the total count.
   */
  const resultObject: { data?: Array<unknown>; count?: number } | null =
    result && typeof result === "object"
      ? (result as { data?: Array<unknown>; count?: number })
      : null;

  const items: Array<unknown> = Array.isArray(result)
    ? result
    : resultObject?.data || [];

  const skipUsed: number = typeof args.skip === "number" ? args.skip : 0;
  const limitUsed: number =
    typeof args.limit === "number" ? args.limit : LIST_DEFAULT_LIMIT;

  const totalCount: number | undefined =
    typeof resultObject?.count === "number" ? resultObject.count : undefined;

  const hasMore: boolean =
    totalCount !== undefined
      ? skipUsed + items.length < totalCount
      : items.length >= limitUsed;

  const response: JSONObject = {
    success: true,
    operation: "list",
    resourceType: pluralName,
    returnedCount: items.length,
    totalCount: totalCount ?? null,
    skip: skipUsed,
    limit: limitUsed,
    hasMore,
    message:
      items.length === 0
        ? `No ${pluralName} found matching the criteria`
        : `Returning ${items.length} of ${totalCount ?? "unknown"} matching ${
            items.length === 1 ? modelName : pluralName
          }`,
    data: items as JSONValue,
  } as JSONObject;

  if (hasMore) {
    response["note"] =
      `More results available. Repeat the call with skip=${skipUsed + items.length} to get the next page.`;
  }

  return response;
}

function formatUpdateResponse(
  tool: McpToolInfo,
  id: string | undefined,
): JSONObject {
  // The OneUptime API returns an empty body on update — don't fabricate data.
  return {
    success: true,
    operation: "update",
    resourceType: tool.singularName,
    resourceId: id ?? null,
    message: `Successfully updated ${tool.singularName} (ID: ${id}).`,
    note: `Use get_${sanitizeToolName(tool.apiSingularName || tool.singularName)} with this id to see the updated record.`,
  } as JSONObject;
}

function formatDeleteResponse(
  modelName: string,
  id: string | undefined,
): JSONObject {
  return {
    success: true,
    operation: "delete",
    resourceType: modelName,
    resourceId: id ?? null,
    message: `Successfully deleted ${modelName} (ID: ${id})`,
  } as JSONObject;
}

function formatCountResponse(pluralName: string, result: unknown): JSONObject {
  let totalCount: number = 0;

  if (result !== null && result !== undefined) {
    if (typeof result === "number") {
      totalCount = result;
    } else if (typeof result === "object") {
      const resultObj: Record<string, unknown> = result as Record<
        string,
        unknown
      >;

      // Handle { count: number } format
      if ("count" in resultObj) {
        const countValue: unknown = resultObj["count"];
        if (typeof countValue === "number") {
          totalCount = countValue;
        } else if (typeof countValue === "object" && countValue !== null) {
          // Handle PositiveNumber or other objects with value/toNumber
          const countObj: Record<string, unknown> = countValue as Record<
            string,
            unknown
          >;
          if (typeof countObj["value"] === "number") {
            totalCount = countObj["value"];
          } else if (
            typeof (countObj as { toNumber?: () => number }).toNumber ===
            "function"
          ) {
            totalCount = (countObj as { toNumber: () => number }).toNumber();
          }
        }
      }
      // Handle { data: { count: number } } format
      else if (
        "data" in resultObj &&
        typeof resultObj["data"] === "object" &&
        resultObj["data"] !== null
      ) {
        const dataObj: Record<string, unknown> = resultObj["data"] as Record<
          string,
          unknown
        >;
        if ("count" in dataObj && typeof dataObj["count"] === "number") {
          totalCount = dataObj["count"];
        }
      }
    }
  }

  return {
    success: true,
    operation: "count",
    resourceType: pluralName,
    count: totalCount,
    message: `Total count of ${pluralName}: ${totalCount}`,
  } as JSONObject;
}
