/**
 * Actionable unknown-tool errors and fuzzy suggestions in ToolHandler.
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
import {
  findClosestToolNames,
  registerToolHandlers,
} from "../Handlers/ToolHandler";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import * as ToolGenerator from "../Tools/ToolGenerator";
import {
  WritePolicy,
  applyWritePolicy,
  generateAllTools,
} from "../Tools/ToolGenerator";
import { filterToolsByToolsets } from "../Tools/Toolsets";
import { McpToolInfo } from "../Types/McpTypes";

describe("ToolHandler actionable unknown-tool errors", () => {
  const allTools: McpToolInfo[] = generateAllTools();

  let mcpServer: McpServer | undefined;
  let client: Client | undefined;
  let policySpy:
    | jest.Spied<typeof ToolGenerator.getServerWritePolicy>
    | undefined;

  async function connectServer(data: {
    callableTools: McpToolInfo[];
    fullCatalog?: McpToolInfo[];
    policy?: WritePolicy;
  }): Promise<Client> {
    if (data.policy) {
      policySpy = jest
        .spyOn(ToolGenerator, "getServerWritePolicy")
        .mockReturnValue(data.policy);
    }

    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    mcpServer = createMCPServerInstance();
    registerToolHandlers(
      mcpServer,
      data.callableTools,
      "test-api-key",
      data.callableTools,
      data.fullCatalog ?? allTools,
    );
    await mcpServer.connect(serverTransport);

    client = new Client({ name: "unknown-tool-test", version: "1.0.0" });
    await client.connect(clientTransport);
    return client;
  }

  beforeEach(() => {
    policySpy = undefined;
  });

  afterEach(async () => {
    await client?.close();
    await mcpServer?.close();
    client = undefined;
    mcpServer = undefined;
    policySpy?.mockRestore();
  });

  describe("findClosestToolNames", () => {
    const names: Array<string> = allTools.map((t: McpToolInfo): string => {
      return t.name;
    });

    it("suggests top close matches for typos and partial names", () => {
      const matches: Array<string> = findClosestToolNames(
        "list_incidnets",
        names,
        5,
      );
      expect(matches[0]).toBe("list_incidents");
      expect(matches.length).toBeGreaterThanOrEqual(1);
      expect(matches.length).toBeLessThanOrEqual(5);

      const ackMatches: Array<string> = findClosestToolNames(
        "ack_incident",
        names,
        5,
      );
      expect(ackMatches).toContain("acknowledge_incident");
    });

    it("returns empty array for completely unrelated gibberish", () => {
      expect(findClosestToolNames("zzzz_qqqq_xxxx", names, 5)).toEqual([]);
    });
  });

  it("names the exact ?toolsets=<name> when calling a resource tool from another toolset", async () => {
    const incidentsOnly: McpToolInfo[] = filterToolsByToolsets(allTools, [
      "incidents",
    ]);
    const connected: Client = await connectServer({
      callableTools: incidentsOnly,
      fullCatalog: allTools,
    });

    await expect(
      connected.callTool({ name: "list_security_cases", arguments: {} }),
    ).rejects.toThrow(/\?toolsets=security/);
  });

  it("names the exact ?toolsets=<name> when calling a workflow tool from another toolset", async () => {
    const incidentsOnly: McpToolInfo[] = filterToolsByToolsets(allTools, [
      "incidents",
    ]);
    const connected: Client = await connectServer({
      callableTools: incidentsOnly,
      fullCatalog: allTools,
    });

    await expect(
      connected.callTool({
        name: "query_data_security_proposals",
        arguments: {},
      }),
    ).rejects.toThrow(/\?toolsets=data-security/);
  });

  it("explains MCP_READ_ONLY when calling a CRUD write tool on a read-only server", async () => {
    const readOnlyPolicy: WritePolicy = {
      readOnly: true,
      allowDestructive: true,
    };
    const readOnlyTools: McpToolInfo[] = applyWritePolicy(
      allTools,
      readOnlyPolicy,
    );
    const connected: Client = await connectServer({
      callableTools: readOnlyTools,
      fullCatalog: readOnlyTools,
      policy: readOnlyPolicy,
    });

    const result: {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    } = (await connected.callTool({
      name: "create_incident",
      arguments: {},
    })) as {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    };

    expect(result.isError).toBe(true);
    const payload: { error: string } = JSON.parse(result.content[0]!.text);
    expect(payload.error).toContain("MCP_READ_ONLY");
  });

  it("explains MCP_ALLOW_DESTRUCTIVE when calling a delete tool on a no-delete server", async () => {
    const noDeletesPolicy: WritePolicy = {
      readOnly: false,
      allowDestructive: false,
    };
    const safeTools: McpToolInfo[] = applyWritePolicy(
      allTools,
      noDeletesPolicy,
    );
    const connected: Client = await connectServer({
      callableTools: safeTools,
      fullCatalog: safeTools,
      policy: noDeletesPolicy,
    });

    const result: {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    } = (await connected.callTool({
      name: "delete_incident",
      arguments: { id: "550e8400-e29b-41d4-a716-446655440000" },
    })) as {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    };

    expect(result.isError).toBe(true);
    const payload: { error: string } = JSON.parse(result.content[0]!.text);
    expect(payload.error).toContain("MCP_ALLOW_DESTRUCTIVE");
  });

  it("includes fuzzy 'Did you mean' suggestions for misspelled tool names", async () => {
    const connected: Client = await connectServer({
      callableTools: allTools,
      fullCatalog: allTools,
    });

    await expect(
      connected.callTool({ name: "list_incidnets", arguments: {} }),
    ).rejects.toThrow(
      /Unknown tool: list_incidnets\..*Did you mean:.*list_incidents/,
    );
  });
});
