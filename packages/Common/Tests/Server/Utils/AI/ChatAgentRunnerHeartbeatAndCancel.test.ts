import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ChatAgentRunner, {
  CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS,
  ChatExtraTool,
  ChatTurnRequest,
} from "../../../../Server/Utils/AI/Chat/ChatAgentRunner";
import { ExtraToolCall } from "../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import { ToolCallOutcome } from "../../../../Server/Utils/AI/Toolbox/Index";
import AIRunLimitsReader from "../../../../Server/Utils/AI/AIRunLimitsReader";
import AiContextReader from "../../../../Server/Utils/AI/AiContext/AiContextReader";
import AIService from "../../../../Server/Services/AIService";
import AIRunService from "../../../../Server/Services/AIRunService";
import AIRunEventService from "../../../../Server/Services/AIRunEventService";
import AIConversationService from "../../../../Server/Services/AIConversationService";
import AIConversationMessageService from "../../../../Server/Services/AIConversationMessageService";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIConversation from "../../../../Models/DatabaseModels/AIConversation";
import AIChatPermissionMode from "../../../../Types/AI/AIChatPermissionMode";
import { AIRunPausedState } from "../../../../Types/AI/AIChatTypes";
import AIAgentRunLimitsHelper from "../../../../Types/AI/AIAgentRunLimits";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";

/*
 * ChatAgentRunner periodic heartbeat & cooperative cancellation (issue #13148):
 *
 * TimeoutStuckRuns sweeps any Running AIRun whose lastHeartbeatAt is older
 * than 12 minutes. Because External MCP tool calls and slow self-hosted LLM
 * calls can legitimately run for up to an hour, ChatAgentRunner keeps
 * lastHeartbeatAt fresh every CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS (60s) during
 * both runTurn and resumeTurn, stops the timer on completion/pause, and
 * aborts the turn's AbortSignal as soon as a conditional heartbeat sees the
 * run leave Running (e.g. cancelled via /ai-chat/cancel-run).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "71000000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("71000000-0000-4000-8000-000000000002");
const CONVERSATION_ID: ObjectID = new ObjectID(
  "71000000-0000-4000-8000-000000000003",
);
const ASSISTANT_MESSAGE_ID: ObjectID = new ObjectID(
  "71000000-0000-4000-8000-000000000004",
);
const RUN_ID: ObjectID = new ObjectID("71000000-0000-4000-8000-000000000005");

function buildRequest(extraTools: Array<ChatExtraTool>): ChatTurnRequest {
  return {
    projectId: PROJECT_ID,
    userId: USER_ID,
    conversationId: CONVERSATION_ID,
    assistantMessageId: ASSISTANT_MESSAGE_ID,
    aiRunId: RUN_ID,
    isSharedThread: true,
    permissionMode: AIChatPermissionMode.AskForApproval,
    props: { isRoot: true, tenantId: PROJECT_ID },
    extraTools,
  };
}

function installBaseSpies(run?: AIRun | undefined): {
  executeWithLogging: SpyInstance<typeof AIService.executeWithLogging>;
  runUpdateOneBy: SpyInstance<typeof AIRunService.updateOneBy>;
} {
  jest.spyOn(AIRunEventService, "create").mockResolvedValue({} as never);
  jest.spyOn(AIRunService, "updateOneById").mockResolvedValue(1 as never);
  jest.spyOn(AiContextReader, "read").mockResolvedValue(null as never);
  jest
    .spyOn(AIRunLimitsReader, "read")
    .mockResolvedValue(AIAgentRunLimitsHelper.getDefault() as never);

  const running: AIRun = new AIRun();
  running.status = AIRunStatus.Running;

  const findRun: SpyInstance<typeof AIRunService.findOneById> = jest
    .spyOn(AIRunService, "findOneById")
    .mockResolvedValue(running as never);

  if (run) {
    findRun.mockResolvedValueOnce(run as never);
  }

  const runUpdateOneBy: SpyInstance<typeof AIRunService.updateOneBy> = jest
    .spyOn(AIRunService, "updateOneBy")
    .mockResolvedValue(1 as never);

  jest
    .spyOn(AIConversationMessageService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(AIConversationMessageService, "countBy")
    .mockResolvedValue(new PositiveNumber(2) as never);
  jest
    .spyOn(AIConversationMessageService, "updateOneBy")
    .mockResolvedValue(1 as never);
  jest
    .spyOn(AIConversationService, "findOneById")
    .mockResolvedValue(new AIConversation() as never);
  jest
    .spyOn(AIConversationService, "updateOneById")
    .mockResolvedValue(1 as never);

  const executeWithLogging: SpyInstance<typeof AIService.executeWithLogging> =
    jest.spyOn(AIService, "executeWithLogging");

  return { executeWithLogging, runUpdateOneBy };
}

function countRunningHeartbeats(
  spy: SpyInstance<typeof AIRunService.updateOneBy>,
): number {
  return spy.mock.calls.filter((callArgs: Array<unknown>): boolean => {
    const arg: {
      query?: Record<string, unknown>;
      data?: Record<string, unknown>;
    } = (callArgs[0] || {}) as {
      query?: Record<string, unknown>;
      data?: Record<string, unknown>;
    };

    return (
      arg.query?.["status"] === AIRunStatus.Running &&
      arg.data?.["lastHeartbeatAt"] !== undefined &&
      arg.data?.["status"] === undefined
    );
  }).length;
}

function buildLlmLogResponse(data: {
  content: string;
  toolCalls?: Array<{ id: string; name: string; arguments: JSONObject }>;
  totalTokens: number;
  stopReason: string;
}): Record<string, unknown> {
  return {
    content: data.content,
    ...(data.toolCalls ? { toolCalls: data.toolCalls } : {}),
    usage: {
      promptTokens: data.totalTokens,
      completionTokens: 0,
      totalTokens: data.totalTokens,
    },
    stopReason: data.stopReason,
    llmLog: {
      totalTokens: data.totalTokens,
      costInUSDCents: 0,
    },
  };
}

async function flushMicrotasks(ticks: number = 15): Promise<void> {
  for (let i: number = 0; i < ticks; i++) {
    await Promise.resolve();
  }
}

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("ChatAgentRunner periodic heartbeat and cancellation (#13148)", () => {
  test("keeps lastHeartbeatAt fresh during a 15-minute tool call and stops the timer when the turn finishes", async () => {
    jest.useFakeTimers();

    const { executeWithLogging, runUpdateOneBy } = installBaseSpies();

    let finishTool: (() => void) | undefined = undefined;
    let receivedSignal: AbortSignal | undefined = undefined;

    const slowTool: ChatExtraTool = {
      definition: {
        name: "call_mcp_tool",
        description: "Calls an external MCP tool",
        inputSchema: { type: "object", properties: {} },
      },
      execute: async (
        _args: JSONObject,
        call?: ExtraToolCall | undefined,
      ): Promise<ToolCallOutcome> => {
        receivedSignal = call?.signal;

        await new Promise<void>((resolve: () => void) => {
          finishTool = resolve;
        });

        return {
          success: true,
          textForLlm: "done after 15 minutes",
          result: {
            dataForLlm: "done after 15 minutes",
            rowCount: 1,
            citationLabel: "MCP",
            redactionCount: 0,
            isTruncated: false,
          },
        };
      },
    };

    executeWithLogging
      .mockResolvedValueOnce(
        buildLlmLogResponse({
          content: "",
          toolCalls: [{ id: "tc-1", name: "call_mcp_tool", arguments: {} }],
          totalTokens: 100,
          stopReason: "tool_calls",
        }) as never,
      )
      .mockResolvedValueOnce(
        buildLlmLogResponse({
          content: "All finished.",
          totalTokens: 50,
          stopReason: "stop",
        }) as never,
      );

    const turnPromise: Promise<void> = ChatAgentRunner.runTurn(
      buildRequest([slowTool]),
    );

    // Let microtasks advance until the slow tool is in flight.
    for (let i: number = 0; i < 30 && !finishTool; i++) {
      await Promise.resolve();
    }

    expect(finishTool).toBeDefined();
    expect(receivedSignal).toBeDefined();
    expect(receivedSignal!.aborted).toBe(false);

    // Advance 15 minutes (> TimeoutStuckRuns' 12-minute threshold).
    jest.advanceTimersByTime(15 * CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS);
    await flushMicrotasks();

    expect(countRunningHeartbeats(runUpdateOneBy)).toBe(15);
    expect(receivedSignal!.aborted).toBe(false);

    finishTool!();
    await turnPromise;

    // After the turn ends, advancing more time must emit ZERO further heartbeats.
    const countAfterFinish: number = countRunningHeartbeats(runUpdateOneBy);
    jest.advanceTimersByTime(5 * CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS);
    await flushMicrotasks();
    expect(countRunningHeartbeats(runUpdateOneBy)).toBe(countAfterFinish);
  });

  test("aborts an in-flight tool call via signal as soon as a periodic heartbeat sees the run was cancelled", async () => {
    jest.useFakeTimers();

    const { executeWithLogging, runUpdateOneBy } = installBaseSpies();
    // Next conditional Running heartbeat sees 0 rows (run cancelled in DB).
    runUpdateOneBy.mockResolvedValue(0 as never);

    let abortedPromiseResolved: boolean = false;
    let toolStarted: boolean = false;

    const cancellableTool: ChatExtraTool = {
      definition: {
        name: "call_mcp_tool",
        description: "Calls an external MCP tool",
        inputSchema: { type: "object", properties: {} },
      },
      execute: async (
        _args: JSONObject,
        call?: ExtraToolCall | undefined,
      ): Promise<ToolCallOutcome> => {
        toolStarted = true;

        await new Promise<void>((resolve: () => void) => {
          call?.signal?.addEventListener(
            "abort",
            () => {
              abortedPromiseResolved = true;
              resolve();
            },
            { once: true },
          );
        });

        return {
          success: false,
          textForLlm: "The request was cancelled.",
          errorMessage: "The request was cancelled.",
        };
      },
    };

    executeWithLogging
      .mockResolvedValueOnce(
        buildLlmLogResponse({
          content: "",
          toolCalls: [{ id: "tc-1", name: "call_mcp_tool", arguments: {} }],
          totalTokens: 100,
          stopReason: "tool_calls",
        }) as never,
      )
      .mockResolvedValueOnce(
        buildLlmLogResponse({
          content: "Cancelled",
          totalTokens: 10,
          stopReason: "stop",
        }) as never,
      );

    const turnPromise: Promise<void> = ChatAgentRunner.runTurn(
      buildRequest([cancellableTool]),
    );

    for (let i: number = 0; i < 30 && !toolStarted; i++) {
      await Promise.resolve();
    }

    expect(toolStarted).toBe(true);
    expect(abortedPromiseResolved).toBe(false);

    // One heartbeat tick sees updated === 0 and immediately aborts the signal.
    jest.advanceTimersByTime(CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS);
    await flushMicrotasks();
    expect(abortedPromiseResolved).toBe(true);

    await turnPromise;
  });

  test("resumeTurn keeps heartbeating during approved tool calls and passes runDeadlineAtMs", async () => {
    jest.useFakeTimers();

    const pausedState: AIRunPausedState = {
      messages: [
        { role: "system", content: "sys" },
        { role: "user", content: "do it" },
        {
          role: "assistant",
          content: "",
          toolCalls: [
            {
              id: "tc-approve",
              name: "call_mcp_tool_with_approval",
              arguments: {},
            },
          ],
        },
      ],
      pendingToolCalls: [
        {
          id: "tc-approve",
          name: "call_mcp_tool_with_approval",
          arguments: {},
        },
      ],
      llmCallCount: 1,
      toolCallCount: 0,
      totalTokens: 50,
      totalCostInUSDCents: 0,
      eventSequence: 2,
      citations: [],
      widgets: [],
      toolActions: [],
      egressToolEntries: [],
      startedAtMs: Date.now() - 10_000,
      recordsSeenBeforeTurn: [],
    };

    const pausedRun: AIRun = new AIRun();
    pausedRun.status = AIRunStatus.WaitingForApproval;
    pausedRun.pausedState = pausedState;

    const { executeWithLogging, runUpdateOneBy } = installBaseSpies(pausedRun);

    /*
     * The tool's callback sets it, so it is read through an object: tsc would
     * narrow a `let` to the undefined it starts with.
     */
    const captured: { call?: ExtraToolCall | undefined } = {};
    let finishApprovedTool: (() => void) | undefined = undefined;

    const approvedTool: ChatExtraTool = {
      isMutation: true,
      alwaysAsksForApproval: true,
      definition: {
        name: "call_mcp_tool_with_approval",
        description: "Runs an approved MCP change",
        inputSchema: { type: "object", properties: {} },
      },
      execute: async (
        _args: JSONObject,
        call?: ExtraToolCall | undefined,
      ): Promise<ToolCallOutcome> => {
        captured.call = call;

        await new Promise<void>((resolve: () => void) => {
          finishApprovedTool = resolve;
        });

        return {
          success: true,
          textForLlm: "approved change succeeded",
          result: {
            dataForLlm: "approved change succeeded",
            rowCount: 1,
            citationLabel: "MCP",
            redactionCount: 0,
            isTruncated: false,
          },
        };
      },
    };

    executeWithLogging.mockResolvedValueOnce(
      buildLlmLogResponse({
        content: "Approved change completed.",
        totalTokens: 40,
        stopReason: "stop",
      }) as never,
    );

    const resumePromise: Promise<void> = ChatAgentRunner.resumeTurn(
      buildRequest([approvedTool]),
      [{ toolCallId: "tc-approve", approved: true }],
    );

    for (let i: number = 0; i < 30 && !finishApprovedTool; i++) {
      await Promise.resolve();
    }

    expect(finishApprovedTool).toBeDefined();
    expect(captured.call?.isApprovedByPerson).toBe(true);
    expect(captured.call?.runDeadlineAtMs).toBeGreaterThan(Date.now());
    expect(captured.call?.signal).toBeDefined();

    jest.advanceTimersByTime(13 * CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS);
    await flushMicrotasks();
    expect(countRunningHeartbeats(runUpdateOneBy)).toBe(13);

    finishApprovedTool!();
    await resumePromise;
  });

  test("stops the periodic heartbeat timer when a turn pauses for approval", async () => {
    jest.useFakeTimers();

    const { executeWithLogging, runUpdateOneBy } = installBaseSpies();

    const approvalTool: ChatExtraTool = {
      isMutation: true,
      alwaysAsksForApproval: true,
      definition: {
        name: "call_mcp_tool_with_approval",
        description: "Runs an approved MCP change",
        inputSchema: { type: "object", properties: {} },
      },
      execute: async (): Promise<ToolCallOutcome> => {
        return { success: true, textForLlm: "ok" };
      },
    };

    executeWithLogging.mockResolvedValueOnce(
      buildLlmLogResponse({
        content: "",
        toolCalls: [
          {
            id: "tc-pause",
            name: "call_mcp_tool_with_approval",
            arguments: {},
          },
        ],
        totalTokens: 50,
        stopReason: "tool_calls",
      }) as never,
    );

    await ChatAgentRunner.runTurn(buildRequest([approvalTool]));

    const countAtPause: number = countRunningHeartbeats(runUpdateOneBy);
    jest.advanceTimersByTime(5 * CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS);
    await flushMicrotasks();

    expect(countRunningHeartbeats(runUpdateOneBy)).toBe(countAtPause);
  });
});
