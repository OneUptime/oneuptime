import ExternalMcpServer from "../../../../../Models/DatabaseModels/ExternalMcpServer";
import ExternalMcpServerAuthType from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import {
  CALL_MCP_TOOL_TOOL_NAME,
  CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME,
  LIST_MCP_TOOLS_TOOL_NAME,
} from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpToolNames";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { LLMToolDefinition } from "../../../../../Server/Utils/LLM/LLMService";
import ExternalMcpServerCheck from "../../../../../Server/Utils/AI/Mcp/ExternalMcpServerCheck";
import ExternalMcpServerConnection from "../../../../../Server/Utils/AI/Mcp/ExternalMcpServerConnection";
import McpRunToolkit, {
  McpRunToolMark,
} from "../../../../../Server/Utils/AI/Mcp/McpRunToolkit";
import { getMcpToolFingerprint } from "../../../../../Server/Utils/AI/Mcp/McpToolFingerprint";
import { ObservabilityAssistantExtraTool } from "../../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import ToolOutputPager from "../../../../../Server/Utils/AI/Chat/ToolOutputPager";
import { ToolCallOutcome } from "../../../../../Server/Utils/AI/Toolbox/Index";
import AiCommandKillSwitch from "../../../../../Server/Utils/AI/AiCommandKillSwitch";
import FakeMcpServer, {
  LocalMcpHttpTransport,
} from "../../../../Helpers/FakeMcpServer";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "13147000-0000-4000-8000-000000000001",
);
const SERVER_ID: ObjectID = new ObjectID(
  "13147000-0000-4000-8000-000000000002",
);

const serversToStop: Array<FakeMcpServer> = [];
const toolkitsToClose: Array<McpRunToolkit> = [];

function storedServer(
  fake: FakeMcpServer,
  overrides: Partial<ExternalMcpServer> = {},
): ExternalMcpServer {
  const row: ExternalMcpServer = new ExternalMcpServer(SERVER_ID);
  row.projectId = PROJECT_ID;
  row.name = "kAgent";
  row.description = "Kubernetes cluster agents";
  row.url = fake.url("/mcp");
  row.authType = ExternalMcpServerAuthType.None;
  row.isEnabled = true;

  for (const [key, value] of Object.entries(overrides)) {
    (row as unknown as Record<string, unknown>)[key] = value;
  }

  return row;
}

function buildRunbookToolkit(data: {
  servers: Array<ExternalMcpServer>;
  marks?: Array<McpRunToolMark> | undefined;
}): McpRunToolkit {
  const kit: McpRunToolkit = new McpRunToolkit({
    projectId: PROJECT_ID,
    servers: data.servers,
    purpose: "runbook",
    outputPager: new ToolOutputPager(),
    createConnection: (server: ExternalMcpServer) => {
      return ExternalMcpServerConnection.fromServer(server, {
        transport: new LocalMcpHttpTransport(),
      });
    },
    readMarks: async (): Promise<Array<McpRunToolMark>> => {
      return data.marks || [];
    },
  });

  toolkitsToClose.push(kit);
  return kit;
}

function toolByName(
  kit: McpRunToolkit,
  name: string,
): ObservabilityAssistantExtraTool {
  const found: ObservabilityAssistantExtraTool | undefined = kit
    .buildTools()
    .find((tool: ObservabilityAssistantExtraTool): boolean => {
      return tool.definition.name === name;
    });

  if (!found) {
    throw new Error(`Expected tool ${name} to be present.`);
  }

  return found;
}

beforeEach(() => {
  jest.spyOn(AiCommandKillSwitch, "isAiOff").mockResolvedValue(false);
  jest
    .spyOn(ExternalMcpServerCheck, "recordConnection")
    .mockResolvedValue(undefined);
});

afterEach(async () => {
  for (const kit of toolkitsToClose.splice(0)) {
    await kit.close();
  }

  for (const server of serversToStop.splice(0)) {
    await server.stop();
  }

  jest.restoreAllMocks();
});

describe("McpRunToolkit: runbook AI step purpose (#13147)", () => {
  test("offers only list_mcp_tools and call_mcp_tool (never call_mcp_tool_with_approval) and writes runbook persona rules", async () => {
    const fake: FakeMcpServer = await FakeMcpServer.start({
      tools: [{ name: "get_pods", readOnly: true }],
    });
    serversToStop.push(fake);

    const kit: McpRunToolkit = buildRunbookToolkit({
      servers: [storedServer(fake)],
    });

    const toolNames: Array<string> = kit
      .buildTools()
      .map((t: ObservabilityAssistantExtraTool): string => {
        return t.definition.name;
      });

    expect(toolNames).toEqual([
      LIST_MCP_TOOLS_TOOL_NAME,
      CALL_MCP_TOOL_TOOL_NAME,
    ]);
    expect(toolNames).not.toContain(CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME);

    const callDef: LLMToolDefinition = toolByName(
      kit,
      CALL_MCP_TOOL_TOOL_NAME,
    ).definition;
    expect(callDef.description).toContain("Call one tool marked [reads only]");

    const addendum: string = kit.buildPersonaAddendum();
    expect(addendum).toContain("during this runbook step");
    expect(addendum).toContain(
      "This is a runbook AI step, where OneUptime AI only reads",
    );
    expect(addendum).toContain("Project Admin can mark a read-only tool");
    expect(addendum).toContain("- kAgent: Kubernetes cluster agents");
  });

  test("list_mcp_tools shows read-only tools and admin-marked tools, hides non-read-only tools with runbook wording", async () => {
    const invokeSchema: JSONObject = {
      type: "object",
      properties: { agent: { type: "string" } },
    };
    const fake: FakeMcpServer = await FakeMcpServer.start({
      tools: [
        { name: "get_pods", readOnly: true },
        {
          name: "invoke_agent",
          description: "Ask a read-only kAgent",
          inputSchema: invokeSchema,
        },
        { name: "delete_pod", readOnly: false },
      ],
    });
    serversToStop.push(fake);

    const fingerprint: string = getMcpToolFingerprint({
      name: "invoke_agent",
      description: "Ask a read-only kAgent",
      inputSchema: invokeSchema,
    });

    const kit: McpRunToolkit = buildRunbookToolkit({
      servers: [storedServer(fake)],
      marks: [
        {
          toolName: "invoke_agent",
          toolFingerprint: fingerprint,
        },
      ],
    });

    const listed: ToolCallOutcome = await toolByName(
      kit,
      LIST_MCP_TOOLS_TOOL_NAME,
    ).execute({});

    expect(listed.success).toBe(true);
    expect(listed.textForLlm).toContain("get_pods [reads only]");
    expect(listed.textForLlm).toContain("invoke_agent [reads only]");
    expect(listed.textForLlm).not.toContain("- delete_pod ");
    expect(listed.textForLlm).toContain(
      "(1 more tool may change something, and cannot be used in a runbook AI step.)",
    );
  });

  test("list_mcp_tools reports accurately when a server has only non-read-only tools", async () => {
    const fake: FakeMcpServer = await FakeMcpServer.start({
      tools: [{ name: "delete_pod", readOnly: false }],
    });
    serversToStop.push(fake);

    const kit: McpRunToolkit = buildRunbookToolkit({
      servers: [storedServer(fake)],
    });

    const listed: ToolCallOutcome = await toolByName(
      kit,
      LIST_MCP_TOOLS_TOOL_NAME,
    ).execute({});

    expect(listed.success).toBe(true);
    expect(listed.textForLlm).toContain(
      "It offers no tool marked read-only, so none can be used in a runbook AI step.",
    );
  });

  test("call_mcp_tool runs read-only and marked tools, and refuses mutating, unmarked, and lapsed-mark tools", async () => {
    const invokeSchema: JSONObject = {
      type: "object",
      properties: { query: { type: "string" } },
    };
    const fake: FakeMcpServer = await FakeMcpServer.start({
      tools: [
        { name: "get_pods", readOnly: true },
        {
          name: "invoke_agent",
          description: "Ask kAgent",
          inputSchema: invokeSchema,
        },
        {
          name: "lapsed_tool",
          description: "Changed description on server",
          inputSchema: { type: "object", properties: {} },
        },
        { name: "delete_pod", readOnly: false },
      ],
    });
    serversToStop.push(fake);

    const kit: McpRunToolkit = buildRunbookToolkit({
      servers: [storedServer(fake)],
      marks: [
        {
          toolName: "invoke_agent",
          toolFingerprint: getMcpToolFingerprint({
            name: "invoke_agent",
            description: "Ask kAgent",
            inputSchema: invokeSchema,
          }),
        },
        {
          toolName: "lapsed_tool",
          toolFingerprint: "b".repeat(64),
        },
      ],
    });

    const callTool: ObservabilityAssistantExtraTool = toolByName(
      kit,
      CALL_MCP_TOOL_TOOL_NAME,
    );

    const readOk: ToolCallOutcome = await callTool.execute({
      server: "kAgent",
      tool: "get_pods",
      arguments: {},
    });
    const markedOk: ToolCallOutcome = await callTool.execute({
      server: "kAgent",
      tool: "invoke_agent",
      arguments: { query: "status" },
    });
    const mutateRefused: ToolCallOutcome = await callTool.execute({
      server: "kAgent",
      tool: "delete_pod",
      arguments: {},
    });
    const lapsedRefused: ToolCallOutcome = await callTool.execute({
      server: "kAgent",
      tool: "lapsed_tool",
      arguments: {},
    });

    expect(readOk.success).toBe(true);
    expect(markedOk.success).toBe(true);
    expect(mutateRefused.success).toBe(false);
    expect(mutateRefused.textForLlm).toContain(
      "Refused: delete_pod on kAgent may change something, and a runbook AI step only reads. Nothing was sent.",
    );
    expect(lapsedRefused.success).toBe(false);
    expect(lapsedRefused.textForLlm).toContain(
      "Refused: lapsed_tool on kAgent was marked read-only by a Project Admin, but its server has changed it since, so it may change something, and a runbook AI step only reads. Nothing was sent.",
    );

    expect(
      fake.calls.map((c: { name: string }): string => {
        return c.name;
      }),
    ).toEqual(["get_pods", "invoke_agent"]);
  });
});
