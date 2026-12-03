import ObservabilityAssistant, {
  ObservabilityAssistantRequest,
  ObservabilityAssistantResult,
} from "../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import AIService, {
  AILogResponse,
} from "../../../../Server/Services/AIService";
import AIToolbox, {
  ToolCallOutcome,
} from "../../../../Server/Utils/AI/Toolbox/Index";
import { LLMMessage } from "../../../../Server/Utils/LLM/LLMService";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * What a run learns while its model works (#12573): an alert investigation
 * covers the alerts of other series that join it as it goes, and names them
 * to the model before its next step (CoveredSeriesBriefing). The agent loop
 * asks its owner before each model call (getNewContext) and hands the model
 * what is new: with the question or a wrap-up instruction when the call ends
 * with one, else in a message of its own after the tool results.
 */

function response(data: {
  content?: string;
  toolCalls?: Array<{
    id: string;
    name: string;
    arguments: Record<string, unknown>;
  }>;
  stopReason?: string;
}): AILogResponse {
  return {
    content: data.content ?? "",
    toolCalls: data.toolCalls,
    stopReason: data.stopReason ?? (data.toolCalls ? "tool_use" : "end_turn"),
    llmLog: {
      totalTokens: 10,
      llmProviderName: "Test",
      modelName: "test-model",
    },
  } as unknown as AILogResponse;
}

function outcome(text: string): ToolCallOutcome {
  return {
    success: true,
    textForLlm: text,
    result: {
      dataForLlm: text,
      rowCount: 1,
      citationLabel: text.slice(0, 20),
      redactionCount: 0,
      isTruncated: false,
    },
  };
}

// A model reply that asks for a tool: each another call, never a circle.
function toolCall(id: string): AILogResponse {
  return response({
    toolCalls: [{ id, name: "query_incidents", arguments: { search: id } }],
  });
}

describe("ObservabilityAssistant: what is new before each model call", () => {
  let execute: jest.SpyInstance;
  // The messages of each model call, as they were sent.
  let sent: Array<Array<LLMMessage>>;

  function ask(
    overrides: Partial<ObservabilityAssistantRequest> = {},
  ): Promise<ObservabilityAssistantResult> {
    return ObservabilityAssistant.answerQuestion({
      projectId: ObjectID.generate(),
      props: { isRoot: true },
      question: "Why is checkout failing?",
      feature: "AI Alert Investigation",
      aiContext: null,
      ...overrides,
    });
  }

  function replies(...replied: Array<AILogResponse>): void {
    const calls: Array<Array<LLMMessage>> = sent;

    for (const reply of replied) {
      execute.mockImplementationOnce(
        async (data: { messages: Array<LLMMessage> }) => {
          calls.push(
            data.messages.map((message: LLMMessage): LLMMessage => {
              return { ...message };
            }),
          );
          return reply;
        },
      );
    }
  }

  beforeEach(() => {
    sent = [];
    execute = jest.spyOn(AIService, "executeWithLogging");
    jest
      .spyOn(AIToolbox, "executeTool")
      .mockResolvedValue(outcome("3 rows") as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("what is new before the first call is handed with the question", async () => {
    replies(response({ content: "Done." }));

    await ask({
      getNewContext: async (): Promise<string | null> => {
        return "Alert #7 joined.";
      },
    });

    expect(sent[0]![sent[0]!.length - 1]).toEqual({
      role: "user",
      content: "Why is checkout failing?\n\nAlert #7 joined.",
    });
  });

  test("what is new after the tools ran comes in a message of its own, after their results, once", async () => {
    replies(toolCall("a"), toolCall("b"), response({ content: "Done." }));
    const news: Array<string | null> = [null, "Alert #9 joined.", null];

    await ask({
      getNewContext: async (): Promise<string | null> => {
        return news.shift() ?? null;
      },
    });

    expect(sent).toHaveLength(3);
    expect(sent[0]![sent[0]!.length - 1]!.content).toBe(
      "Why is checkout failing?",
    );

    const second: Array<LLMMessage> = sent[1]!;

    expect(second[second.length - 2]!.role).toBe("tool");
    expect(second[second.length - 1]).toEqual({
      role: "user",
      content: "Alert #9 joined.",
    });
    // Kept in the conversation, never repeated.
    expect(
      sent[2]!.filter((message: LLMMessage): boolean => {
        return message.content === "Alert #9 joined.";
      }),
    ).toHaveLength(1);
    expect(sent[2]![sent[2]!.length - 1]!.role).toBe("tool");
  });

  test("a call that finishes an answer the output limit cut off asks for nothing", async () => {
    replies(
      response({ content: "The cause is", stopReason: "length" }),
      response({ content: " the deploy." }),
    );
    const getNewContext: jest.Mock = jest.fn(
      async (): Promise<string | null> => {
        return null;
      },
    );

    const answer: ObservabilityAssistantResult = await ask({
      getNewContext: getNewContext as unknown as () => Promise<string | null>,
    });

    expect(sent).toHaveLength(2);
    expect(getNewContext).toHaveBeenCalledTimes(1);
    expect(answer.contentInMarkdown).toContain("the deploy.");
  });

  test("an owner whose answer cannot be read is logged, and the run goes on", async () => {
    replies(toolCall("a"), response({ content: "Done." }));
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    const answer: ObservabilityAssistantResult = await ask({
      getNewContext: async (): Promise<string | null> => {
        throw new Error("db down");
      },
    });

    expect(answer.contentInMarkdown).toContain("Done.");
    expect(sent).toHaveLength(2);
    expect(logged).toHaveBeenCalledWith(expect.stringContaining("db down"));
    expect(sent[1]![sent[1]!.length - 1]!.role).toBe("tool");
  });

  test("blank text is nothing new", async () => {
    replies(response({ content: "Done." }));

    await ask({
      getNewContext: async (): Promise<string | null> => {
        return "  \n";
      },
    });

    expect(sent[0]![sent[0]!.length - 1]!.content).toBe(
      "Why is checkout failing?",
    );
  });
});
