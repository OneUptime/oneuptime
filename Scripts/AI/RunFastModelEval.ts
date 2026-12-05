import FastModelEval, {
  FastModelEvalKindSummary,
  FastModelEvalResult,
} from "Common/Server/Utils/AI/Eval/FastModel/FastModelEval";
import FAST_MODEL_EVAL_CASES, {
  FastModelEvalCase,
} from "Common/Server/Utils/AI/Eval/FastModel/FastModelEvalCases";
import {
  FastModelEvalModelsRead,
  readFastModelEvalModels,
} from "Common/Server/Utils/AI/Eval/FastModel/FastModelEvalCommandLine";
import {
  describeModelOptions,
  EvalUsageError,
  hasFlag,
} from "Common/Server/Utils/AI/Eval/EvalCommandLine";
import PinnedModel, {
  PinnedModelCall,
} from "Common/Server/Utils/AI/Eval/PinnedModel";
import fs from "fs";

/*
 * Fast model eval - `npm run ai-fast-model-eval` (#12383).
 *
 * Says whether a smaller model can take over the calls that answer in a
 * word - the confidence classification after an investigation and the
 * grade against the root cause people wrote - before it is set as an LLM
 * provider's Fast Model Name. Asks each fixed, made-up case
 * (Eval/FastModel/FastModelEvalCases) of the provider's model and of the
 * fast model, in production's own words, and counts what each gets right
 * and how often they agree. One short call a case and a model; no
 * database, no project: the models are called with your key, and no
 * project is billed.
 *
 * Writes every answer to ./ai-fast-model-eval-results.json (gitignored),
 * prints the report, and exits 1 when the fast model answers under the
 * threshold (FAST_MODEL_EVAL_THRESHOLD). Without a key it says so and
 * exits 0, having called nothing.
 *
 * Args (FastModelEvalCommandLine):
 *   --fast-model=<name>   the fast model to try
 *   --llm-type, --model, --base-url   the provider, its key in
 *                         AI_EVAL_LLM_API_KEY; without them, the server's
 *                         own global provider from config.env
 *   --list                list the cases and stop
 *
 *   npm run ai-fast-model-eval -- --fast-model=claude-haiku-4-5
 */

const OUTPUT_PATH: string = "./ai-fast-model-eval-results.json";

const ARGV: ReadonlyArray<string> = process.argv.slice(2);

function print(lines: Array<string>): void {
  // A CLI report — stdout is the interface, matching the script idiom.
  // eslint-disable-next-line no-console
  console.log(lines.join("\n"));
}

async function main(): Promise<number> {
  if (hasFlag(ARGV, "list")) {
    print(
      FAST_MODEL_EVAL_CASES.map((testCase: FastModelEvalCase): string => {
        return `${testCase.id.padEnd(40)} ${FastModelEval.getKindName(testCase.kind).padEnd(27)} ${testCase.expected.padEnd(13)} ${testCase.title}`;
      }),
    );
    return 0;
  }

  const read: FastModelEvalModelsRead = readFastModelEvalModels(
    ARGV,
    process.env,
  );

  if (!read.models) {
    print(["", `Fast model eval skipped: ${read.skipped}`]);
    return 0;
  }

  const model: string = describeModelOptions(read.models.model);
  const fastModel: string = describeModelOptions(read.models.fastModel);
  const callModel: PinnedModelCall = PinnedModel.create(read.models.model);
  const callFastModel: PinnedModelCall = PinnedModel.create(
    read.models.fastModel,
  );
  const results: Array<FastModelEvalResult> = [];

  print([
    "",
    `Asking ${FAST_MODEL_EVAL_CASES.length} cases of ${model} and of ${fastModel}...`,
  ]);

  for (const testCase of FAST_MODEL_EVAL_CASES) {
    const result: FastModelEvalResult = await FastModelEval.runCase({
      testCase,
      model: callModel,
      fastModel: callFastModel,
    });

    results.push(result);
    print([
      `  [${results.length}/${FAST_MODEL_EVAL_CASES.length}] ${testCase.id}: ${FastModelEval.describeResult(result)}`,
    ]);
  }

  const summary: Array<FastModelEvalKindSummary> =
    FastModelEval.summarize(results);

  fs.writeFileSync(
    OUTPUT_PATH,
    JSON.stringify({ model, fastModel, summary, results }, null, 2),
    "utf8",
  );

  print(
    FastModelEval.buildTextReport({
      model,
      fastModel,
      results,
      summary,
      outputPath: OUTPUT_PATH,
    }),
  );

  return FastModelEval.isPassing(summary) ? 0 : 1;
}

main()
  .then((exitCode: number) => {
    process.exit(exitCode);
  })
  .catch((error: unknown) => {
    if (error instanceof EvalUsageError) {
      // A usage hint: its message is the whole of it.
      // eslint-disable-next-line no-console
      console.error(error.message);
    } else {
      // eslint-disable-next-line no-console
      console.error("Fast model eval failed:");
      // eslint-disable-next-line no-console
      console.error(error);
    }
    process.exit(1);
  });
