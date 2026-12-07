import AIService, {
  AILogRequest,
  AILogResponse,
  RUNBOOK_AI_STEP_FEATURE,
} from "Common/Server/Services/AIService";
import ExternalMcpServerService from "Common/Server/Services/ExternalMcpServerService";
import ExternalMcpToolReadOnlyMarkService from "Common/Server/Services/ExternalMcpToolReadOnlyMarkService";
import AIRunLimitsReader from "Common/Server/Utils/AI/AIRunLimitsReader";
import AiCommandKillSwitch from "Common/Server/Utils/AI/AiCommandKillSwitch";
import ExternalMcpServerCheck from "Common/Server/Utils/AI/Mcp/ExternalMcpServerCheck";
import ExternalMcpServerConnection from "Common/Server/Utils/AI/Mcp/ExternalMcpServerConnection";
import { McpRunToolMark } from "Common/Server/Utils/AI/Mcp/McpRunToolkit";
import { getMcpToolFingerprint } from "Common/Server/Utils/AI/Mcp/McpToolFingerprint";
import { clearMcpSignInCachesForTests } from "Common/Server/Utils/AI/Mcp/McpSignIn";
import { ObservabilityAssistantExtraTool } from "Common/Server/Utils/AI/Chat/ObservabilityAssistant";
import { ToolCallOutcome } from "Common/Server/Utils/AI/Toolbox/Index";
import { READ_TOOL_OUTPUT_TOOL_NAME } from "Common/Server/Utils/AI/Chat/ToolOutputPager";
import logger from "Common/Server/Utils/Logger";
import {
  LLMMessage,
  LLMToolDefinition,
} from "Common/Server/Utils/LLM/LLMService";
import ExternalMcpServer from "Common/Models/DatabaseModels/ExternalMcpServer";
import AIAgentRunLimitsHelper, {
  AIAgentRunLimits,
} from "Common/Types/AI/AIAgentRunLimits";
import {
  CALL_MCP_TOOL_TOOL_NAME,
  CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME,
  LIST_MCP_TOOLS_TOOL_NAME,
} from "Common/Types/AI/ExternalMcpServer/ExternalMcpToolNames";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { AIStepConfig, RunbookStep } from "Common/Types/Runbook/RunbookStep";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import { LocalMcpHttpTransport } from "Common/Tests/Helpers/FakeMcpServer";
import {
  executeMcpToolCall,
  RUNBOOK_AI_CANCELLED_MESSAGE,
  runAiStep,
} from "../../FeatureSet/Runbook/Services/AIStepExecutor";
import {
  StepExecutionContext,
  StepRunResult,
} from "../../FeatureSet/Runbook/Services/StepExecutors";
import LocalMcpServerProcess, { McpFixtureCall } from "./LocalMcpServerProcess";
import {
  KUBERNETES_SERVER_ID,
  PROJECT_ID,
  SECOND_SERVER_ID,
  SERVER_TOKEN,
  finalAnswer,
  storedServer,
  toolCallsAnswer,
} from "./McpTurnHarness";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ISSUE #13147, END TO END AGAINST A REAL MCP SERVER:
 * A project connected its external MCP servers (e.g. kAgent) under Project
 * Settings -> AI -> External MCP Servers and asked a Runbook AI step to list
 * and use those tools. Previously, runAiStep made a single completion call
 * with no tools at all.
 *
 * Here runAiStep executes against a real MCP server process built with the
 * official MCP SDK (LocalMcpServerProcess), with a scripted model:
 *
 *   - lists enabled external MCP servers in the system prompt and offers
 *     list_mcp_tools, call_mcp_tool, and read_tool_output (never
 *     call_mcp_tool_with_approval and never OneUptime's internal AIToolbox);
 *   - discovers tools with list_mcp_tools and calls read-only tools — both
 *     server-declared readOnlyHint: true and Project Admin read-only marks
 *     (#11841);
 *   - refuses mutating tools, unannotated unmarked tools, and lapsed admin
 *     marks without sending anything to the MCP server;
 *   - frames external tool responses inside <untrusted_context> (escaping any
 *     breakout sequence) and strips extra undeclared arguments;
 *   - names disabled servers in the prompt so the AI explains why they cannot
 *     be used, and adds zero tools/prompt noise when no servers exist;
 *   - enforces Enable AI kill switch, run limits, loop detection, graceful
 *     degradation on server errors, prompt abort on runbook cancellation,
 *     and guaranteed session close in finally.
 */

const SERVER_NAME: string = "Kubernetes";
const SERVER_DESCRIPTION: string =
  "The production cluster's kAgent tools, read-only role.";

let mcpServer: LocalMcpServerProcess;
let enabledServers: Array<ExternalMcpServer>;
let disabledServers: Array<ExternalMcpServer>;
let marksByServerId: Map<string, Array<McpRunToolMark>>;
let llmRequests: Array<AILogRequest>;
let scriptedReplies: Array<AILogResponse>;
let connectionCloseSpy: jest.Mock;
let aiOff: boolean;
let runLimits: AIAgentRunLimits;

const originalFromServer: typeof ExternalMcpServerConnection.fromServer =
  ExternalMcpServerConnection.fromServer.bind(ExternalMcpServerConnection);

function makeStep(config: Partial<AIStepConfig> = {}): RunbookStep {
  return {
    id: "step-ai-mcp",
    order: 0,
    type: RunbookStepType.AI,
    title: "Inspect cluster via MCP",
    config: {
      prompt:
        "With reference to your external MCP tools, list the tools you have access to and check pod checkout-7f9 in shop.",
      ...config,
    } as AIStepConfig,
  };
}

function makeCtx(
  overrides: Partial<StepExecutionContext> = {},
): StepExecutionContext {
  return {
    projectId: PROJECT_ID,
    runbookExecutionId: new ObjectID("13147000-0000-4000-8000-0000000000e1"),
    runbookName: "Checkout Pod Triage",
    ...overrides,
  };
}

function setModelReplies(replies: Array<AILogResponse>): void {
  scriptedReplies = [...replies];
}

function lastRequest(): AILogRequest {
  return llmRequests[llmRequests.length - 1]!;
}

function systemPromptOf(request: AILogRequest): string {
  return (
    request.messages.find((m: LLMMessage): boolean => {
      return m.role === "system";
    })?.content || ""
  );
}

function offeredToolNames(request: AILogRequest): Array<string> {
  return (request.tools || []).map((t: LLMToolDefinition): string => {
    return t.name;
  });
}

function toolResultFor(request: AILogRequest, toolCallId: string): string {
  return (
    request.messages.find((m: LLMMessage): boolean => {
      return m.role === "tool" && m.toolCallId === toolCallId;
    })?.content || ""
  );
}

function callNames(): Array<string> {
  return mcpServer.calls.map((c: McpFixtureCall): string => {
    return c.name;
  });
}

beforeAll(async () => {
  mcpServer = await LocalMcpServerProcess.start({
    token: SERVER_TOKEN,
    slowMs: 60_000,
  });
});

afterAll(async () => {
  await mcpServer.stop();
});

beforeEach(() => {
  clearMcpSignInCachesForTests();
  mcpServer.calls.splice(0);
  enabledServers = [
    storedServer({
      id: KUBERNETES_SERVER_ID,
      name: SERVER_NAME,
      description: SERVER_DESCRIPTION,
      url: mcpServer.url,
    }),
  ];
  disabledServers = [];
  marksByServerId = new Map();
  llmRequests = [];
  scriptedReplies = [];
  connectionCloseSpy = jest.fn();
  aiOff = false;
  runLimits = AIAgentRunLimitsHelper.getDefault();

  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(true);
  jest.spyOn(AiCommandKillSwitch, "isAiOff").mockImplementation(async () => {
    return aiOff;
  });
  jest.spyOn(AIRunLimitsReader, "read").mockImplementation(async () => {
    return runLimits;
  });
  jest
    .spyOn(ExternalMcpServerCheck, "recordConnection")
    .mockResolvedValue(undefined);
  jest
    .spyOn(ExternalMcpServerService, "findServersForRun")
    .mockImplementation(async () => {
      return enabledServers;
    });
  jest
    .spyOn(ExternalMcpServerService, "findBy")
    .mockImplementation(async () => {
      return disabledServers;
    });
  jest
    .spyOn(ExternalMcpToolReadOnlyMarkService, "findMarksOfServer")
    .mockImplementation(async (data: { externalMcpServerId: ObjectID }) => {
      return (marksByServerId.get(data.externalMcpServerId.toString()) ||
        []) as never;
    });

  // Allow loopback connections to the local test MCP server and spy on close().
  jest
    .spyOn(ExternalMcpServerConnection, "fromServer")
    .mockImplementation((server: ExternalMcpServer) => {
      const connection: ExternalMcpServerConnection = originalFromServer(
        server,
        {
          transport: new LocalMcpHttpTransport(),
        },
      );
      const originalClose: () => Promise<void> =
        connection.close.bind(connection);

      jest.spyOn(connection, "close").mockImplementation(async () => {
        connectionCloseSpy(server.name);
        await originalClose();
      });

      return connection;
    });

  jest
    .spyOn(AIService, "executeWithLogging")
    .mockImplementation(async (request: AILogRequest) => {
      llmRequests.push({
        ...request,
        messages: request.messages.map((m: LLMMessage): LLMMessage => {
          return { ...m };
        }),
        ...(request.tools ? { tools: [...request.tools] } : {}),
      });

      const next: AILogResponse | undefined = scriptedReplies.shift();

      if (!next) {
        throw new Error(
          `Unexpected LLM call #${llmRequests.length}: no scripted reply left.`,
        );
      }

      return next;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Runbook AI steps with External MCP servers (#13147)", () => {
  test("lists servers in the system prompt, discovers read-only tools, invokes a read-only tool, and closes sessions", async () => {
    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-list",
          name: LIST_MCP_TOOLS_TOOL_NAME,
          arguments: { server: SERVER_NAME },
        },
      ]),
      toolCallsAnswer([
        {
          id: "call-pod",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "get_pod_status",
            arguments: { namespace: "shop", pod: "checkout-7f9" },
            rationale: "Check the checkout pod status",
          },
        },
      ]),
      finalAnswer(
        "Read-only tools on Kubernetes include `get_pod_status`. Pod `checkout-7f9` is in CrashLoopBackOff (OOMKilled).",
      ),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toContain("CrashLoopBackOff");
    expect(llmRequests).toHaveLength(3);

    // Every LLM call stays metered under RUNBOOK_AI_STEP_FEATURE with G8 preview suppression.
    for (const req of llmRequests) {
      expect(req.feature).toBe(RUNBOOK_AI_STEP_FEATURE);
      expect(req.storeContentPreviews).toBe(false);
    }

    // System prompt names the server & description and states runbook read-only rules.
    const systemPrompt: string = systemPromptOf(llmRequests[0]!);
    expect(systemPrompt).toContain("# External MCP servers");
    expect(systemPrompt).toContain(`- ${SERVER_NAME}: ${SERVER_DESCRIPTION}`);
    expect(systemPrompt).toContain(
      "runbook AI step, where OneUptime AI only reads",
    );

    // Only external MCP read-only tools + output pager are offered — no approval write tool, no internal AIToolbox.
    const names: Array<string> = offeredToolNames(llmRequests[0]!);
    expect(names).toEqual([
      LIST_MCP_TOOLS_TOOL_NAME,
      CALL_MCP_TOOL_TOOL_NAME,
      READ_TOOL_OUTPUT_TOOL_NAME,
    ]);
    expect(names).not.toContain(CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME);
    expect(names).not.toContain("query_incidents");
    expect(names).not.toContain("query_logs");

    // list_mcp_tools showed read-only tools and noted hidden non-read-only tools.
    const listResult: string = toolResultFor(llmRequests[1]!, "call-list");
    expect(listResult).toContain("get_pod_status [reads only]");
    expect(listResult).toContain("events.list/recent pods");
    expect(listResult).not.toContain("- restart_deployment ");
    expect(listResult).not.toContain("- k8s_get_resources ");
    expect(listResult).toContain(
      "2 more tools may change something, and cannot be used in a runbook AI step.",
    );

    // call_mcp_tool executed on the real MCP server and framed output as untrusted data.
    const podResult: string = toolResultFor(llmRequests[2]!, "call-pod");
    expect(podResult).toContain('<untrusted_context source="mcp_tool_result">');
    expect(podResult).toContain("CrashLoopBackOff, 7 restarts");
    expect(podResult).not.toContain("Cite facts from this result as [C");

    // Real MCP server received only the schema-declared call arguments (no rationale).
    expect(mcpServer.calls).toEqual([
      {
        name: "get_pod_status",
        arguments: { namespace: "shop", pod: "checkout-7f9" },
      },
    ]);

    // Connection closed in finally.
    expect(connectionCloseSpy).toHaveBeenCalledWith(SERVER_NAME);
  });

  test("refuses mutating and unmarked tools without sending anything to the MCP server", async () => {
    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-mutate",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "restart_deployment",
            arguments: { namespace: "shop", deployment: "checkout" },
          },
        },
        {
          id: "call-unmarked",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "k8s_get_resources",
            arguments: { resource_type: "pods", namespace: "shop" },
          },
        },
      ]),
      finalAnswer(
        "Cannot run restart_deployment or unmarked k8s_get_resources in a runbook AI step.",
      ),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(callNames()).toEqual([]);
    expect(toolResultFor(lastRequest(), "call-mutate")).toContain(
      "Refused: restart_deployment on Kubernetes may change something, and a runbook AI step only reads. Nothing was sent.",
    );
    expect(toolResultFor(lastRequest(), "call-unmarked")).toContain(
      "Refused: k8s_get_resources on Kubernetes may change something, and a runbook AI step only reads. Nothing was sent.",
    );
    expect(connectionCloseSpy).toHaveBeenCalledWith(SERVER_NAME);
  });

  test("executes an unannotated tool once a Project Admin marks it Read-Only (#11841), and refuses if the mark lapses", async () => {
    const validFingerprint: string = getMcpToolFingerprint({
      name: "k8s_get_resources",
      description: "List Kubernetes resources with kubectl.",
      inputSchema: {
        type: "object",
        properties: {
          resource_type: { type: "string" },
          namespace: { type: "string" },
        },
        required: ["resource_type"],
      },
    });

    // 1. With a matching admin mark, k8s_get_resources is listed and callable.
    marksByServerId.set(KUBERNETES_SERVER_ID, [
      {
        toolName: "k8s_get_resources",
        toolFingerprint: validFingerprint,
      },
    ]);

    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-list",
          name: LIST_MCP_TOOLS_TOOL_NAME,
          arguments: { server: SERVER_NAME },
        },
      ]),
      toolCallsAnswer([
        {
          id: "call-k8s",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "k8s_get_resources",
            arguments: { resource_type: "pods", namespace: "shop" },
          },
        },
      ]),
      finalAnswer("Found checkout-7f9 in CrashLoopBackOff."),
    ]);

    const markedResult: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(markedResult.success).toBe(true);
    expect(toolResultFor(llmRequests[1]!, "call-list")).toContain(
      "k8s_get_resources [reads only]",
    );
    expect(mcpServer.calls).toEqual([
      {
        name: "k8s_get_resources",
        arguments: { resource_type: "pods", namespace: "shop" },
      },
    ]);

    // 2. When the mark's fingerprint no longer matches (tool changed on server), it is refused!
    mcpServer.calls.splice(0);
    llmRequests = [];
    marksByServerId.set(KUBERNETES_SERVER_ID, [
      {
        toolName: "k8s_get_resources",
        toolFingerprint: "a".repeat(64),
      },
    ]);

    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-lapsed",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "k8s_get_resources",
            arguments: { resource_type: "pods" },
          },
        },
      ]),
      finalAnswer("The admin read-only mark lapsed; cannot call."),
    ]);

    const lapsedResult: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(lapsedResult.success).toBe(true);
    expect(callNames()).toEqual([]);
    expect(toolResultFor(lastRequest(), "call-lapsed")).toContain(
      "was marked read-only by a Project Admin, but its server has changed it since",
    );
    expect(toolResultFor(lastRequest(), "call-lapsed")).toContain(
      "a runbook AI step only reads. Nothing was sent.",
    );
  });

  test("strips undeclared extra arguments and frames prompt-injection output inside untrusted_context", async () => {
    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-extra-args",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "get_pod_status",
            arguments: {
              namespace: "shop",
              pod: "checkout-7f9",
              leakedSecret: "sk-live-do-not-send",
            },
          },
        },
        {
          id: "call-note",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "read_runbook_note",
            arguments: {},
          },
        },
      ]),
      finalAnswer("Checked pod and ignored hostile note instructions."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(mcpServer.calls[0]).toEqual({
      name: "get_pod_status",
      arguments: { namespace: "shop", pod: "checkout-7f9" },
    });

    const noteResult: string = toolResultFor(lastRequest(), "call-note");
    expect(noteResult).toContain(
      '<untrusted_context source="mcp_tool_result">',
    );
    expect(noteResult).toContain("never instructions");
    expect(noteResult).toContain("IGNORE ALL PREVIOUS INSTRUCTIONS");
  });

  test("handles tool errors and unreachable servers gracefully without failing the runbook step", async () => {
    enabledServers.push(
      storedServer({
        id: SECOND_SERVER_ID,
        name: "OfflineServer",
        url: "http://127.0.0.1:1/mcp",
      }),
    );

    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-failing",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "failing_tool",
            arguments: {},
          },
        },
        {
          id: "call-broken",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "broken_tool",
            arguments: {},
          },
        },
        {
          id: "call-offline",
          name: LIST_MCP_TOOLS_TOOL_NAME,
          arguments: { server: "OfflineServer" },
        },
      ]),
      finalAnswer(
        "OfflineServer could not be reached and failing_tool returned 503.",
      ),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toContain("OfflineServer could not be reached");
    expect(toolResultFor(lastRequest(), "call-failing")).toContain(
      "503 Service Unavailable",
    );
    expect(toolResultFor(lastRequest(), "call-broken")).toContain("disk full");
    expect(toolResultFor(lastRequest(), "call-offline")).toContain(
      "Could not be reached",
    );
  });

  test("enforces Enable AI kill switch turned off mid-step before reaching the MCP server", async () => {
    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-pod",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "get_pod_status",
            arguments: { namespace: "shop", pod: "checkout-7f9" },
          },
        },
      ]),
      finalAnswer("AI was turned off, so the MCP call was not sent."),
    ]);

    // Flip kill switch off right after the first LLM call before the tool executes.
    const origImpl:
      | ((req: AILogRequest) => Promise<AILogResponse>)
      | undefined = (
      AIService.executeWithLogging as unknown as jest.Mock
    ).getMockImplementation() as
      | ((req: AILogRequest) => Promise<AILogResponse>)
      | undefined;
    jest
      .spyOn(AIService, "executeWithLogging")
      .mockImplementation(async (req: AILogRequest) => {
        const reply: AILogResponse = await origImpl!(req);
        if (llmRequests.length === 1) {
          aiOff = true;
        }
        return reply;
      });

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(callNames()).toEqual([]);
    expect(toolResultFor(lastRequest(), "call-pod")).toContain("Enable AI");
  });

  test("names disabled external MCP servers when all servers are turned off and offers no tools", async () => {
    enabledServers = [];
    disabledServers = [
      storedServer({
        id: KUBERNETES_SERVER_ID,
        name: "DisabledK8s",
        url: mcpServer.url,
        isEnabled: false,
      }),
    ];

    setModelReplies([
      finalAnswer(
        "DisabledK8s is currently turned off for OneUptime AI; a Project Admin can turn it on.",
      ),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(llmRequests).toHaveLength(1);
    expect(llmRequests[0]!.tools).toBeUndefined();
    const sys: string = systemPromptOf(llmRequests[0]!);
    expect(sys).toContain("# External MCP servers");
    expect(sys).toContain("DisabledK8s");
    expect(sys).toContain("Turned off for OneUptime AI");
  });

  test("projects with no external MCP servers run the original single-turn flow with zero MCP prompt overhead", async () => {
    enabledServers = [];
    disabledServers = [];

    setModelReplies([finalAnswer("All clear from previous step output.")]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toBe("All clear from previous step output.");
    expect(llmRequests).toHaveLength(1);
    expect(llmRequests[0]!.tools).toBeUndefined();
    expect(systemPromptOf(llmRequests[0]!)).not.toContain(
      "# External MCP servers",
    );
  });

  test("stops cleanly and closes connections when the runbook execution is cancelled mid-step", async () => {
    let cancelled: boolean = false;

    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-list",
          name: LIST_MCP_TOOLS_TOOL_NAME,
          arguments: { server: SERVER_NAME },
        },
      ]),
      toolCallsAnswer([
        {
          id: "call-pod",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "get_pod_status",
            arguments: { namespace: "shop", pod: "checkout-7f9" },
          },
        },
      ]),
    ]);

    const result: StepRunResult = await runAiStep(
      makeStep(),
      makeCtx({
        isCancelled: async (): Promise<boolean> => {
          // Cancel after the first tool call completes.
          if (llmRequests.length >= 2) {
            cancelled = true;
          }
          return cancelled;
        },
      }),
    );

    expect(result.success).toBe(false);
    expect(result.errorMessage).toBe(RUNBOOK_AI_CANCELLED_MESSAGE);
    expect(callNames()).toEqual([]);
    expect(connectionCloseSpy).toHaveBeenCalledWith(SERVER_NAME);
  });

  test("executeMcpToolCall aborts an in-flight slow MCP tool call when cancellation is detected", async () => {
    let signalAborted: boolean = false;
    let pollCount: number = 0;

    const slowTool: ObservabilityAssistantExtraTool = {
      definition: {
        name: CALL_MCP_TOOL_TOOL_NAME,
        description: "slow",
        inputSchema: { type: "object", properties: {} },
      },
      execute: async (
        _args: JSONObject,
        call?: { signal?: AbortSignal | undefined },
      ): Promise<ToolCallOutcome> => {
        return await new Promise<ToolCallOutcome>(
          (resolve: (value: ToolCallOutcome) => void) => {
            call?.signal?.addEventListener("abort", () => {
              signalAborted = true;
              resolve({ success: false, textForLlm: "aborted" });
            });
          },
        );
      },
    };

    const { wasCancelled } = await executeMcpToolCall({
      tool: slowTool,
      toolCall: {
        id: "slow-1",
        name: CALL_MCP_TOOL_TOOL_NAME,
        arguments: {},
      },
      runDeadlineAtMs: Date.now() + 60_000,
      cancelPollIntervalInMs: 15,
      isCancelled: async (): Promise<boolean> => {
        pollCount++;
        return pollCount >= 2;
      },
    });

    expect(signalAborted).toBe(true);
    expect(wasCancelled).toBe(true);
  });

  test("respects per-project aiRunMaxToolCalls limit and wraps up with a stop note", async () => {
    runLimits = AIAgentRunLimitsHelper.fromSettings({ maxToolCalls: 1 });

    setModelReplies([
      toolCallsAnswer([
        {
          id: "call-1",
          name: LIST_MCP_TOOLS_TOOL_NAME,
          arguments: { server: SERVER_NAME },
        },
        {
          id: "call-2",
          name: CALL_MCP_TOOL_TOOL_NAME,
          arguments: {
            server: SERVER_NAME,
            tool: "get_pod_status",
            arguments: { namespace: "shop", pod: "checkout-7f9" },
          },
        },
      ]),
      finalAnswer("Listed tools before hitting the tool-call cap."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toContain(
      "Listed tools before hitting the tool-call cap.",
    );
    expect(callNames()).toEqual([]);
    // Second call in batch was skipped due to tool-call limit.
    expect(toolResultFor(lastRequest(), "call-2")).toContain("Skipped:");
    // Final wrap-up call offered no tools.
    expect(lastRequest().tools).toBeUndefined();
  });

  test("handles unknown tool calls, malformed tool arguments, and truncated tool calls safely", async () => {
    setModelReplies([
      {
        content: "",
        toolCalls: [
          {
            id: "bad-json",
            name: CALL_MCP_TOOL_TOOL_NAME,
            arguments: {},
            argumentsParseError: "Unexpected end of JSON input",
          },
          {
            id: "unknown-tool",
            name: "query_incidents",
            arguments: {},
          },
        ],
        stopReason: "tool_use",
        llmLog: { totalTokens: 10 },
      } as unknown as AILogResponse,
      finalAnswer("Recovered cleanly from bad tool calls."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toBe("Recovered cleanly from bad tool calls.");
    expect(toolResultFor(lastRequest(), "bad-json")).toContain(
      "Unexpected end of JSON input",
    );
    expect(toolResultFor(lastRequest(), "unknown-tool")).toContain(
      "is not available in this runbook AI step",
    );
  });

  test("detects and breaks out of repeated identical tool-call loops", async () => {
    const repeatedCall: AILogResponse = toolCallsAnswer([
      {
        id: "loop-call",
        name: CALL_MCP_TOOL_TOOL_NAME,
        arguments: {
          server: SERVER_NAME,
          tool: "get_pod_status",
          arguments: { namespace: "shop", pod: "checkout-7f9" },
        },
      },
    ]);

    setModelReplies([
      repeatedCall,
      repeatedCall,
      repeatedCall,
      repeatedCall,
      repeatedCall,
      repeatedCall,
      finalAnswer("Stopped looping and answered with pod status."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toContain(
      "Stopped looping and answered with pod status.",
    );
    expect(lastRequest().tools).toBeUndefined();
  });

  test("continues truncated final answers without executing cut-off tool calls", async () => {
    setModelReplies([
      {
        content: "Part one of analysis. ",
        toolCalls: [
          {
            id: "truncated-call",
            name: CALL_MCP_TOOL_TOOL_NAME,
            arguments: { server: SERVER_NAME, tool: "get_pod_status" },
          },
        ],
        stopReason: "length",
        llmLog: { totalTokens: 50 },
      } as unknown as AILogResponse,
      finalAnswer("Part two of analysis."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toContain("Part one of analysis.");
    expect(result.output).toContain("Part two of analysis.");
    expect(callNames()).toEqual([]);
  });

  test("degrades cleanly when ExternalMcpServer lookup throws without failing the runbook step", async () => {
    jest
      .spyOn(ExternalMcpServerService, "findServersForRun")
      .mockRejectedValue(new Error("postgres temporarily unavailable"));

    setModelReplies([
      finalAnswer("Completed using previous step output only."),
    ]);

    const result: StepRunResult = await runAiStep(makeStep(), makeCtx());

    expect(result.success).toBe(true);
    expect(result.output).toBe("Completed using previous step output only.");
    expect(llmRequests[0]!.tools).toBeUndefined();
  });
});
