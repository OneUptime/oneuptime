import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import LlmLog from "../../../../Models/DatabaseModels/LlmLog";
import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import Project from "../../../../Models/DatabaseModels/Project";
import AIService, {
  AI_CODE_FIX_FEATURE,
  LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
} from "../../../../Server/Services/AIService";
import LlmLogService from "../../../../Server/Services/LlmLogService";
import LlmProviderService from "../../../../Server/Services/LlmProviderService";
import ProjectService, {
  CurrentPlan,
} from "../../../../Server/Services/ProjectService";
import {
  CHAT_TITLE_FEATURE,
  OBSERVABILITY_CHAT_FEATURE,
} from "../../../../Server/Utils/AI/Chat/ChatAgentRunner";
import LLMProviderAnswerTooLargeException from "../../../../Server/Utils/LLM/LLMProviderAnswerTooLargeException";
import LLMProviderHTTPException from "../../../../Server/Utils/LLM/LLMProviderHTTPException";
import LLMService from "../../../../Server/Utils/LLM/LLMService";
import logger from "../../../../Server/Utils/Logger";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { PlanType } from "../../../../Types/Billing/SubscriptionPlan";
import BadDataException from "../../../../Types/Exception/BadDataException";
import EgressGuardException, {
  EgressFailureReason,
} from "../../../../Types/Exception/EgressGuardException";
import { JSONObject } from "../../../../Types/JSON";
import LlmLogStatus from "../../../../Types/LlmLogStatus";
import LlmType from "../../../../Types/LLM/LlmType";
import ObjectID from "../../../../Types/ObjectID";
import Sleep from "../../../../Types/Sleep";
import API from "../../../../Utils/API";
import stubLLMEgressGuard from "./StubLLMEgressGuard";

/*
 * AI LOGS NEVER KEEP A PROVIDER ERROR THAT QUOTES THE PROMPT (#10457).
 *
 * LlmLog rows are readable by every Project Owner, Admin, Member and Viewer.
 * Self-hosted OpenAI-compatible providers and upstream APIs sometimes echo
 * parts of the prompt inside their error body ("could not parse
 * messages[1].content: ..."). Keeping the first line only when it carries no
 * quoted text, JSON/HTML or echoed request fields preserves actionable
 * diagnostics ("model not found", "Incorrect API key provided") while
 * replacing prompt-quoting errors with LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../../..");
const PROJECT_ID: ObjectID = new ObjectID(
  "10457000-0000-4000-8000-000000000001",
);
const PROVIDER_ID: ObjectID = new ObjectID(
  "10457000-0000-4000-8000-000000000002",
);
const PROMPT_SECRET: string = "acme-restricted-pii-warehouse-ssn-987654321";

function openAiCompatibleProvider(): LlmProvider {
  const provider: LlmProvider = new LlmProvider(PROVIDER_ID);
  provider.name = "Self-Hosted vLLM";
  provider.llmType = LlmType.OpenAI;
  provider.apiKey = "sk-test-key";
  provider.modelName = "gpt-5.1";
  provider.isGlobalLlm = false;
  provider.projectId = PROJECT_ID;
  provider.costPerMillionTokensInUSDCents = 0;

  return provider;
}

describe("LLMService.formatProviderErrorForLog (#10457)", () => {
  test.each([
    [
      "plain model-not-found error",
      new Error("model not found"),
      "model not found",
    ],
    [
      "plain invalid-key error",
      new Error("Incorrect API key provided: sk-****."),
      "Incorrect API key provided: sk-****.",
    ],
    [
      "plain English contraction without quotes",
      new Error("The model doesn't support tool calls."),
      "The model doesn't support tool calls.",
    ],
    [
      "multi-line error where line 1 is safe and line 2 echoes prompt",
      new Error(
        `Invalid request payload\nmessages[1].content: ${PROMPT_SECRET}`,
      ),
      "Invalid request payload",
    ],
  ])(
    "keeps safe diagnostic: %s",
    (_name: string, error: Error, expected: string) => {
      const formatted: string = LLMService.formatProviderErrorForLog(
        error,
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
      );

      expect(formatted).toBe(expected);
      expect(formatted).not.toContain(PROMPT_SECRET);
    },
  );

  test.each([
    [
      "double-quoted prompt echo",
      new Error(`could not parse messages[1].content: "${PROMPT_SECRET}"`),
    ],
    [
      "single-quoted prompt echo",
      new Error(`Unexpected token '${PROMPT_SECRET}' in request`),
    ],
    [
      "single-quoted prompt echo containing an apostrophe contraction",
      new Error(`Unexpected token 'don't leak ${PROMPT_SECRET}'`),
    ],
    [
      "backtick-quoted prompt echo",
      new Error(`Invalid value \`${PROMPT_SECRET}\``),
    ],
    [
      "curly-quoted prompt echo",
      new Error(`Rejected content “${PROMPT_SECRET}”`),
    ],
    [
      "unquoted messages[1].content echo",
      new Error(`could not parse messages[1].content: ${PROMPT_SECRET}`),
    ],
    [
      "unquoted prompt: echo",
      new Error(`Validation failed for prompt: ${PROMPT_SECRET}`),
    ],
    [
      "JSON object body",
      new Error(
        `OpenAI API error: {"error":{"message":"bad input ${PROMPT_SECRET}"}}`,
      ),
    ],
    [
      "HTML error page",
      new Error(`<html><body>Error echoing ${PROMPT_SECRET}</body></html>`),
    ],
    [
      "multi-line error whose first line ends with a colon header",
      new Error(`Invalid request:\n  ${PROMPT_SECRET}`),
    ],
    ["empty error message", new Error("   ")],
  ])(
    "replaces unsafe provider error with generic fallback: %s",
    (_name: string, error: Error) => {
      const formatted: string = LLMService.formatProviderErrorForLog(
        error,
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
      );

      expect(formatted).toBe(LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS);
      expect(formatted).not.toContain(PROMPT_SECRET);
    },
  );

  test("for LLMProviderHTTPException, uses providerMessage rather than raw JSON body", () => {
    const cleanWithEchoedExtraField: LLMProviderHTTPException =
      new LLMProviderHTTPException({
        message: `OpenAI API error: ${JSON.stringify({
          error: {
            message: "Incorrect API key provided: sk-****.",
            echoedInput: PROMPT_SECRET,
          },
        })}`,
        statusCode: 401,
        llmType: LlmType.OpenAI,
        providerMessage: "Incorrect API key provided: sk-****.",
      });

    const formattedClean: string = LLMService.formatProviderErrorForLog(
      cleanWithEchoedExtraField,
      LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
    );

    expect(formattedClean).toBe(
      "OpenAI API error: Incorrect API key provided: sk-****.",
    );
    expect(formattedClean).not.toContain(PROMPT_SECRET);

    const quotingHttpError: LLMProviderHTTPException =
      new LLMProviderHTTPException({
        message: `OpenAI API error: ${JSON.stringify({
          error: {
            message: `could not parse messages[1].content: "${PROMPT_SECRET}"`,
          },
        })}`,
        statusCode: 400,
        llmType: LlmType.OpenAI,
        providerMessage: `could not parse messages[1].content: "${PROMPT_SECRET}"`,
      });

    const formattedQuoting: string = LLMService.formatProviderErrorForLog(
      quotingHttpError,
      LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
    );

    expect(formattedQuoting).toBe(LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS);
    expect(formattedQuoting).not.toContain(PROMPT_SECRET);
  });

  test("preserves OneUptime's own static errors verbatim", () => {
    const overflow: BadDataException = new BadDataException(
      `Ollama API error: ${LLMService.CONTEXT_WINDOW_OVERFLOW_ERROR}. Raise the context window: set "num_ctx" under "options".`,
    );
    expect(
      LLMService.formatProviderErrorForLog(
        overflow,
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
      ),
    ).toBe(overflow.message);

    const egress: EgressGuardException = new EgressGuardException(
      "Outbound requests to private addresses are blocked.",
      EgressFailureReason.AddressBlocked,
    );
    expect(
      LLMService.formatProviderErrorForLog(
        egress,
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
      ),
    ).toBe(egress.message);

    const tooLarge: LLMProviderAnswerTooLargeException =
      new LLMProviderAnswerTooLargeException({
        providerName: "OpenAI",
        maxContentLength: 16 * 1024 * 1024,
      });
    expect(
      LLMService.formatProviderErrorForLog(
        tooLarge,
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
      ),
    ).toBe(tooLarge.message);
  });
});

describe("AI Logs per lane through AIService.executeWithLogging (#10457)", () => {
  let postSpy: ReturnType<typeof jest.spyOn>;
  let createLogSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    LLMService.clearRequestAdaptationCache();
    stubLLMEgressGuard();
    jest.spyOn(Sleep, "sleep").mockImplementation(async () => {});
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
      aiBalanceInUSDCents: 10_000,
    } as unknown as Project);
    jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
      plan: PlanType.Enterprise,
      isSubscriptionUnpaid: false,
    } as CurrentPlan);
    jest
      .spyOn(LlmProviderService, "findOneById")
      .mockResolvedValue(openAiCompatibleProvider());
    jest
      .spyOn(LlmProviderService, "findOneBy")
      .mockResolvedValue(openAiCompatibleProvider());

    createLogSpy = jest
      .spyOn(LlmLogService, "create")
      .mockImplementation(async (args: { data: LlmLog }) => {
        return args.data;
      });
    postSpy = jest.spyOn(API, "post");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function persistedLog(): LlmLog {
    expect(createLogSpy).toHaveBeenCalledTimes(1);
    return (createLogSpy.mock.calls[0]![0] as { data: LlmLog }).data;
  }

  const LANES: Array<{ name: string; feature: string; prompt: string }> = [
    {
      name: "Ask AI (ChatAgentRunner)",
      feature: OBSERVABILITY_CHAT_FEATURE,
      prompt: `Tool result from DataSecurityTools: store=${PROMPT_SECRET}`,
    },
    {
      name: "Ask AI title generation (ChatAgentRunner)",
      feature: CHAT_TITLE_FEATURE,
      prompt: `Title a conversation about ${PROMPT_SECRET}`,
    },
    {
      name: "Investigations and security case triage (ObservabilityAssistant)",
      feature: "Security Case Triage",
      prompt: `Case evidence naming restricted store ${PROMPT_SECRET}`,
    },
    {
      name: "Coding agent (CodeFixAgentCompletion)",
      feature: AI_CODE_FIX_FEATURE,
      prompt: `Fix Data Security issue in store ${PROMPT_SECRET}`,
    },
  ];

  test.each(LANES)(
    "$name: HTTP provider error quoting the prompt is replaced with generic fallback in LlmLog",
    async (lane: { name: string; feature: string; prompt: string }) => {
      const errorBody: JSONObject = {
        error: {
          message: `could not parse messages[1].content: "${PROMPT_SECRET}"`,
          type: "invalid_request_error",
        },
      };
      postSpy.mockResolvedValue(
        new HTTPErrorResponse(400, errorBody, {}) as never,
      );

      await expect(
        AIService.executeWithLogging({
          projectId: PROJECT_ID,
          llmProviderId: PROVIDER_ID,
          feature: lane.feature,
          messages: [{ role: "user", content: lane.prompt }],
          storeContentPreviews: false,
          requestRetries: 0,
        }),
      ).rejects.toThrow();

      const log: LlmLog = persistedLog();
      expect(log.status).toBe(LlmLogStatus.Error);
      expect(log.statusMessage).toBe(LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS);
      expect(JSON.stringify(log)).not.toContain(PROMPT_SECRET);
    },
  );

  test.each(LANES)(
    "$name: streamed provider error quoting the prompt is replaced with generic fallback in LlmLog",
    async (lane: { name: string; feature: string; prompt: string }) => {
      const sseError: string = `data: ${JSON.stringify({
        error: {
          message: `could not parse messages[1].content: "${PROMPT_SECRET}"`,
        },
      })}\n\n`;
      postSpy.mockResolvedValue(
        new HTTPResponse(200, { data: sseError }, {}) as never,
      );

      await expect(
        AIService.executeWithLogging({
          projectId: PROJECT_ID,
          llmProviderId: PROVIDER_ID,
          feature: lane.feature,
          messages: [{ role: "user", content: lane.prompt }],
          storeContentPreviews: false,
          requestRetries: 0,
        }),
      ).rejects.toThrow();

      const log: LlmLog = persistedLog();
      expect(log.status).toBe(LlmLogStatus.Error);
      expect(log.statusMessage).toBe(LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS);
      expect(JSON.stringify(log)).not.toContain(PROMPT_SECRET);
    },
  );

  test.each(LANES)(
    "$name: clean single-line provider diagnostic (model not found) stays readable in LlmLog",
    async (lane: { name: string; feature: string; prompt: string }) => {
      postSpy.mockResolvedValue(
        new HTTPErrorResponse(
          404,
          { error: { message: "model not found", type: "not_found_error" } },
          {},
        ) as never,
      );

      await expect(
        AIService.executeWithLogging({
          projectId: PROJECT_ID,
          llmProviderId: PROVIDER_ID,
          feature: lane.feature,
          messages: [{ role: "user", content: lane.prompt }],
          storeContentPreviews: false,
          requestRetries: 0,
        }),
      ).rejects.toThrow();

      const log: LlmLog = persistedLog();
      expect(log.status).toBe(LlmLogStatus.Error);
      expect(log.statusMessage).toBe("OpenAI API error: model not found");
      expect(JSON.stringify(log)).not.toContain(PROMPT_SECRET);
    },
  );
});

describe("Guard: AIService and all three lanes route error logging through LLMService.formatProviderErrorForLog (#10457)", () => {
  function readSource(relativePath: string): string {
    return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
  }

  test("AIService.executeWithLogging formats every logged provider error via LLMService.formatProviderErrorForLog", () => {
    const source: string = readSource(
      "packages/Common/Server/Services/AIService.ts",
    );

    expect(source).toContain("LLMService.formatProviderErrorForLog(");
  });

  test.each([
    "packages/Common/Server/Utils/AI/Chat/ChatAgentRunner.ts",
    "packages/Common/Server/Utils/AI/Chat/ObservabilityAssistant.ts",
    "packages/Common/Server/Utils/AI/CodeFix/CodeFixAgentCompletion.ts",
  ])(
    "%s executes completions through AIService.executeWithLogging and never writes LlmLog directly",
    (relativePath: string) => {
      const source: string = readSource(relativePath);

      expect(source).toContain("AIService.executeWithLogging(");
      expect(source).not.toContain("LLMService.getCompletion(");
      expect(source).not.toContain("LlmLogService.create(");
    },
  );
});
