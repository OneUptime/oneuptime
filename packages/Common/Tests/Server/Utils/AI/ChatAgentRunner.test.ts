import ChatAgentRunner, {
  ChatTurnRequest,
  MAX_LLM_CALL_ERROR_LENGTH,
  applyHistoryTokenBudget,
  buildEvidenceDigest,
  buildReplayedHistoryMessage,
  sanitizeGeneratedTitle,
  summarizeShownContent,
  HistoryBudgetResult,
  ReplayedHistoryMessage,
} from "../../../../Server/Utils/AI/Chat/ChatAgentRunner";
import AIService, {
  AILogRequest,
  AILogResponse,
} from "../../../../Server/Services/AIService";
import AIConversationMessageService from "../../../../Server/Services/AIConversationMessageService";
import AIConversationService from "../../../../Server/Services/AIConversationService";
import AIRunEventService from "../../../../Server/Services/AIRunEventService";
import AIRunService from "../../../../Server/Services/AIRunService";
import AIToolbox, {
  ToolCallOutcome,
} from "../../../../Server/Utils/AI/Toolbox/Index";
import {
  CONTEXT_OVERFLOW_SHRINK_FACTOR,
  ELIDED_TOOL_RESULT_PREFIX,
  measureContextChars,
} from "../../../../Server/Utils/AI/Chat/AgentContextCompactor";
import LLMService, {
  LLMMessage,
} from "../../../../Server/Utils/LLM/LLMService";
import BadDataException from "../../../../Types/Exception/BadDataException";
import AIConversation from "../../../../Models/DatabaseModels/AIConversation";
import AIConversationMessage from "../../../../Models/DatabaseModels/AIConversationMessage";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIRunEvent from "../../../../Models/DatabaseModels/AIRunEvent";
import AIRunEventType from "../../../../Types/AI/AIRunEventType";
import AIChatMessageRole from "../../../../Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "../../../../Types/AI/AIChatMessageStatus";
import AIChatPageContextType, {
  AIChatPageContext,
} from "../../../../Types/AI/AIChatPageContext";
import AIChatPermissionMode from "../../../../Types/AI/AIChatPermissionMode";
import {
  AIResourceSubresourceKind,
  AIResourceType,
} from "../../../../Types/AI/AIResourceContext";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import {
  AIChatCitation,
  AIChatToolAction,
  AIChatToolActionStatus,
  AIChatWidget,
  AIChatWidgetType,
} from "../../../../Types/AI/AIChatTypes";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import OnCallTestPageService from "../../../../Server/Services/OnCallTestPageService";
import {
  OnCallTestPageKind,
  OnCallTestPageResult,
  OnCallTestPageStatus,
} from "../../../../Types/OnCallDutyPolicy/OnCallTestPage";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * Locks in the runner's history-replay, cancellation, page-context and title
 * behavior: evidence digests keep prior queries referable, the token budget
 * drops oldest history first (with a visible note), a cancelled run is
 * abandoned without overwriting the finalized message, the conversation's
 * subject survives later turns, and titles come from a small sanitized LLM
 * call that can never hurt the turn.
 */

// AIChatMessageStatus.Cancelled lands with the parallel cancel-endpoint change.
const CANCELLED_STATUS: AIChatMessageStatus =
  "Cancelled" as AIChatMessageStatus;

function buildCitation(data?: {
  id?: string;
  toolName?: string;
  queryArguments?: JSONObject;
  rowCount?: number;
  label?: string;
}): AIChatCitation {
  return {
    id: data?.id ?? "C1",
    toolName: data?.toolName ?? "query_incidents",
    queryArguments: data?.queryArguments ?? { incidentId: "abc" },
    rowCount: data?.rowCount ?? 5,
    label: data?.label ?? "Incidents, last 168h",
  };
}

function buildWidget(title: string): AIChatWidget {
  return {
    id: "W1",
    type: AIChatWidgetType.Table,
    title: title,
    data: {},
  };
}

function buildToolAction(title: string): AIChatToolAction {
  return {
    id: "t1",
    toolName: "create_incident",
    title: title,
    arguments: {},
    isMutation: true,
    requiresApproval: true,
    status: AIChatToolActionStatus.Executed,
  };
}

function buildHistoryMessage(data: {
  role: AIChatMessageRole;
  content?: string;
  status?: AIChatMessageStatus;
  citations?: Array<AIChatCitation>;
  widgets?: Array<AIChatWidget>;
  toolActions?: Array<AIChatToolAction>;
}): AIConversationMessage {
  const message: AIConversationMessage = new AIConversationMessage();
  message.role = data.role;
  message.contentInMarkdown = data.content ?? "";
  message.status = data.status ?? AIChatMessageStatus.Completed;
  if (data.citations) {
    message.citations = data.citations;
  }
  if (data.widgets) {
    message.widgets = data.widgets;
  }
  if (data.toolActions) {
    message.toolActions = data.toolActions;
  }
  return message;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("buildEvidenceDigest", () => {
  test("formats each citation as id tool(args) -> rows (label)", () => {
    const digest: string = buildEvidenceDigest([buildCitation()]);
    expect(digest).toBe(
      '[Evidence from this turn: C1 query_incidents({"incidentId":"abc"}) -> 5 rows (Incidents, last 168h)]',
    );
  });

  test("returns empty string when there are no citations", () => {
    expect(buildEvidenceDigest([])).toBe("");
  });

  test("clamps long query arguments to ~200 chars", () => {
    const digest: string = buildEvidenceDigest([
      buildCitation({
        queryArguments: { filter: "x".repeat(500) },
      }),
    ]);

    // 200 chars of JSON + the ellipsis, not the full 500-char filter.
    expect(digest).toContain("…");
    expect(digest.length).toBeLessThan(300);
  });

  test("caps the digest at ~1500 chars and reports omitted queries", () => {
    const citations: Array<AIChatCitation> = [];
    for (let i: number = 0; i < 30; i++) {
      citations.push(
        buildCitation({
          id: `C${i + 1}`,
          label: `Result set ${i + 1}: ${"y".repeat(120)}`,
        }),
      );
    }

    const digest: string = buildEvidenceDigest(citations);

    expect(digest.length).toBeLessThanOrEqual(1560);
    expect(digest).toMatch(/\.\.\. and \d+ more queries]$/);
  });
});

describe("summarizeShownContent", () => {
  test("prefers widget titles", () => {
    const summary: string = summarizeShownContent(
      [buildWidget("Error volume by service"), buildWidget("p95 latency")],
      [buildToolAction("Create incident: Checkout down")],
    );
    expect(summary).toBe("Error volume by service, p95 latency");
  });

  test("falls back to tool action titles when there are no widgets", () => {
    const summary: string = summarizeShownContent(
      [],
      [buildToolAction("Create incident: Checkout down")],
    );
    expect(summary).toBe("Create incident: Checkout down");
  });

  test("returns empty string when there is nothing to summarize", () => {
    expect(summarizeShownContent([], [])).toBe("");
  });
});

describe("applyHistoryTokenBudget", () => {
  function entry(content: string): ReplayedHistoryMessage {
    return { role: "user", content };
  }

  test("keeps everything when within budget", () => {
    const entries: Array<ReplayedHistoryMessage> = [
      entry("a".repeat(40)),
      entry("b".repeat(40)),
    ];

    const result: HistoryBudgetResult = applyHistoryTokenBudget(entries, 100);

    expect(result.kept).toHaveLength(2);
    expect(result.droppedCount).toBe(0);
  });

  test("drops oldest entries first and reports how many", () => {
    // 100 tokens each (400 chars / 4); budget fits only the two newest.
    const entries: Array<ReplayedHistoryMessage> = [
      entry(`old ${"a".repeat(396)}`),
      entry(`mid ${"b".repeat(396)}`),
      entry(`new ${"c".repeat(396)}`),
    ];

    const result: HistoryBudgetResult = applyHistoryTokenBudget(entries, 250);

    expect(result.droppedCount).toBe(1);
    expect(result.kept).toHaveLength(2);
    expect(result.kept[0]?.content).toContain("mid");
    expect(result.kept[1]?.content).toContain("new");
  });

  test("always keeps the newest entry even when it alone exceeds the budget", () => {
    const entries: Array<ReplayedHistoryMessage> = [entry("z".repeat(4000))];

    const result: HistoryBudgetResult = applyHistoryTokenBudget(entries, 10);

    expect(result.kept).toHaveLength(1);
    expect(result.droppedCount).toBe(0);
  });
});

describe("sanitizeGeneratedTitle", () => {
  test("strips wrapping quotes and trailing punctuation", () => {
    expect(sanitizeGeneratedTitle('"Checkout Latency Investigation."\n')).toBe(
      "Checkout Latency Investigation",
    );
  });

  test("keeps only the first non-empty line and drops Title: prefixes", () => {
    expect(
      sanitizeGeneratedTitle(
        '\nTitle: "Payment failures spike"\nHere is why I chose it...',
      ),
    ).toBe("Payment failures spike");
  });

  test("clamps to 90 chars", () => {
    const title: string = sanitizeGeneratedTitle("word ".repeat(50));
    expect(title.length).toBeLessThanOrEqual(90);
  });

  test("returns empty string when nothing usable remains", () => {
    expect(sanitizeGeneratedTitle('  "..." \n')).toBe("");
    expect(sanitizeGeneratedTitle("")).toBe("");
  });
});

describe("buildReplayedHistoryMessage", () => {
  test("replays user messages verbatim", () => {
    const replayed: ReplayedHistoryMessage | undefined =
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.User,
          content: "What broke?",
        }),
      );

    expect(replayed).toEqual({ role: "user", content: "What broke?" });
  });

  test("strips stale [C#] markers and appends the evidence digest", () => {
    const replayed: ReplayedHistoryMessage | undefined =
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "Errors spiked at 02:38 [C1].",
          citations: [buildCitation()],
        }),
      );

    expect(replayed?.content).toContain("Errors spiked at 02:38.");
    expect(replayed?.content).not.toContain("[C1]");
    expect(replayed?.content).toContain(
      'C1 query_incidents({"incidentId":"abc"}) -> 5 rows (Incidents, last 168h)',
    );
  });

  test("replays widget-only answers as a shown-content summary", () => {
    const replayed: ReplayedHistoryMessage | undefined =
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "",
          citations: [buildCitation()],
          widgets: [buildWidget("Error volume by service")],
        }),
      );

    expect(replayed?.content).toContain(
      "[Showed the user: Error volume by service]",
    );
    expect(replayed?.content).toContain("C1 query_incidents(");
  });

  test("skips in-flight and errored assistant rows but replays cancelled ones", () => {
    expect(
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "still thinking",
          status: AIChatMessageStatus.InProgress,
        }),
      ),
    ).toBeUndefined();

    expect(
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "",
          status: AIChatMessageStatus.Error,
        }),
      ),
    ).toBeUndefined();

    /*
     * A cancelled turn's contentInMarkdown is the server's finalizer text,
     * not assistant prose — it replays as a neutral stop marker so the model
     * never imitates or apologizes for "Stopped by user.".
     */
    const cancelled: ReplayedHistoryMessage | undefined =
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "Stopped by user.",
          status: CANCELLED_STATUS,
        }),
      );
    expect(cancelled?.content).toContain(
      "[The user stopped this answer before it finished.]",
    );
    expect(cancelled?.content).not.toContain("Stopped by user.");
  });

  test("skips assistant rows with nothing at all to replay", () => {
    expect(
      buildReplayedHistoryMessage(
        buildHistoryMessage({
          role: AIChatMessageRole.Assistant,
          content: "",
        }),
      ),
    ).toBeUndefined();
  });
});

/*
 * ---------------------------------------------------------------------------
 * runTurn service-spy tests
 * ---------------------------------------------------------------------------
 */

const INCIDENT_ID: string = "0b6ff65a-71a1-40b0-8b9c-6c11f5f6a123";

function buildRequest(data?: {
  pageContext?: AIChatPageContext | null | undefined;
}): ChatTurnRequest {
  return {
    projectId: ObjectID.generate(),
    userId: ObjectID.generate(),
    conversationId: ObjectID.generate(),
    assistantMessageId: ObjectID.generate(),
    aiRunId: ObjectID.generate(),
    permissionMode: AIChatPermissionMode.ReadOnly,
    pageContext: data?.pageContext,
    props: { userId: ObjectID.generate() },
  };
}

function buildRun(status: AIRunStatus): AIRun {
  const run: AIRun = new AIRun();
  run.status = status;
  return run;
}

function chatResponse(
  content: string,
  stopReason?: string,
  reasoning?: { startedInsideReasoning: boolean },
): AILogResponse {
  return {
    content: content,
    toolCalls: undefined,
    stopReason: stopReason,
    ...(reasoning ? { reasoning } : {}),
    llmLog: { totalTokens: 10, costInUSDCents: 1 },
  } as unknown as AILogResponse;
}

// Let fire-and-forget chains (title generation) settle.
async function flushAsync(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }
}

interface RunnerSpies {
  executeWithLogging: jest.SpyInstance;
  conversationFindOneById: jest.SpyInstance;
  conversationUpdateOneById: jest.SpyInstance;
  messageFindBy: jest.SpyInstance;
  messageCountBy: jest.SpyInstance;
  messageFindOneBy: jest.SpyInstance;
  messageUpdateOneBy: jest.SpyInstance;
  runFindOneById: jest.SpyInstance;
  runUpdateOneBy: jest.SpyInstance;
}

function installRunnerSpies(data: {
  runStatus?: AIRunStatus;
  history?: Array<AIConversationMessage>;
  historyCount?: number;
  titleCount?: number;
  conversation?: AIConversation;
}): RunnerSpies {
  jest.spyOn(AIRunEventService, "create").mockResolvedValue({} as never);
  jest.spyOn(AIRunService, "updateOneById").mockResolvedValue(1 as never);

  const runFindOneById: jest.SpyInstance = jest
    .spyOn(AIRunService, "findOneById")
    .mockResolvedValue(
      buildRun(data.runStatus ?? AIRunStatus.Running) as never,
    );

  const runUpdateOneBy: jest.SpyInstance = jest
    .spyOn(AIRunService, "updateOneBy")
    .mockResolvedValue(1 as never);

  const messageFindBy: jest.SpyInstance = jest
    .spyOn(AIConversationMessageService, "findBy")
    .mockResolvedValue((data.history ?? []) as never);

  const messageCountBy: jest.SpyInstance = jest
    .spyOn(AIConversationMessageService, "countBy")
    .mockResolvedValueOnce(
      new PositiveNumber(
        data.historyCount ?? (data.history ?? []).length,
      ) as never,
    )
    .mockResolvedValue(
      new PositiveNumber(
        data.titleCount ?? data.historyCount ?? (data.history ?? []).length,
      ) as never,
    );

  const messageFindOneBy: jest.SpyInstance = jest
    .spyOn(AIConversationMessageService, "findOneBy")
    .mockResolvedValue(null as never);

  const messageUpdateOneBy: jest.SpyInstance = jest
    .spyOn(AIConversationMessageService, "updateOneBy")
    .mockResolvedValue(1 as never);

  const conversationFindOneById: jest.SpyInstance = jest
    .spyOn(AIConversationService, "findOneById")
    .mockResolvedValue((data.conversation ?? new AIConversation()) as never);

  const conversationUpdateOneById: jest.SpyInstance = jest
    .spyOn(AIConversationService, "updateOneById")
    .mockResolvedValue(1 as never);

  const executeWithLogging: jest.SpyInstance = jest
    .spyOn(AIService, "executeWithLogging")
    .mockResolvedValue(chatResponse("All good.") as never);

  return {
    executeWithLogging,
    conversationFindOneById,
    conversationUpdateOneById,
    messageFindBy,
    messageCountBy,
    messageFindOneBy,
    messageUpdateOneBy,
    runFindOneById,
    runUpdateOneBy,
  };
}

function findCallWithDataKey(
  spy: jest.SpyInstance,
  key: string,
): JSONObject | undefined {
  for (const call of spy.mock.calls) {
    const arg: { data?: JSONObject } | undefined = call[0] as
      | { data?: JSONObject }
      | undefined;
    if (arg?.data && (arg.data as JSONObject)[key] !== undefined) {
      return arg.data as JSONObject;
    }
  }
  return undefined;
}

describe("ChatAgentRunner.runTurn — cooperative cancellation", () => {
  test("abandons a cancelled run without calling the LLM or overwriting the message", async () => {
    const spies: RunnerSpies = installRunnerSpies({
      runStatus: AIRunStatus.Cancelled,
    });

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).not.toHaveBeenCalled();
    // The cancel endpoint owns the message and run: no finalizing writes here.
    expect(spies.messageUpdateOneBy).not.toHaveBeenCalled();
    expect(spies.runUpdateOneBy).not.toHaveBeenCalled();
    expect(spies.conversationUpdateOneById).not.toHaveBeenCalled();
  });
});

describe("ChatAgentRunner.runTurn — page context persistence", () => {
  test("persists a newly selected pod and reuses its full identity on the next turn", async () => {
    const conversation: AIConversation = new AIConversation();
    conversation.pageContext = {
      type: AIChatPageContextType.Resource,
      resourceType: AIResourceType.KubernetesCluster,
      entityId: INCIDENT_ID,
      subresource: {
        kind: AIResourceSubresourceKind.Pod,
        key: "checkout-old",
        namespace: "payments",
      },
    };
    const pageContext: AIChatPageContext = {
      type: AIChatPageContextType.Resource,
      resourceType: AIResourceType.KubernetesCluster,
      entityId: INCIDENT_ID,
      entityTitle: "Production / pod: checkout-current",
      subresource: {
        kind: AIResourceSubresourceKind.Pod,
        key: "checkout-current",
        namespace: "payments",
      },
    };
    const spies: RunnerSpies = installRunnerSpies({
      conversation,
      titleCount: 5,
    });
    /*
     * Keep the mocked database read consistent with writes the real runner
     * actually makes. Without a persistence write the next turn sees the old pod.
     */
    spies.conversationUpdateOneById.mockImplementation(
      async (update: { data?: JSONObject }): Promise<number> => {
        if (update.data?.["pageContext"] !== undefined) {
          conversation.pageContext = update.data[
            "pageContext"
          ] as unknown as AIChatPageContext;
        }
        return 1;
      },
    );

    const request: ChatTurnRequest = buildRequest({ pageContext });
    await ChatAgentRunner.runTurn(request);
    await flushAsync();

    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "pageContext"),
    ).toEqual({ pageContext });
    const firstPrompt: string = (
      spies.executeWithLogging.mock.calls[0]?.[0] as AILogRequest
    ).messages[0]!.content;
    expect(firstPrompt).toContain(JSON.stringify(pageContext.subresource));

    spies.executeWithLogging.mockClear();
    spies.conversationUpdateOneById.mockClear();
    await ChatAgentRunner.runTurn({
      ...request,
      assistantMessageId: ObjectID.generate(),
      aiRunId: ObjectID.generate(),
      pageContext: undefined,
    });
    await flushAsync();

    const nextPrompt: string = (
      spies.executeWithLogging.mock.calls[0]?.[0] as AILogRequest
    ).messages[0]!.content;
    expect(nextPrompt).toContain('"resourceType":"KubernetesCluster"');
    expect(nextPrompt).toContain(`"resourceId":"${INCIDENT_ID}"`);
    expect(nextPrompt).toContain(JSON.stringify(pageContext.subresource));
    expect(nextPrompt).not.toContain("checkout-old");
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "pageContext"),
    ).toBeUndefined();
  });

  test("explicitly detaching clears the saved subject and omits it from the prompt", async () => {
    const conversation: AIConversation = new AIConversation();
    conversation.pageContext = {
      type: AIChatPageContextType.RumApplication,
      entityId: INCIDENT_ID,
      entityTitle: "Checkout browser",
    };
    const spies: RunnerSpies = installRunnerSpies({
      conversation,
      titleCount: 5,
    });

    await ChatAgentRunner.runTurn(buildRequest({ pageContext: null }));
    await flushAsync();

    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "pageContext"),
    ).toEqual({ pageContext: null });
    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    expect(llmRequest.messages[0]?.content).not.toContain(
      "## Current page context",
    );
    expect(llmRequest.messages[0]?.content).not.toContain(INCIDENT_ID);
  });

  test("a RUM application replaces the previous module as the conversation subject", async () => {
    const conversation: AIConversation = new AIConversation();
    conversation.pageContext = { type: AIChatPageContextType.MonitorsList };
    const spies: RunnerSpies = installRunnerSpies({
      conversation,
      titleCount: 5,
    });
    const pageContext: AIChatPageContext = {
      type: AIChatPageContextType.RumApplication,
      entityId: INCIDENT_ID,
      entityTitle: "Checkout browser",
    };

    await ChatAgentRunner.runTurn(buildRequest({ pageContext }));
    await flushAsync();

    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "pageContext"),
    ).toEqual({ pageContext });
    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    expect(llmRequest.messages[0]?.content).toContain(
      `rumApplicationId="${INCIDENT_ID}"`,
    );
    expect(llmRequest.messages[0]?.content).toContain("query_rum_web_vitals");
    expect(llmRequest.messages[0]?.content).not.toContain(
      "browsing the monitors list",
    );
  });

  test("persists a fresh page context on the conversation and folds it into the prompt", async () => {
    const pageContext: AIChatPageContext = {
      type: AIChatPageContextType.Incident,
      entityId: INCIDENT_ID,
      entityTitle: "Checkout down",
    };

    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    await ChatAgentRunner.runTurn(buildRequest({ pageContext }));
    await flushAsync();

    // Persisted as the conversation's subject (it had none).
    const persisted: JSONObject | undefined = findCallWithDataKey(
      spies.conversationUpdateOneById,
      "pageContext",
    );
    expect(persisted).toBeDefined();
    expect(persisted?.["pageContext"]).toEqual(pageContext);

    // Folded into the system prompt.
    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    expect(llmRequest.messages[0]?.content).toContain(
      `incidentId="${INCIDENT_ID}"`,
    );
    expect(llmRequest.messages[0]?.content).toContain('titled "Checkout down"');
  });

  test("falls back to the persisted subject when the turn carries no page context", async () => {
    const conversation: AIConversation = new AIConversation();
    conversation.pageContext = {
      type: AIChatPageContextType.Incident,
      entityId: INCIDENT_ID,
      entityTitle: "DB outage",
    };

    const spies: RunnerSpies = installRunnerSpies({
      conversation,
      titleCount: 5,
    });

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    expect(llmRequest.messages[0]?.content).toContain(
      `incidentId="${INCIDENT_ID}"`,
    );
    expect(llmRequest.messages[0]?.content).toContain('titled "DB outage"');

    // Nothing re-persisted: the subject was already pinned.
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "pageContext"),
    ).toBeUndefined();
  });
});

describe("ChatAgentRunner.runTurn — history replay", () => {
  test("replays digests, widget-only summaries and an omitted-history note", async () => {
    // Newest first, exactly as the Descending findBy returns them.
    const history: Array<AIConversationMessage> = [
      buildHistoryMessage({
        role: AIChatMessageRole.User,
        content: "What happened?",
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.Assistant,
        content: "",
        widgets: [buildWidget("Error volume by service")],
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.Assistant,
        content: "Errors spiked at 02:38 [C1].",
        citations: [buildCitation()],
      }),
    ];

    const spies: RunnerSpies = installRunnerSpies({
      history,
      historyCount: 23,
      titleCount: 23,
    });

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    const contents: Array<string> = llmRequest.messages.map(
      (message: { content: string }) => {
        return message.content;
      },
    );

    // 20 of the 23 rows never made it past the fetch cap.
    expect(contents[1]).toBe(
      "[Note: 20 earlier messages in this conversation were omitted for length.]",
    );

    // Prior evidence is replayed as a digest, with stale markers stripped.
    expect(contents[2]).toContain("Errors spiked at 02:38.");
    expect(contents[2]).not.toContain("[C1]");
    expect(contents[2]).toContain(
      'C1 query_incidents({"incidentId":"abc"}) -> 5 rows (Incidents, last 168h)',
    );

    // The widget-only answer no longer vanishes.
    expect(contents[3]).toContain("[Showed the user: Error volume by service]");

    expect(contents[4]).toBe("What happened?");

    // A long conversation gets no generated title.
    expect(spies.executeWithLogging).toHaveBeenCalledTimes(1);
  });

  /*
   * #7249: a test page sent from an answer is kept on it, and the next
   * turn's model reads what became of it - read now, as the person asking,
   * after that answer's own words - so "did the test page reach Ana?" is
   * answered from it.
   */
  test("an answer a test page was sent from ends with what became of it, read as the person asking", async () => {
    const runId: string = "72490000-0000-4000-8000-0000000000aa";
    const history: Array<AIConversationMessage> = [
      buildHistoryMessage({
        role: AIChatMessageRole.User,
        content: "Did the test page reach Ana?",
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.Assistant,
        content: "Set up: the monitor and who is paged.",
        widgets: [
          {
            id: "W1",
            type: AIChatWidgetType.ResourceCard,
            title: "Created",
            data: {
              heading: "Default on-call policy",
              testPage: {
                kind: "policy",
                policyId: "72490000-0000-4000-8000-0000000000bb",
                sent: {
                  executionLogId: runId,
                  sentAt: "2026-11-19T10:15:00.000Z",
                },
              },
            },
          },
        ],
      }),
    ];

    const spies: RunnerSpies = installRunnerSpies({ history, titleCount: 5 });
    const request: ChatTurnRequest = buildRequest();
    const getResult: jest.SpyInstance = jest
      .spyOn(OnCallTestPageService, "getResult")
      .mockResolvedValue({
        executionLogId: runId,
        kind: OnCallTestPageKind.Policy,
        policyId: "72490000-0000-4000-8000-0000000000bb",
        policyName: "Default on-call policy",
        recordKind: "Incident",
        severityName: "Critical",
        walksEscalation: false,
        status: OnCallTestPageStatus.Acknowledged,
        statusMessage: "",
        startedAt: "2026-11-19T10:15:00.000Z",
        endsAt: "2026-11-19T10:45:00.000Z",
        acknowledgedByName: "Ana",
        acknowledgedChannel: "SMS",
        acknowledgedAfterSeconds: 42,
        steps: [],
      } as unknown as OnCallTestPageResult);

    await ChatAgentRunner.runTurn(request);
    await flushAsync();

    expect(getResult).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: request.projectId,
        props: request.props,
      }),
    );
    expect(
      (
        getResult.mock.calls[0]?.[0] as { executionLogId: ObjectID }
      ).executionLogId.toString(),
    ).toBe(runId);

    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    const answer: string =
      llmRequest.messages.find((message: { content: string }): boolean => {
        return message.content.startsWith("Set up:");
      })?.content || "";

    expect(answer).toContain("[A test page was sent from this answer.");
    expect(answer).toContain("status=Acknowledged");
    expect(answer).toContain("acknowledgedBy=Ana");
    expect(answer).toContain("acknowledgedAfterSeconds=42");
    // After the answer's own words.
    expect(answer.indexOf("Set up:")).toBeLessThan(
      answer.indexOf("[A test page was sent"),
    );
  });

  /*
   * Issue #11255: an answer saved before replies were read for reasoning
   * holds the model's - a stray "</think>", or the whole of it - and the
   * model is never fed that as something it said.
   */
  test("an answer saved with the model's reasoning in it replays without it", async () => {
    const history: Array<AIConversationMessage> = [
      buildHistoryMessage({
        role: AIChatMessageRole.User,
        content: "And what should we do now?",
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.Assistant,
        content:
          "Okay, the user wants the cause. The deploy came first.\n</think>\n\nThe deploy at 02:38 is the cause [C1].",
        citations: [buildCitation()],
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.Assistant,
        content: "</think>I now have a comprehensive picture of this incident.",
      }),
      buildHistoryMessage({
        role: AIChatMessageRole.User,
        content: "Why do you think <think> tags show up?",
      }),
    ];

    const spies: RunnerSpies = installRunnerSpies({ history, titleCount: 5 });

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const llmRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[0]?.[0] as AILogRequest;
    const contents: Array<string> = llmRequest.messages.map(
      (message: { content: string }) => {
        return message.content;
      },
    );

    // The person's own words are never read for reasoning.
    expect(contents).toContain("Why do you think <think> tags show up?");
    expect(contents).toContain(
      "I now have a comprehensive picture of this incident.",
    );

    const replayedAnswer: string =
      contents.find((content: string): boolean => {
        return content.startsWith("The deploy at 02:38");
      }) || "";

    expect(replayedAnswer).toContain("The deploy at 02:38 is the cause.");
    expect(replayedAnswer).toContain("C1 query_incidents");

    for (const content of contents.slice(1)) {
      expect(content).not.toContain("</think>");
      expect(content).not.toContain("The deploy came first.");
    }
  });
});

/*
 * Issue #11255: a model whose chat template opens its reasoning
 * (DeepSeek-R1, QwQ, Qwen3's thinking models) and thinks for longer than the
 * output limit writes a first reply that is all reasoning, with no tag in
 * it. The continuation that reaches "</think>" says so, and the answer is
 * what came after it.
 */
describe("ChatAgentRunner.runTurn — an answer finished in parts, from a model that thinks out loud", () => {
  const replyWithReasoning: (data: {
    content: string;
    stopReason: string;
    startedInsideReasoning: boolean;
  }) => AILogResponse = (data: {
    content: string;
    stopReason: string;
    startedInsideReasoning: boolean;
  }): AILogResponse => {
    return {
      ...chatResponse(data.content, data.stopReason),
      reasoning: { startedInsideReasoning: data.startedInsideReasoning },
    } as AILogResponse;
  };

  test("a first reply cut off inside its reasoning is not part of the answer", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    spies.executeWithLogging
      .mockResolvedValueOnce(
        chatResponse(
          "Okay, so the user wants the most likely root cause. The deploy at 02:38",
          "length",
        ) as never,
      )
      .mockResolvedValueOnce(
        replyWithReasoning({
          content: "The deploy at 02:38 is the most likely root cause.",
          stopReason: "stop",
          startedInsideReasoning: true,
        }) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );

    expect(finalized?.["contentInMarkdown"]).toBe(
      "The deploy at 02:38 is the most likely root cause.",
    );

    // The model was given its own reply to go on from, as it wrote it.
    const continuation: AILogRequest = spies.executeWithLogging.mock
      .calls[1]?.[0] as AILogRequest;
    const lastTwo: Array<{ role: string; content: string }> =
      continuation.messages.slice(-2) as Array<{
        role: string;
        content: string;
      }>;

    expect(lastTwo[0]).toEqual({
      role: "assistant",
      content:
        "Okay, so the user wants the most likely root cause. The deploy at 02:38",
    });
    expect(lastTwo[1]?.role).toBe("user");
  });

  test("an answer cut off after its reasoning keeps both parts", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    spies.executeWithLogging
      .mockResolvedValueOnce(
        replyWithReasoning({
          content: "The deploy at 02:38",
          stopReason: "length",
          startedInsideReasoning: true,
        }) as never,
      )
      .mockResolvedValueOnce(
        replyWithReasoning({
          content: " exhausted the connection pool.",
          stopReason: "stop",
          startedInsideReasoning: true,
        }) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );

    expect(finalized?.["contentInMarkdown"]).toBe(
      "The deploy at 02:38 exhausted the connection pool.",
    );
  });

  test("a model with no reasoning has its parts joined as before", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    spies.executeWithLogging
      .mockResolvedValueOnce(
        chatResponse("The deploy at 02:38", "length") as never,
      )
      .mockResolvedValueOnce(
        chatResponse(" exhausted the connection pool.", "stop") as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );

    expect(finalized?.["contentInMarkdown"]).toBe(
      "The deploy at 02:38 exhausted the connection pool.",
    );
  });
});

describe("ChatAgentRunner.runTurn — output truncation notice", () => {
  test("appends a visible truncation marker when stopReason is length", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });
    spies.executeWithLogging.mockResolvedValue(
      chatResponse("Partial answer", "length") as never,
    );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );
    expect(finalized?.["contentInMarkdown"]).toBe(
      "Partial answer\n\n_[Answer truncated by the output token limit.]_",
    );
  });
});

describe("ChatAgentRunner.runTurn — conversation titles", () => {
  test("names the conversation after the first exchange via a small sanitized LLM call", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(
        chatResponse("Checkout is failing because of X.") as never,
      )
      .mockResolvedValueOnce(
        chatResponse('"Checkout Failure Investigation."\n') as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(2);

    const titleRequest: AILogRequest = spies.executeWithLogging.mock
      .calls[1]?.[0] as AILogRequest;
    expect(titleRequest.feature).toBe("Chat Title");
    expect(titleRequest.maxTokens).toBe(100);
    expect(titleRequest.storeContentPreviews).toBe(false);
    expect(
      titleRequest.messages.find((message: { content: string }) => {
        return message.content.includes("Why is checkout failing?");
      }),
    ).toBeDefined();

    const titleUpdate: JSONObject | undefined = findCallWithDataKey(
      spies.conversationUpdateOneById,
      "title",
    );
    expect(titleUpdate?.["title"]).toBe("Checkout Failure Investigation");
  });

  /*
   * Issue #11255: a model whose template opens its reasoning spends the
   * title's small output limit thinking, and its cut-off reply has no tag
   * that says so: it is no title, and the conversation keeps its name.
   */
  test("a title reply the output limit cut off is no title", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(chatResponse("Checkout is failing.") as never)
      .mockResolvedValueOnce(
        chatResponse(
          "Okay, the user wants a title for a conversation about checkout failing. Let me think of",
          "length",
        ) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(2);
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "title"),
    ).toBeUndefined();
  });

  test("a title reply cut off while reasoning is retried once with room to think (#11446)", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(chatResponse("Checkout is failing.") as never)
      .mockResolvedValueOnce(
        chatResponse("", "length", { startedInsideReasoning: false }) as never,
      )
      .mockResolvedValueOnce(
        chatResponse("Checkout Failure Investigation", "stop", {
          startedInsideReasoning: false,
        }) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(3);
    const retryCall: JSONObject = spies.executeWithLogging.mock
      .calls[2]![0] as JSONObject;
    expect(retryCall["maxTokens"]).toBe(100 + LLMService.THINKING_ROOM_TOKENS);
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "title")?.["title"],
    ).toBe("Checkout Failure Investigation");
  });

  test("a title retry that still hits the output limit is dropped (#11446)", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(chatResponse("Checkout is failing.") as never)
      .mockResolvedValueOnce(
        chatResponse("", "length", { startedInsideReasoning: false }) as never,
      )
      .mockResolvedValueOnce(
        chatResponse("", "length", { startedInsideReasoning: false }) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(3);
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "title"),
    ).toBeUndefined();
  });

  test("a title failure never affects the finished turn", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(chatResponse("Answer.") as never)
      .mockRejectedValueOnce(new Error("provider exploded") as never);

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    // The turn itself finalized normally (message completed, run completed).
    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );
    expect(finalized?.["contentInMarkdown"]).toBe("Answer.");
    expect(
      findCallWithDataKey(spies.conversationUpdateOneById, "title"),
    ).toBeUndefined();
  });
});

/*
 * Issue #5073: a turn's tokens - the "N tokens" under an Ask AI answer and
 * the AIRun row - count each call as OneUptime counts it (AiTokenCount): a
 * token read from the provider's prompt cache is a tenth of a token, a token
 * written to it one and a quarter, as in the AI Logs and the daily limits.
 */
describe("ChatAgentRunner.runTurn — a turn's tokens are counted by what they cost", () => {
  function cachedResponse(data: {
    content: string;
    stopReason?: string;
    llmLog: JSONObject;
  }): AILogResponse {
    return {
      content: data.content,
      toolCalls: undefined,
      stopReason: data.stopReason,
      llmLog: data.llmLog,
    } as unknown as AILogResponse;
  }

  test("an answer finished in a second call counts both calls as counted, and their cost as billed", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    spies.executeWithLogging
      .mockResolvedValueOnce(
        cachedResponse({
          content: "Checkout is failing because",
          stopReason: "length",
          // 28,496 tokens, 20,654 of them read from the cache: 9,908 counted.
          llmLog: {
            totalTokens: 28_496,
            cachedInputTokens: 20_654,
            cacheCreationTokens: 0,
            costInUSDCents: 5,
          },
        }) as never,
      )
      .mockResolvedValueOnce(
        cachedResponse({
          content: " the payments database refuses connections.",
          stopReason: "stop",
          // 1,000 tokens, 800 of them written to the cache: 1,200 counted.
          llmLog: {
            totalTokens: 1_000,
            cachedInputTokens: 0,
            cacheCreationTokens: 800,
            costInUSDCents: 1,
          },
        }) as never,
      );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(2);

    const completed: JSONObject | undefined = findCallWithDataKey(
      spies.runUpdateOneBy,
      "totalTokens",
    );

    expect(completed).toBeDefined();
    expect(completed!["totalTokens"]).toBe(9_908 + 1_200);
    expect(completed!["totalCostInUSDCents"]).toBe(6);
  });

  test("calls that used no cache count every token, as before", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(1);
    expect(
      findCallWithDataKey(spies.runUpdateOneBy, "totalTokens")!["totalTokens"],
    ).toBe(10);
  });
});

describe("ChatAgentRunner.runTurn — one chat is one conversation in OneUptime's own telemetry", () => {
  test("every call of a turn, the title's included, names the chat's conversation", async () => {
    const firstUserMessage: AIConversationMessage = buildHistoryMessage({
      role: AIChatMessageRole.User,
      content: "Why is checkout failing?",
    });

    const spies: RunnerSpies = installRunnerSpies({
      history: [firstUserMessage],
      historyCount: 2,
      titleCount: 2,
    });

    spies.messageFindOneBy.mockResolvedValue(firstUserMessage as never);
    spies.executeWithLogging
      .mockResolvedValueOnce(
        chatResponse("Checkout is failing because of X.") as never,
      )
      .mockResolvedValueOnce(chatResponse("Checkout Failure") as never);

    const request: ChatTurnRequest = buildRequest();

    await ChatAgentRunner.runTurn(request);
    await flushAsync();

    expect(spies.executeWithLogging).toHaveBeenCalledTimes(2);

    for (const call of spies.executeWithLogging.mock.calls) {
      const llmRequest: AILogRequest = call[0] as AILogRequest;

      expect(llmRequest.conversationId?.toString()).toBe(
        request.conversationId.toString(),
      );
      expect(llmRequest.aiRunId?.toString()).toBe(request.aiRunId.toString());
    }
  });

  test("the next turn of the chat - a run of its own - is the same conversation", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });
    const firstTurn: ChatTurnRequest = buildRequest();
    const nextTurn: ChatTurnRequest = {
      ...buildRequest(),
      projectId: firstTurn.projectId,
      userId: firstTurn.userId,
      conversationId: firstTurn.conversationId,
    };

    await ChatAgentRunner.runTurn(firstTurn);
    await ChatAgentRunner.runTurn(nextTurn);
    await flushAsync();

    const requests: Array<AILogRequest> =
      spies.executeWithLogging.mock.calls.map((call: Array<unknown>) => {
        return call[0] as AILogRequest;
      });

    expect(requests).toHaveLength(2);
    expect(requests[0]!.aiRunId?.toString()).not.toBe(
      requests[1]!.aiRunId?.toString(),
    );
    expect(requests[0]!.conversationId?.toString()).toBe(
      firstTurn.conversationId.toString(),
    );
    expect(requests[1]!.conversationId?.toString()).toBe(
      firstTurn.conversationId.toString(),
    );
  });
});

/*
 * Issue #6488: a model call of an Ask AI turn that fails for good (after
 * LLMService's own retries) says so in the turn's activity, as an
 * investigation's does: its LlmCallStarted is closed by an LlmCallFailed
 * that keeps the provider's words, so the call's "Thinking" ends, failed,
 * instead of spinning until the turn's error notice replaces it.
 */
describe("ChatAgentRunner.runTurn — a model call that fails says so in the activity", () => {
  function emittedEvents(spy: jest.SpyInstance): Array<AIRunEvent> {
    return spy.mock.calls.map((call: Array<unknown>): AIRunEvent => {
      return (call[0] as { data: AIRunEvent }).data;
    });
  }

  test("writes one LlmCallFailed after its LlmCallStarted, with the provider's message, and the turn fails as before", async () => {
    const spies: RunnerSpies = installRunnerSpies({});
    const eventCreate: jest.SpyInstance = jest
      .spyOn(AIRunEventService, "create")
      .mockResolvedValue({} as never);
    spies.executeWithLogging.mockRejectedValue(
      new Error(
        "OpenAICompatible API request failed: 503 upstream connect error",
      ) as never,
    );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const events: Array<AIRunEvent> = emittedEvents(eventCreate);
    const types: Array<AIRunEventType | undefined> = events.map(
      (event: AIRunEvent): AIRunEventType | undefined => {
        return event.eventType;
      },
    );

    expect(
      types.filter((type: AIRunEventType | undefined): boolean => {
        return type === AIRunEventType.LlmCallFailed;
      }),
    ).toHaveLength(1);
    expect(types.indexOf(AIRunEventType.LlmCallFailed)).toBe(
      types.indexOf(AIRunEventType.LlmCallStarted) + 1,
    );

    const failed: AIRunEvent = events.find((event: AIRunEvent): boolean => {
      return event.eventType === AIRunEventType.LlmCallFailed;
    })!;
    expect(failed.resultSummary?.errorMessage).toBe(
      "OpenAICompatible API request failed: 503 upstream connect error",
    );
    // Sequenced before the turn's own RunFailed, which comes last.
    expect(types[types.length - 1]).toBe(AIRunEventType.RunFailed);

    // The turn still fails, with the provider's words on its notice.
    const errored: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "errorMessage",
    );
    expect(errored?.["status"]).toBe(AIChatMessageStatus.Error);
    expect(errored?.["errorMessage"]).toBe(
      "OpenAICompatible API request failed: 503 upstream connect error",
    );
  });

  test("keeps no more of a long provider error than an investigation's step does", async () => {
    const spies: RunnerSpies = installRunnerSpies({});
    const eventCreate: jest.SpyInstance = jest
      .spyOn(AIRunEventService, "create")
      .mockResolvedValue({} as never);
    spies.executeWithLogging.mockRejectedValue(
      new Error(`Provider error: ${"x".repeat(5000)}`) as never,
    );

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    const failed: AIRunEvent | undefined = emittedEvents(eventCreate).find(
      (event: AIRunEvent): boolean => {
        return event.eventType === AIRunEventType.LlmCallFailed;
      },
    );
    expect(failed?.resultSummary?.errorMessage).toHaveLength(
      MAX_LLM_CALL_ERROR_LENGTH,
    );
    expect(MAX_LLM_CALL_ERROR_LENGTH).toBe(400);
  });

  test("a call that answers writes no LlmCallFailed", async () => {
    installRunnerSpies({});
    const eventCreate: jest.SpyInstance = jest
      .spyOn(AIRunEventService, "create")
      .mockResolvedValue({} as never);

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(
      emittedEvents(eventCreate).map(
        (event: AIRunEvent): AIRunEventType | undefined => {
          return event.eventType;
        },
      ),
    ).not.toContain(AIRunEventType.LlmCallFailed);
  });
});

describe("ChatAgentRunner.runTurn — context overflow", () => {
  test("a model with a smaller window rejects the transcript; the turn compacts, retries and keeps going", async () => {
    const spies: RunnerSpies = installRunnerSpies({ titleCount: 5 });
    const rows: string = "x".repeat(20_000);
    jest.spyOn(AIToolbox, "executeTool").mockResolvedValue({
      success: true,
      textForLlm: rows,
      result: {
        dataForLlm: rows,
        rowCount: 1,
        citationLabel: "rows",
        redactionCount: 0,
        isTruncated: false,
      },
    } as ToolCallOutcome as never);

    const toolCall: (index: number) => AILogResponse = (
      index: number,
    ): AILogResponse => {
      return {
        content: "",
        stopReason: "tool_use",
        toolCalls: [{ id: `call-${index}`, name: "query_logs", arguments: {} }],
        llmLog: { totalTokens: 10, costInUSDCents: 1 },
      } as unknown as AILogResponse;
    };
    const script: Array<AILogResponse | Error> = [
      toolCall(0),
      toolCall(1),
      toolCall(2),
      toolCall(3),
      new BadDataException(
        "OpenAICompatible API error: the model's context length is only 65536 tokens, resulting in a maximum input length of 57344 tokens.",
      ),
      toolCall(4),
      chatResponse("All good."),
    ];

    // The loop compacts its transcript in place: snapshot what each call sent.
    const sentToolResults: Array<Array<string>> = [];
    const sentChars: Array<number> = [];
    spies.executeWithLogging.mockImplementation((async (
      aiRequest: AILogRequest,
    ): Promise<AILogResponse> => {
      sentToolResults.push(
        aiRequest.messages
          .filter((message: LLMMessage) => {
            return message.role === "tool";
          })
          .map((message: LLMMessage) => {
            return message.content;
          }),
      );
      sentChars.push(measureContextChars(aiRequest.messages));
      const next: AILogResponse | Error = script[sentToolResults.length - 1]!;
      if (next instanceof Error) {
        throw next;
      }
      return next;
    }) as never);

    await ChatAgentRunner.runTurn(buildRequest());
    await flushAsync();

    expect(sentToolResults).toHaveLength(7);
    // Nothing was elided until the model rejected the transcript.
    expect(
      sentToolResults[4]!.some((content: string) => {
        return content.startsWith(ELIDED_TOOL_RESULT_PREFIX);
      }),
    ).toBe(false);
    // The retry resends the same step with the oldest result elided.
    expect(sentToolResults[5]).toHaveLength(4);
    expect(sentToolResults[5]![0]!.startsWith(ELIDED_TOOL_RESULT_PREFIX)).toBe(
      true,
    );
    expect(sentToolResults[5]![3]).toContain(rows);

    /*
     * The lowered budget holds for the rest of the turn: one more 20k result
     * on top of the retry would exceed it without further elision.
     */
    const lowered: number = Math.floor(
      sentChars[4]! * CONTEXT_OVERFLOW_SHRINK_FACTOR,
    );
    expect(sentToolResults[6]).toHaveLength(5);
    expect(sentToolResults[6]![4]).toContain(rows);
    expect(sentChars[6]!).toBeLessThanOrEqual(lowered);

    const finalized: JSONObject | undefined = findCallWithDataKey(
      spies.messageUpdateOneBy,
      "contentInMarkdown",
    );
    expect(finalized?.["contentInMarkdown"]).toBe("All good.");
  });
});
