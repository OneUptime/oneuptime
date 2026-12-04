import AIRunAutoGrade from "../../../../../Types/AI/AIRunAutoGrade";
import { ConfidenceClassificationToken } from "../../SRE/ConfidenceSignal";
import EvalJudge from "../EvalJudge";
import { PinnedModelCall } from "../PinnedModel";
import { FastModelEvalCase, FastModelEvalKind } from "./FastModelEvalCases";

/*
 * THE FAST MODEL EVAL (npm run ai-fast-model-eval, #12383). An LLM
 * provider's Fast Model Name runs the calls that answer in a word, the
 * confidence classification after an investigation and the grade against
 * the root cause people wrote among them, at a smaller model's price. This
 * says whether a model can take those two over: each case
 * (FastModelEvalCases) is asked of the provider's model and of the fast
 * model, in production's own words (EvalJudge.classify and EvalJudge.grade
 * send the messages ConfidenceSignal and InvestigationGrader send, at
 * temperature 0), and read with production's own parse.
 *
 * The fast model passes when it answers at least FAST_MODEL_EVAL_THRESHOLD
 * of each call's cases right. The report shows the model's score beside
 * it, and how often the two agree: a case the model gets wrong too is more
 * likely the case's fault, or the prompt's, than the fast model's.
 */

export type FastModelEvalAnswer =
  | ConfidenceClassificationToken
  | AIRunAutoGrade;

export interface FastModelEvalResult {
  caseId: string;
  kind: FastModelEvalKind;
  title: string;
  expected: FastModelEvalAnswer;
  // Null when the answer could not be read as one of the call's words.
  model: FastModelEvalAnswer | null;
  fastModel: FastModelEvalAnswer | null;
}

export interface FastModelEvalKindSummary {
  kind: FastModelEvalKind;
  cases: number;
  modelRight: number;
  fastModelRight: number;
  // The cases both answered, with the same word.
  agree: number;
}

// The share of each call's cases the fast model must answer right.
export const FAST_MODEL_EVAL_THRESHOLD: number = 0.8;

export const FAST_MODEL_EVAL_KINDS: ReadonlyArray<FastModelEvalKind> = [
  "classification",
  "grade",
];

const KIND_NAMES: Record<FastModelEvalKind, string> = {
  classification: "Confidence classification",
  grade: "Grade",
};

export interface FastModelEvalReportInput {
  model: string;
  fastModel: string;
  results: ReadonlyArray<FastModelEvalResult>;
  summary: ReadonlyArray<FastModelEvalKindSummary>;
  outputPath: string;
}

export default class FastModelEval {
  public static getKindName(kind: FastModelEvalKind): string {
    return KIND_NAMES[kind];
  }

  // One model's answer to one case, as production would read it.
  public static async answer(data: {
    testCase: FastModelEvalCase;
    callModel: PinnedModelCall;
  }): Promise<FastModelEvalAnswer | null> {
    if (data.testCase.kind === "classification") {
      return await EvalJudge.classify({
        analysisMarkdown: data.testCase.analysisMarkdown,
        callModel: data.callModel,
      });
    }

    return await EvalJudge.grade({
      rootCause: data.testCase.rootCause,
      analysisMarkdown: data.testCase.analysisMarkdown,
      callModel: data.callModel,
    });
  }

  public static async runCase(data: {
    testCase: FastModelEvalCase;
    model: PinnedModelCall;
    fastModel: PinnedModelCall;
  }): Promise<FastModelEvalResult> {
    return {
      caseId: data.testCase.id,
      kind: data.testCase.kind,
      title: data.testCase.title,
      expected: data.testCase.expected,
      model: await this.answer({
        testCase: data.testCase,
        callModel: data.model,
      }),
      fastModel: await this.answer({
        testCase: data.testCase,
        callModel: data.fastModel,
      }),
    };
  }

  // Each call's counts, in FAST_MODEL_EVAL_KINDS' order.
  public static summarize(
    results: ReadonlyArray<FastModelEvalResult>,
  ): Array<FastModelEvalKindSummary> {
    return FAST_MODEL_EVAL_KINDS.map(
      (kind: FastModelEvalKind): FastModelEvalKindSummary => {
        const ofKind: Array<FastModelEvalResult> = results.filter(
          (result: FastModelEvalResult): boolean => {
            return result.kind === kind;
          },
        );

        const count: (
          isCounted: (result: FastModelEvalResult) => boolean,
        ) => number = (
          isCounted: (result: FastModelEvalResult) => boolean,
        ): number => {
          return ofKind.filter(isCounted).length;
        };

        return {
          kind,
          cases: ofKind.length,
          modelRight: count((result: FastModelEvalResult): boolean => {
            return result.model === result.expected;
          }),
          fastModelRight: count((result: FastModelEvalResult): boolean => {
            return result.fastModel === result.expected;
          }),
          agree: count((result: FastModelEvalResult): boolean => {
            return result.model !== null && result.model === result.fastModel;
          }),
        };
      },
    );
  }

  // The calls the fast model answers under the threshold.
  public static getFailingKinds(
    summary: ReadonlyArray<FastModelEvalKindSummary>,
  ): Array<FastModelEvalKind> {
    return summary
      .filter((kindSummary: FastModelEvalKindSummary): boolean => {
        return (
          kindSummary.cases > 0 &&
          kindSummary.fastModelRight / kindSummary.cases <
            FAST_MODEL_EVAL_THRESHOLD
        );
      })
      .map((kindSummary: FastModelEvalKindSummary): FastModelEvalKind => {
        return kindSummary.kind;
      });
  }

  public static isPassing(
    summary: ReadonlyArray<FastModelEvalKindSummary>,
  ): boolean {
    return this.getFailingKinds(summary).length === 0;
  }

  // "right", or what each model answered when either is wrong.
  public static describeResult(result: FastModelEvalResult): string {
    if (
      result.model === result.expected &&
      result.fastModel === result.expected
    ) {
      return `both right (${result.expected})`;
    }

    return `expected ${result.expected}; the model ${result.model ?? "(unreadable)"}, the fast model ${result.fastModel ?? "(unreadable)"}`;
  }

  public static buildTextReport(data: FastModelEvalReportInput): Array<string> {
    const percent: (right: number, cases: number) => string = (
      right: number,
      cases: number,
    ): string => {
      return cases === 0
        ? "-"
        : `${right}/${cases} (${Math.round((right / cases) * 100)}%)`;
    };

    const lines: Array<string> = [
      "",
      `Fast model eval: ${data.model} is the model, ${data.fastModel} the fast model.`,
      "",
      `${"Call".padEnd(28)}${"The model".padEnd(16)}${"The fast model".padEnd(16)}They agree`,
    ];

    for (const kindSummary of data.summary) {
      lines.push(
        `${this.getKindName(kindSummary.kind).padEnd(28)}${percent(kindSummary.modelRight, kindSummary.cases).padEnd(16)}${percent(kindSummary.fastModelRight, kindSummary.cases).padEnd(16)}${percent(kindSummary.agree, kindSummary.cases)}`,
      );
    }

    const wrong: Array<FastModelEvalResult> = data.results.filter(
      (result: FastModelEvalResult): boolean => {
        return (
          result.model !== result.expected ||
          result.fastModel !== result.expected
        );
      },
    );

    if (wrong.length > 0) {
      lines.push("", "Wrong answers:");

      for (const result of wrong) {
        lines.push(
          `  ${result.caseId} (${this.getKindName(result.kind)}): ${this.describeResult(result)}`,
        );
      }
    }

    const threshold: string = `${Math.round(FAST_MODEL_EVAL_THRESHOLD * 100)}%`;
    const failing: Array<FastModelEvalKind> = this.getFailingKinds(
      data.summary,
    );

    lines.push(
      "",
      failing.length === 0
        ? `The fast model passes: it answers at least ${threshold} of each call's cases right.`
        : `The fast model fails: it answers under ${threshold} of the cases right for ${failing
            .map((kind: FastModelEvalKind): string => {
              return this.getKindName(kind);
            })
            .join(
              " and ",
            )}. Leave the Fast Model Name empty, or try another model.`,
      `Every answer: ${data.outputPath}`,
    );

    return lines;
  }
}
