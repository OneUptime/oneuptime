import FastModelEval, {
  FAST_MODEL_EVAL_THRESHOLD,
  FastModelEvalAnswer,
  FastModelEvalKindSummary,
  FastModelEvalResult,
} from "../../../../../../Server/Utils/AI/Eval/FastModel/FastModelEval";
import FAST_MODEL_EVAL_CASES, {
  FastModelEvalCase,
  FastModelEvalKind,
} from "../../../../../../Server/Utils/AI/Eval/FastModel/FastModelEvalCases";
import {
  FastModelEvalModelsRead,
  readFastModelEvalModels,
} from "../../../../../../Server/Utils/AI/Eval/FastModel/FastModelEvalCommandLine";
import { EvalUsageError } from "../../../../../../Server/Utils/AI/Eval/EvalCommandLine";
import { PinnedModelCall } from "../../../../../../Server/Utils/AI/Eval/PinnedModel";
import {
  ObservabilityAssistantModelCall,
  ObservabilityAssistantModelReply,
} from "../../../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import AIConfidenceSignal, {
  CONFIDENCE_CLASSIFICATION_MAX_TOKENS,
} from "../../../../../../Server/Utils/AI/SRE/ConfidenceSignal";
import InvestigationGrader, {
  GRADING_MAX_TOKENS,
} from "../../../../../../Server/Utils/AI/SRE/InvestigationGrader";
import AIRunAutoGrade from "../../../../../../Types/AI/AIRunAutoGrade";
import LlmType from "../../../../../../Types/LLM/LlmType";
import { describe, expect, test } from "@jest/globals";

/*
 * THE FAST MODEL EVAL (#12383): whether a smaller model can take over the
 * calls that answer in a word - the confidence classification after an
 * investigation and the grade against the root cause people wrote - asked
 * of the provider's model and of the fast model on fixed, made-up cases.
 *
 * Under test, with no model called: the cases are each call's own words
 * and are sent whole; each model is asked in production's words; what is
 * counted right, and agreed, and when the fast model passes; and which
 * models a command line runs, and when it runs none.
 */

// The word each call answers with, as a model writes it.
function wordOf(answer: FastModelEvalAnswer): string {
  switch (answer) {
    case AIRunAutoGrade.Match:
      return "MATCH";
    case AIRunAutoGrade.Partial:
      return "PARTIAL";
    case AIRunAutoGrade.Mismatch:
      return "MISMATCH";
    default:
      return answer;
  }
}

interface FakeModel {
  callModel: PinnedModelCall;
  calls: Array<ObservabilityAssistantModelCall>;
}

/*
 * A model that answers each case right, but those `answers` names, which
 * it answers as given.
 */
function modelAnswering(answers: Record<string, string> = {}): FakeModel {
  const calls: Array<ObservabilityAssistantModelCall> = [];

  return {
    calls,
    callModel: async (
      call: ObservabilityAssistantModelCall,
    ): Promise<ObservabilityAssistantModelReply> => {
      calls.push(call);

      /*
       * The case asked about: a classification sends its analysis as JSON,
       * a grade is found by the root cause it is graded against.
       */
      const sent: string = call.messages[1]!.content as string;
      const isGrade: boolean = !sent.startsWith("{");
      const testCase: FastModelEvalCase | undefined =
        FAST_MODEL_EVAL_CASES.find((candidate: FastModelEvalCase): boolean => {
          if (candidate.kind === "grade") {
            return isGrade && sent.includes(candidate.rootCause);
          }

          return (
            !isGrade &&
            (JSON.parse(sent) as { analysisMarkdown: string })
              .analysisMarkdown === candidate.analysisMarkdown
          );
        });

      if (!testCase) {
        throw new Error("Asked about no case.");
      }

      return {
        content: answers[testCase.id] ?? wordOf(testCase.expected),
        tokenCount: 3,
      };
    },
  };
}

async function runAll(data: {
  model: FakeModel;
  fastModel: FakeModel;
  cases?: ReadonlyArray<FastModelEvalCase>;
}): Promise<Array<FastModelEvalResult>> {
  const results: Array<FastModelEvalResult> = [];

  for (const testCase of data.cases ?? FAST_MODEL_EVAL_CASES) {
    results.push(
      await FastModelEval.runCase({
        testCase,
        model: data.model.callModel,
        fastModel: data.fastModel.callModel,
      }),
    );
  }

  return results;
}

function summaryOf(
  summary: Array<FastModelEvalKindSummary>,
  kind: FastModelEvalKind,
): FastModelEvalKindSummary {
  return summary.find((kindSummary: FastModelEvalKindSummary): boolean => {
    return kindSummary.kind === kind;
  })!;
}

describe("The fast model eval's cases", () => {
  test("each is answered by one of its call's words, three cases to a word", () => {
    const counts: Record<string, number> = {};

    for (const testCase of FAST_MODEL_EVAL_CASES) {
      counts[`${testCase.kind}:${testCase.expected}`] =
        (counts[`${testCase.kind}:${testCase.expected}`] || 0) + 1;
    }

    expect(counts).toEqual({
      "classification:CODE_FIX": 3,
      "classification:NO_CODE_FIX": 3,
      "classification:INCONCLUSIVE": 3,
      [`grade:${AIRunAutoGrade.Match}`]: 3,
      [`grade:${AIRunAutoGrade.Partial}`]: 3,
      [`grade:${AIRunAutoGrade.Mismatch}`]: 3,
    });

    // As production reads a model's word back.
    for (const testCase of FAST_MODEL_EVAL_CASES) {
      expect(
        testCase.kind === "classification"
          ? AIConfidenceSignal.parseClassificationToken(
              wordOf(testCase.expected),
            )
          : InvestigationGrader.parseAutoGradeToken(wordOf(testCase.expected)),
      ).toBe(testCase.expected);
    }
  });

  test("each has an id of its own and a title", () => {
    const ids: Array<string> = FAST_MODEL_EVAL_CASES.map(
      (testCase: FastModelEvalCase): string => {
        return testCase.id;
      },
    );

    expect(new Set(ids).size).toBe(ids.length);

    for (const testCase of FAST_MODEL_EVAL_CASES) {
      expect(testCase.id).toMatch(/^[a-z0-9-]+$/);
      expect(testCase.title.length).toBeGreaterThan(10);
    }
  });

  test("production sends each case whole: nothing is cut off its analysis or its root cause", () => {
    for (const testCase of FAST_MODEL_EVAL_CASES) {
      if (testCase.kind === "classification") {
        const sent: { analysisMarkdown: string } = JSON.parse(
          AIConfidenceSignal.getClassificationMessages({
            analysisMarkdown: testCase.analysisMarkdown,
          })[1]!.content as string,
        );

        expect(sent.analysisMarkdown).toBe(testCase.analysisMarkdown);
        continue;
      }

      const sent: string = InvestigationGrader.getGradingMessages({
        rootCause: testCase.rootCause,
        analysisMarkdown: testCase.analysisMarkdown,
      })[1]!.content as string;

      expect(sent).toContain(testCase.rootCause);
      expect(sent).toContain(testCase.analysisMarkdown);
    }
  });
});

describe("FastModelEval.runCase", () => {
  test("asks each model in production's words: the call's messages, no tools, its token cap, temperature 0", async () => {
    const model: FakeModel = modelAnswering();
    const fastModel: FakeModel = modelAnswering();
    const classification: FastModelEvalCase = FAST_MODEL_EVAL_CASES.find(
      (testCase: FastModelEvalCase): boolean => {
        return testCase.kind === "classification";
      },
    )!;
    const grade: FastModelEvalCase = FAST_MODEL_EVAL_CASES.find(
      (testCase: FastModelEvalCase): boolean => {
        return testCase.kind === "grade";
      },
    )!;

    await runAll({ model, fastModel, cases: [classification, grade] });

    const expectedCalls: Array<ObservabilityAssistantModelCall> = [
      {
        messages: AIConfidenceSignal.getClassificationMessages({
          analysisMarkdown: classification.analysisMarkdown,
        }),
        tools: undefined,
        maxTokens: CONFIDENCE_CLASSIFICATION_MAX_TOKENS,
        temperature: 0,
      },
      {
        messages: InvestigationGrader.getGradingMessages({
          rootCause: grade.kind === "grade" ? grade.rootCause : "",
          analysisMarkdown: grade.analysisMarkdown,
        }),
        tools: undefined,
        maxTokens: GRADING_MAX_TOKENS,
        temperature: 0,
      },
    ];

    expect(model.calls).toEqual(expectedCalls);
    expect(fastModel.calls).toEqual(expectedCalls);
  });
});

describe("FastModelEval.summarize", () => {
  test("counts each call's right answers and agreements apart, and passes a fast model that misses one case of nine", async () => {
    const fastModel: FakeModel = modelAnswering({
      "inconclusive-unsupported-cause": "NO_CODE_FIX",
    });
    const results: Array<FastModelEvalResult> = await runAll({
      model: modelAnswering(),
      fastModel,
    });
    const summary: Array<FastModelEvalKindSummary> =
      FastModelEval.summarize(results);

    expect(summary).toEqual([
      {
        kind: "classification",
        cases: 9,
        modelRight: 9,
        fastModelRight: 8,
        agree: 8,
      },
      { kind: "grade", cases: 9, modelRight: 9, fastModelRight: 9, agree: 9 },
    ]);
    expect(8 / 9).toBeGreaterThanOrEqual(FAST_MODEL_EVAL_THRESHOLD);
    expect(FastModelEval.isPassing(summary)).toBe(true);

    const report: string = FastModelEval.buildTextReport({
      model: "Anthropic claude-opus-5-5",
      fastModel: "Anthropic claude-haiku-4-5",
      results,
      summary,
      outputPath: "./ai-fast-model-eval-results.json",
    }).join("\n");

    expect(report).toContain("The fast model passes");
    expect(report).toContain(
      "inconclusive-unsupported-cause (Confidence classification): expected INCONCLUSIVE; the model INCONCLUSIVE, the fast model NO_CODE_FIX",
    );
  });

  test("fails a fast model that misses two of a call's nine, and says which call", async () => {
    const summary: Array<FastModelEvalKindSummary> = FastModelEval.summarize(
      await runAll({
        model: modelAnswering(),
        fastModel: modelAnswering({
          "partial-pods-killed-at-limit": "MATCH",
          "partial-tls-handshake-fails": "MISMATCH",
        }),
      }),
    );

    expect(summaryOf(summary, "grade").fastModelRight).toBe(7);
    expect(summaryOf(summary, "classification").fastModelRight).toBe(9);
    expect(FastModelEval.getFailingKinds(summary)).toEqual(["grade"]);
    expect(FastModelEval.isPassing(summary)).toBe(false);
    expect(
      FastModelEval.buildTextReport({
        model: "a",
        fastModel: "b",
        results: [],
        summary,
        outputPath: "./out.json",
      }).join("\n"),
    ).toContain(
      "The fast model fails: it answers under 80% of the cases right for Grade.",
    );
  });

  test("an answer that is not one of the call's words is wrong, and agrees with nothing, not even another such answer", async () => {
    const summary: Array<FastModelEvalKindSummary> = FastModelEval.summarize(
      await runAll({
        model: modelAnswering({ "match-deploy-null-coupon": "I think so" }),
        fastModel: modelAnswering({ "match-deploy-null-coupon": "" }),
      }),
    );

    expect(summaryOf(summary, "grade")).toEqual({
      kind: "grade",
      cases: 9,
      modelRight: 8,
      fastModelRight: 8,
      agree: 8,
    });
  });

  test("the fast model is held to the cases, not to the model: agreeing on a wrong answer is still wrong", async () => {
    const wrong: Record<string, string> = {
      "no-code-fix-payment-provider-outage": "CODE_FIX",
      "no-code-fix-database-maintenance": "CODE_FIX",
    };
    const summary: Array<FastModelEvalKindSummary> = FastModelEval.summarize(
      await runAll({
        model: modelAnswering(wrong),
        fastModel: modelAnswering(wrong),
      }),
    );

    expect(summaryOf(summary, "classification")).toEqual({
      kind: "classification",
      cases: 9,
      modelRight: 7,
      fastModelRight: 7,
      agree: 9,
    });
    expect(FastModelEval.isPassing(summary)).toBe(false);
  });
});

describe("Which models the fast model eval runs", () => {
  test("a provider named on the command line: its model, and the fast model beside it with the same key", () => {
    const read: FastModelEvalModelsRead = readFastModelEvalModels(
      [
        "--llm-type=anthropic",
        "--model=claude-opus-5-5",
        "--fast-model=claude-haiku-4-5",
      ],
      { AI_EVAL_LLM_API_KEY: "eval-key", GLOBAL_LLM_PROVIDER_TYPE: "OpenAI" },
    );

    expect(read).toEqual({
      models: {
        model: {
          llmType: LlmType.Anthropic,
          modelName: "claude-opus-5-5",
          baseUrl: undefined,
          apiKey: "eval-key",
        },
        fastModel: {
          llmType: LlmType.Anthropic,
          modelName: "claude-haiku-4-5",
          baseUrl: undefined,
          apiKey: "eval-key",
        },
      },
    });
  });

  test("with none named, the server's own global provider from config.env, and its fast model unless --fast-model names another", () => {
    const env: Record<string, string> = {
      GLOBAL_LLM_PROVIDER_TYPE: "OpenAICompatible",
      GLOBAL_LLM_PROVIDER_MODEL_NAME: "big-model",
      GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME: "small-model",
      GLOBAL_LLM_PROVIDER_BASE_URL: "http://llm.internal:8000/v1",
      GLOBAL_LLM_PROVIDER_API_KEY: "global-key",
    };
    const model: Record<string, unknown> = {
      llmType: LlmType.OpenAICompatible,
      modelName: "big-model",
      baseUrl: "http://llm.internal:8000/v1",
      apiKey: "global-key",
    };

    expect(readFastModelEvalModels([], env)).toEqual({
      models: { model, fastModel: { ...model, modelName: "small-model" } },
    });
    expect(
      readFastModelEvalModels(["--fast-model=smaller-model"], env),
    ).toEqual({
      models: { model, fastModel: { ...model, modelName: "smaller-model" } },
    });
  });

  test("without the key a provider needs, it is skipped, saying which key", () => {
    expect(
      readFastModelEvalModels(
        ["--llm-type=Anthropic", "--fast-model=claude-haiku-4-5"],
        { GLOBAL_LLM_PROVIDER_API_KEY: "not-this-one" },
      ).skipped,
    ).toContain("AI_EVAL_LLM_API_KEY is not set");

    expect(
      readFastModelEvalModels([], {
        GLOBAL_LLM_PROVIDER_TYPE: "Anthropic",
        GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME: "claude-haiku-4-5",
        GLOBAL_LLM_PROVIDER_API_KEY: " ",
      }).skipped,
    ).toContain("GLOBAL_LLM_PROVIDER_API_KEY is not set");

    expect(readFastModelEvalModels([], {}).skipped).toContain(
      "No provider is named",
    );
  });

  test("Ollama needs no key, as the server's global provider needs none for it", () => {
    const read: FastModelEvalModelsRead = readFastModelEvalModels(
      ["--fast-model=llama3.2:3b"],
      {
        GLOBAL_LLM_PROVIDER_TYPE: "Ollama",
        GLOBAL_LLM_PROVIDER_MODEL_NAME: "llama3.3:70b",
        GLOBAL_LLM_PROVIDER_BASE_URL: "http://ollama:11434",
      },
    );

    expect(read.skipped).toBeUndefined();
    expect(read.models?.fastModel).toEqual({
      llmType: LlmType.Ollama,
      modelName: "llama3.2:3b",
      baseUrl: "http://ollama:11434",
      apiKey: undefined,
    });
  });

  test("refuses to run without a fast model to try, and refuses a key given as an argument", () => {
    expect(() => {
      readFastModelEvalModels(["--llm-type=Anthropic"], {
        AI_EVAL_LLM_API_KEY: "eval-key",
      });
    }).toThrow(EvalUsageError);

    expect(() => {
      readFastModelEvalModels([], {
        GLOBAL_LLM_PROVIDER_TYPE: "Anthropic",
        GLOBAL_LLM_PROVIDER_API_KEY: "global-key",
      });
    }).toThrow("GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME");

    expect(() => {
      readFastModelEvalModels(
        [
          "--llm-type=Anthropic",
          "--fast-model=claude-haiku-4-5",
          "--api-key=secret",
        ],
        {},
      );
    }).toThrow(EvalUsageError);
  });
});
