/**
 * Tests for `oneuptime_call_read_tool`: the strictly read-only, project-scoped
 * cross-domain read dispatcher included in the default `core` MCP profile.
 *
 * Verifies:
 * - Cross-domain reads work on default `/mcp` (database get/list/count,
 *   analytics list/count, and read-only workflow tools outside `core`)
 * - FilterCheck runs on delegated queries
 * - Every mutating tool (CRUD create/update/delete and workflow writes) is
 *   refused with zero API calls and an actionable `?toolsets=...` suggestion
 * - Public / open-world tools and recursive calls are refused
 * - Explicit `?toolsets=` scope and `MCP_READ_ONLY` write policy cannot be
 *   bypassed
 * - `oneuptime_list_resources` advertises read-only workflow tools alongside
 *   database/analytics resources and hints at `oneuptime_call_read_tool`
 */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Logger",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
  };
});
jest.mock("../Utils/MCPLogger");

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { registerToolHandlers } from "../Handlers/ToolHandler";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import OneUptimeApiService from "../Services/OneUptimeApiService";
import { CALL_READ_TOOL_NAME } from "../Tools/CallReadTool";
import { applyWritePolicy, generateAllTools } from "../Tools/ToolGenerator";
import {
  CORE_TOOL_NAMES,
  ResolvedRequestTools,
  resolveRequestTools,
} from "../Tools/Toolsets";
import { isReadOnlyWorkflowTool, isWorkflowTool } from "../Tools/WorkflowTools";
import McpCredentialUtil, { McpCredential } from "../Types/McpCredential";
import { McpToolInfo } from "../Types/McpTypes";
import McpOAuthGrant from "Common/Models/DatabaseModels/McpOAuthGrant";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import Email from "Common/Types/Email";
import McpOAuthScope from "Common/Types/Mcp/McpOAuthScope";
import ObjectID from "Common/Types/ObjectID";

const VALID_UUID: string = "550e8400-e29b-41d4-a716-446655440000";

function readOnlyOAuthCredential(): McpCredential {
  const grant: McpOAuthGrant = new McpOAuthGrant();
  const scopes: Array<McpOAuthScope> = [McpOAuthScope.Read];

  grant._id = ObjectID.generate().toString();
  grant.projectId = ObjectID.generate();
  grant.userId = ObjectID.generate();
  grant.clientId = ObjectID.generate().toString();
  grant.name = "Cursor";
  grant.scope = scopes.join(" ");

  return McpCredentialUtil.fromPrincipal({
    grant,
    user: {
      id: grant.userId,
      email: new Email("engineer@example.com"),
      name: "An Engineer",
      isMasterAdmin: false,
    },
    scopes,
  });
}

function parseResult(result: unknown): {
  isError: boolean;
  payload: Record<string, unknown>;
} {
  const obj: { content?: unknown; isError?: unknown } =
    (result as { content?: unknown; isError?: unknown } | undefined) || {};
  const content: Array<{ type: string; text: string }> =
    (obj.content as Array<{ type: string; text: string }>) || [];
  const text: string = content[0]?.text || "{}";
  return {
    isError: Boolean(obj.isError),
    payload: JSON.parse(text) as Record<string, unknown>,
  };
}

describe("oneuptime_call_read_tool", () => {
  const allTools: McpToolInfo[] = generateAllTools();

  let executeOperationSpy: jest.Spied<
    typeof OneUptimeApiService.executeOperation
  >;
  let apiCallSpy: jest.Spied<
    typeof OneUptimeApiService.makeAuthenticatedApiCall
  >;
  let mcpServer: McpServer | undefined;
  let client: Client | undefined;

  async function connectServer(options?: {
    toolsets?: string | undefined;
    credential?: McpCredential | undefined;
    tools?: McpToolInfo[] | undefined;
  }): Promise<Client> {
    const baseTools: McpToolInfo[] = options?.tools ?? allTools;
    const resolved: ResolvedRequestTools = resolveRequestTools(
      baseTools,
      options?.toolsets,
    );

    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    mcpServer = createMCPServerInstance();
    registerToolHandlers(
      mcpServer,
      resolved.callableTools,
      options?.credential ?? McpCredentialUtil.fromApiKey("test-api-key"),
      resolved.listedTools,
    );
    await mcpServer.connect(serverTransport);

    client = new Client({ name: "call-read-tool-test", version: "1.0.0" });
    await client.connect(clientTransport);
    return client;
  }

  beforeEach(() => {
    executeOperationSpy = jest
      .spyOn(OneUptimeApiService, "executeOperation")
      .mockResolvedValue({
        data: [{ _id: VALID_UUID }],
        count: 1,
      } as never);
    apiCallSpy = jest
      .spyOn(OneUptimeApiService, "makeAuthenticatedApiCall")
      .mockResolvedValue({
        table: "orders_daily",
        freshness: "late",
      } as never);
  });

  afterEach(async () => {
    await client?.close();
    await mcpServer?.close();
    client = undefined;
    mcpServer = undefined;
    executeOperationSpy.mockRestore();
    apiCallSpy.mockRestore();
  });

  describe("catalog and security metadata", () => {
    it("is included in core, marked read-only and closed-world, and requires Read access", () => {
      expect(CORE_TOOL_NAMES.has(CALL_READ_TOOL_NAME)).toBe(true);
      expect(isWorkflowTool(CALL_READ_TOOL_NAME)).toBe(true);
      expect(isReadOnlyWorkflowTool(CALL_READ_TOOL_NAME)).toBe(true);
      expect(RequestGate.getToolAccess(CALL_READ_TOOL_NAME, allTools)).toBe(
        McpToolAccess.Read,
      );

      const tool: McpToolInfo | undefined = allTools.find(
        (candidate: McpToolInfo): boolean => {
          return candidate.name === CALL_READ_TOOL_NAME;
        },
      );
      expect(tool).toBeDefined();
      expect(tool?.annotations).toEqual({
        readOnlyHint: true,
        destructiveHint: false,
        openWorldHint: false,
      });
    });

    it("is retained under MCP_READ_ONLY=true and MCP_ALLOW_DESTRUCTIVE=false", () => {
      const readOnlyTools: McpToolInfo[] = applyWritePolicy(allTools, {
        readOnly: true,
        allowDestructive: false,
      });
      expect(
        readOnlyTools.some((tool: McpToolInfo): boolean => {
          return tool.name === CALL_READ_TOOL_NAME;
        }),
      ).toBe(true);
    });
  });

  describe("delegating read-only tools on the default core profile", () => {
    it("executes database list/get/count tools outside core", async () => {
      const mcpClient: Client = await connectServer();

      const listRes: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "list_security_cases",
              arguments: { limit: 5 },
            },
          }),
        );
      expect(listRes.isError).toBe(false);
      expect(listRes.payload["success"]).toBe(true);
      expect(listRes.payload["operation"]).toBe("list");
      expect(executeOperationSpy).toHaveBeenCalledWith(
        "SecurityCase",
        "list",
        expect.anything(),
        expect.any(String),
        { limit: 5 },
        expect.anything(),
        expect.any(Function),
        "list_security_cases",
      );

      executeOperationSpy.mockResolvedValueOnce({
        _id: VALID_UUID,
        name: "DB Failover Runbook",
      } as never);
      const getRes: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "get_runbook",
              arguments: { id: VALID_UUID },
            },
          }),
        );
      expect(getRes.isError).toBe(false);
      expect(getRes.payload["success"]).toBe(true);
      expect(getRes.payload["operation"]).toBe("read");

      executeOperationSpy.mockResolvedValueOnce(7 as never);
      const countRes: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "count_cloud_budgets",
            },
          }),
        );
      expect(countRes.isError).toBe(false);
      expect(countRes.payload["success"]).toBe(true);
      expect(countRes.payload["count"]).toBe(7);
    });

    it("executes analytics telemetry read tools outside core", async () => {
      const mcpClient: Client = await connectServer();

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "list_security_events",
              arguments: { limit: 10 },
            },
          }),
        );
      expect(res.isError).toBe(false);
      expect(res.payload["success"]).toBe(true);
      expect(executeOperationSpy).toHaveBeenCalledWith(
        AnalyticsTableName.SecurityEvent,
        "list",
        expect.anything(),
        expect.any(String),
        { limit: 10 },
        expect.anything(),
        expect.any(Function),
        "list_security_events",
      );
    });

    it("executes specialized read-only workflow tools outside core", async () => {
      const mcpClient: Client = await connectServer();

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "get_data_table_freshness",
              arguments: { table: "orders_daily" },
            },
          }),
        );
      expect(res.isError).toBe(false);
      expect(res.payload["success"]).toBe(true);
      expect(apiCallSpy).toHaveBeenCalledTimes(1);
    });

    it("works for a read-only OAuth sign-in", async () => {
      const mcpClient: Client = await connectServer({
        credential: readOnlyOAuthCredential(),
      });

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "list_cloud_budgets",
              arguments: { limit: 5 },
            },
          }),
        );
      expect(res.isError).toBe(false);
      expect(res.payload["success"]).toBe(true);
    });

    it("runs FilterCheck on delegated list/count queries before calling the API", async () => {
      const mcpClient: Client = await connectServer();

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "list_security_cases",
              arguments: {
                query: { title: { $regex: "phishing" } },
              },
            },
          }),
        );
      expect(res.isError).toBe(true);
      expect(String(res.payload["error"])).toContain("$regex");
      expect(executeOperationSpy).not.toHaveBeenCalled();
    });
  });

  describe("strict security refusals", () => {
    it.each([
      ["create_incident", "incidents"],
      ["update_incident", "incidents"],
      ["delete_incident", "incidents"],
      ["create_security_case", "security"],
      ["delete_cloud_budget", "cloud-costs"],
      ["acknowledge_incident", "incidents"],
      ["resolve_alert", "alerts"],
      ["invite_people", "on-call"],
      ["oneuptime_move_in_list", "incidents"],
      ["scrub_data_security_finding", "data-security"],
    ])(
      "refuses mutating tool %s with zero API calls and suggests ?toolsets=",
      async (writeToolName: string, expectedToolset: string) => {
        const mcpClient: Client = await connectServer();

        const res: { isError: boolean; payload: Record<string, unknown> } =
          parseResult(
            await mcpClient.callTool({
              name: CALL_READ_TOOL_NAME,
              arguments: {
                tool: writeToolName,
                arguments: { id: VALID_UUID },
              },
            }),
          );

        expect(res.isError).toBe(true);
        expect(String(res.payload["error"])).toContain("strictly read-only");
        expect(String(res.payload["suggestion"])).toContain(
          `?toolsets=core,${expectedToolset}`,
        );
        expect(executeOperationSpy).not.toHaveBeenCalled();
        expect(apiCallSpy).not.toHaveBeenCalled();
      },
    );

    it("refuses mutating workflow tools even when MCP_READ_ONLY removed them from callableTools", async () => {
      const readOnlyTools: McpToolInfo[] = applyWritePolicy(allTools, {
        readOnly: true,
        allowDestructive: false,
      });
      const mcpClient: Client = await connectServer({ tools: readOnlyTools });

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "acknowledge_incident",
              arguments: { incidentId: VALID_UUID },
            },
          }),
        );

      expect(res.isError).toBe(true);
      expect(String(res.payload["error"])).toContain("strictly read-only");
      expect(executeOperationSpy).not.toHaveBeenCalled();
      expect(apiCallSpy).not.toHaveBeenCalled();
    });

    it("refuses public and open-world tools and directs the caller to invoke them directly", async () => {
      const mcpClient: Client = await connectServer();

      for (const publicToolName of [
        "get_public_status_page_overview",
        "oneuptime_help",
        "search_docs",
      ]) {
        const res: { isError: boolean; payload: Record<string, unknown> } =
          parseResult(
            await mcpClient.callTool({
              name: CALL_READ_TOOL_NAME,
              arguments: { tool: publicToolName },
            }),
          );
        expect(res.isError).toBe(true);
        expect(String(res.payload["suggestion"])).toContain(
          `Call '${publicToolName}' directly`,
        );
      }

      expect(executeOperationSpy).not.toHaveBeenCalled();
      expect(apiCallSpy).not.toHaveBeenCalled();
    });

    it("refuses recursive self-calls", async () => {
      const mcpClient: Client = await connectServer();

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: CALL_READ_TOOL_NAME,
              arguments: { tool: "list_security_cases" },
            },
          }),
        );

      expect(res.isError).toBe(true);
      expect(String(res.payload["error"])).toContain("recursively");
      expect(executeOperationSpy).not.toHaveBeenCalled();
    });

    it("cannot escape an explicit ?toolsets=core filter", async () => {
      const mcpClient: Client = await connectServer({ toolsets: "core" });

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: "list_cloud_budgets",
              arguments: { limit: 5 },
            },
          }),
        );

      expect(res.isError).toBe(true);
      expect(String(res.payload["error"])).toContain("not available");
      expect(executeOperationSpy).not.toHaveBeenCalled();
    });

    it("rejects missing tool name, non-object arguments, and unknown tools", async () => {
      const mcpClient: Client = await connectServer();

      const blankRes: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: { tool: "   " },
          }),
        );
      expect(blankRes.isError).toBe(true);
      expect(String(blankRes.payload["error"])).toContain("'tool'");

      const badArgsRes: {
        isError: boolean;
        payload: Record<string, unknown>;
      } = parseResult(
        await mcpClient.callTool({
          name: CALL_READ_TOOL_NAME,
          arguments: { tool: "list_security_cases", arguments: ["bad"] },
        }),
      );
      expect(badArgsRes.isError).toBe(true);
      expect(String(badArgsRes.payload["error"])).toContain("'arguments'");

      const unknownRes: {
        isError: boolean;
        payload: Record<string, unknown>;
      } = parseResult(
        await mcpClient.callTool({
          name: CALL_READ_TOOL_NAME,
          arguments: { tool: "list_nonexistent_things" },
        }),
      );
      expect(unknownRes.isError).toBe(true);
      expect(String(unknownRes.payload["error"])).toContain("not available");
    });

    it("requires authentication when called without credentials", async () => {
      const mcpClient: Client = await connectServer({
        credential: McpCredentialUtil.none(),
      });

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: { tool: "list_security_cases" },
          }),
        );

      expect(res.isError).toBe(true);
      expect(String(res.payload["error"])).toContain("API key is required");
      expect(executeOperationSpy).not.toHaveBeenCalled();
    });
  });

  describe("discovery via oneuptime_list_resources", () => {
    it("advertises oneuptime_call_read_tool and specialized read-only workflow tools", async () => {
      const mcpClient: Client = await connectServer();

      const res: { isError: boolean; payload: Record<string, unknown> } =
        parseResult(
          await mcpClient.callTool({
            name: "oneuptime_list_resources",
            arguments: {},
          }),
        );

      expect(res.isError).toBe(false);
      expect(String(res.payload["hint"])).toContain(CALL_READ_TOOL_NAME);

      const workflowReads: Array<{ name: string; title: string }> =
        (res.payload["readOnlyWorkflowTools"] as Array<{
          name: string;
          title: string;
        }>) || [];
      const names: string[] = workflowReads.map(
        (entry: { name: string }): string => {
          return entry.name;
        },
      );

      expect(names).toContain("get_data_table_freshness");
      expect(names).toContain("get_data_table_lineage");
      expect(names).toContain("query_data_security_proposals");
      expect(names).not.toContain(CALL_READ_TOOL_NAME);
      expect(names).not.toContain("acknowledge_incident");
    });
  });
});
