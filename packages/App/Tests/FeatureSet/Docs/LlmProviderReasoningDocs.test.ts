import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import LlmType from "Common/Types/LLM/LlmType";
import API from "Common/Utils/API";
import ModelReasoning, {
  ModelReasoningReading,
} from "Common/Utils/LLM/ModelReasoning";
import LLMService, {
  LLMCompletionRequest,
  LLMCompletionResponse,
  LLMProviderConfig,
  OPENAI_STREAM_OPTIONS,
  REASONING_WITHOUT_ANSWER_ERROR,
} from "Common/Server/Utils/LLM/LLMService";
import stubLLMEgressGuard from "Common/Tests/Server/Utils/AI/StubLLMEgressGuard";
import {
  MODEL_STUDIO_QWQ_ANSWER,
  MODEL_STUDIO_QWQ_STREAM,
  ROOT_CAUSE_ANSWER,
  ROOT_CAUSE_REASONING,
} from "Common/Tests/Server/Utils/AI/ReasoningModelReplies";
import { TRANSLATED_LANGUAGES, readPage } from "./DocsContentSupport";
import { inlineCode } from "./DocsTranslationChecks";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The LLM provider page's word on reasoning models (#11444), against
 * LLMService. Since #11431 OneUptime leaves a reasoning model's thinking out
 * of every answer and reads a streamed answer whole, and the page says so
 * where an OpenAI Compatible provider is set up: someone serving
 * DeepSeek-R1, QwQ or a Qwen3 thinking model learns that it works, what is
 * kept, and that a model served streamed only needs {"stream": true}. What
 * the page names is a promise about the code, held here:
 *
 *   - the paragraph opens with its lead in "OpenAI Compatible", and every
 *     translation names, on the same line, the same code and the same models
 *     and servers;
 *   - the tags it names are the ones OneUptime takes the thinking out by: a
 *     <think> block, and a </think> closing the block the model's chat
 *     template opened;
 *   - the parameter it names streams an OpenAI Compatible provider's
 *     request, a protected one too, and the streamed answer is read whole,
 *     without its thinking, whose tokens still count in the call's;
 *   - the troubleshooting entry quotes, as the server writes it in every
 *     language, the error a reply that is only thinking fails with.
 */

type PostSpy = ReturnType<typeof jest.spyOn>;

const PAGE: string = "ai/llm-provider";
const SECTION: string = "### OpenAI Compatible";
const LEAD: string = "**Reasoning models.**";
const TROUBLESHOOTING: string =
  ":::details The model stopped without an answer";

// The servers and models the paragraph names, which every language keeps as written.
const NAMES: ReadonlyArray<string> = [
  "DeepSeek-R1",
  "QwQ",
  "Qwen3",
  "vLLM",
  "SGLang",
  "DeepSeek",
  "Ollama",
  "Alibaba Cloud Model Studio",
];

// An OpenAI Compatible provider serving QwQ, as Alibaba Cloud Model Studio does.
const MODEL_STUDIO: LLMProviderConfig = {
  llmType: LlmType.OpenAICompatible,
  apiKey: "test-key",
  baseUrl: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
  modelName: "qwq-plus",
};

const englishLines: Array<string> = readPage("en", PAGE).split("\n");

// The 0-based line of the English page that starts so.
const englishLineStarting: (start: string) => number = (
  start: string,
): number => {
  return englishLines.findIndex((line: string): boolean => {
    return line.startsWith(start);
  });
};

const PARAGRAPH_LINE: number = englishLineStarting(LEAD);
const PARAGRAPH: string = englishLines[PARAGRAPH_LINE] || "";
const TROUBLESHOOTING_LINE: number = englishLineStarting(TROUBLESHOOTING);

// The paragraph's inline code: its tags, and the parameters that stream.
const PARAGRAPH_CODE: Array<string> = inlineCode(PARAGRAPH);
const OPENING_TAG: string =
  PARAGRAPH_CODE.find((code: string): boolean => {
    return code.startsWith("<") && !code.startsWith("</");
  }) || "";
const CLOSING_TAG: string =
  PARAGRAPH_CODE.find((code: string): boolean => {
    return code.startsWith("</");
  }) || "";
const STREAM_PARAMETERS: string =
  PARAGRAPH_CODE.find((code: string): boolean => {
    return code.startsWith("{");
  }) || "";

// The error's first sentence: what a reader sees it open with.
const ERROR_SENTENCE: string = REASONING_WITHOUT_ANSWER_ERROR.slice(
  0,
  REASONING_WITHOUT_ANSWER_ERROR.indexOf(".") + 1,
);

const complete: (
  request?: Partial<LLMCompletionRequest>,
) => Promise<LLMCompletionResponse> = (
  request?: Partial<LLMCompletionRequest>,
): Promise<LLMCompletionResponse> => {
  return LLMService.getCompletion({
    llmProviderConfig: MODEL_STUDIO,
    messages: [
      {
        role: "user",
        content: "What is the most likely root cause of this incident?",
      },
    ],
    requestRetries: 0,
    ...(request || {}),
  });
};

// What the request carried, as the provider got it.
const sentBody: (spy: PostSpy) => JSONObject = (spy: PostSpy): JSONObject => {
  return (spy.mock.calls[0]![0] as { data: JSONObject }).data;
};

// The provider answers with Model Studio's stream of QwQ's reply.
const mockModelStudioStream: () => PostSpy = (): PostSpy => {
  return jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        MODEL_STUDIO_QWQ_STREAM as unknown as JSONObject,
        { "content-type": "text/event-stream" },
      ),
    ) as PostSpy;
};

describe("the LLM provider page on reasoning models", () => {
  test("says it under OpenAI Compatible, in a paragraph of its own", () => {
    const section: number = englishLineStarting(SECTION);
    const nextSection: number = englishLines.findIndex(
      (line: string, index: number): boolean => {
        return index > section && line.startsWith("### ");
      },
    );

    expect(section).toBeGreaterThan(-1);
    expect(PARAGRAPH_LINE).toBeGreaterThan(section);
    expect(PARAGRAPH_LINE).toBeLessThan(nextSection);
    expect(PARAGRAPH_CODE).toEqual(
      ["--reasoning-parser", "<think>", "</think>", '{"stream": true}'].sort(),
    );
    expect(PARAGRAPH).toContain("**Additional Parameters**");
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s says it on the same line, with the same code, models and servers",
    (language: string) => {
      const line: string =
        readPage(language, PAGE).split("\n")[PARAGRAPH_LINE] || "";

      expect(inlineCode(line)).toEqual(PARAGRAPH_CODE);
      expect(
        NAMES.filter((name: string): boolean => {
          return !line.includes(name);
        }),
      ).toEqual([]);
    },
  );
});

describe("the tags the page names are the ones OneUptime takes the thinking out by", () => {
  test("a <think> block the reply opens with", () => {
    expect(OPENING_TAG).toBe("<think>");
    expect(
      ModelReasoning.removeFrom(
        `${OPENING_TAG}${ROOT_CAUSE_REASONING}${CLOSING_TAG}${ROOT_CAUSE_ANSWER}`,
      ),
    ).toBe(ROOT_CAUSE_ANSWER);
  });

  test("a </think> that closes the block the model's chat template opened", () => {
    const reading: ModelReasoningReading = ModelReasoning.read(
      `${ROOT_CAUSE_REASONING}${CLOSING_TAG}${ROOT_CAUSE_ANSWER}`,
    );

    expect(CLOSING_TAG).toBe("</think>");
    expect(reading.answer).toBe(ROOT_CAUSE_ANSWER);
    expect(reading.closedBlockItNeverOpened).toBe(true);
  });
});

describe("a model served streamed only, set up as the page says", () => {
  beforeEach(() => {
    stubLLMEgressGuard();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    ["a request", false],
    ["a protected request", true],
  ])(
    "streams %s, and reads its answer whole, without the thinking",
    async (_request: string, protectRequestParameters: boolean) => {
      const post: PostSpy = mockModelStudioStream();

      const response: LLMCompletionResponse = await complete({
        protectRequestParameters: protectRequestParameters,
        additionalParams: JSON.parse(STREAM_PARAMETERS) as JSONObject,
      });

      expect(sentBody(post)["stream"]).toBe(true);
      // The stream ends with what it used, so the call's tokens are counted.
      expect(sentBody(post)["stream_options"]).toEqual(OPENAI_STREAM_OPTIONS);
      expect(response.content).toBe(MODEL_STUDIO_QWQ_ANSWER);
    },
  );

  test("counts the thinking's tokens in the call's, as the provider reported them", async () => {
    mockModelStudioStream();

    const response: LLMCompletionResponse = await complete({
      additionalParams: JSON.parse(STREAM_PARAMETERS) as JSONObject,
    });

    // 310 completion tokens, 298 of them the model's reasoning.
    expect(response.usage?.completionTokens).toBe(310);
    expect(response.usage?.totalTokens).toBe(332);
  });
});

describe("the troubleshooting entry for a reply that is only thinking", () => {
  beforeEach(() => {
    stubLLMEgressGuard();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("quotes the error OneUptime reports, as the server writes it", async () => {
    jest.spyOn(API, "post").mockResolvedValue({
      jsonData: {
        choices: [
          {
            index: 0,
            message: {
              role: "assistant",
              content: `<think>${ROOT_CAUSE_REASONING}</think>`,
            },
            finish_reason: "stop",
          },
        ],
      },
    } as unknown as HTTPResponse<JSONObject>);

    await expect(complete()).rejects.toThrow(REASONING_WITHOUT_ANSWER_ERROR);

    expect(TROUBLESHOOTING_LINE).toBeGreaterThan(PARAGRAPH_LINE);
    expect(
      (englishLines[TROUBLESHOOTING_LINE + 1] || "").startsWith(
        `**"${ERROR_SENTENCE}"** `,
      ),
    ).toBe(true);
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s quotes it as written, on the same line",
    (language: string) => {
      const lines: Array<string> = readPage(language, PAGE).split("\n");

      expect(lines[TROUBLESHOOTING_LINE]).toMatch(/^:::details \S/);
      expect(lines[TROUBLESHOOTING_LINE + 1]).toContain(
        `**"${ERROR_SENTENCE}"**`,
      );
      expect(lines[TROUBLESHOOTING_LINE + 2]).toBe(":::");
    },
  );
});
