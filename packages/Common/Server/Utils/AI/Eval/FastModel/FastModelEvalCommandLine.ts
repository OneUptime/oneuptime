import LlmType from "../../../../../Types/LLM/LlmType";
import {
  assertNoKeyArguments,
  EvalEnvironment,
  EvalUsageError,
  getArgValue,
  MODEL_API_KEY_ENV,
  parseLlmType,
  readModelOptions,
} from "../EvalCommandLine";
import { PinnedModelOptions } from "../PinnedModel";

/*
 * Which two models the fast model eval runs (npm run ai-fast-model-eval,
 * #12383): a provider's model, and the fast model to try beside it, on the
 * same provider with the same key.
 *
 *   --fast-model=<name>   the fast model to try
 *   --llm-type=<type>     the provider, as the other evals name it
 *   --model=<name>        (EvalCommandLine), with its key in
 *   --base-url=<url>      AI_EVAL_LLM_API_KEY
 *
 * Without --llm-type, the server's own global provider, as config.env sets
 * it for the server (GLOBAL_LLM_PROVIDER_TYPE, _MODEL_NAME, _BASE_URL and
 * _API_KEY), and the fast model --fast-model names or, failing it,
 * GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME: run before setting that, it says
 * whether to.
 *
 * Without the key a provider needs, the eval is skipped: nothing runs and
 * nothing is spent. Ollama and OpenAI-compatible servers need none, as the
 * server's own global provider needs none for them
 * (SeedGlobalLlmProviderFromEnv).
 */

export const GLOBAL_PROVIDER_TYPE_ENV: string = "GLOBAL_LLM_PROVIDER_TYPE";
export const GLOBAL_PROVIDER_MODEL_NAME_ENV: string =
  "GLOBAL_LLM_PROVIDER_MODEL_NAME";
export const GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV: string =
  "GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME";
export const GLOBAL_PROVIDER_BASE_URL_ENV: string =
  "GLOBAL_LLM_PROVIDER_BASE_URL";
export const GLOBAL_PROVIDER_API_KEY_ENV: string =
  "GLOBAL_LLM_PROVIDER_API_KEY";

export interface FastModelEvalModels {
  model: PinnedModelOptions;
  fastModel: PinnedModelOptions;
}

export type FastModelEvalModelsRead =
  | { models: FastModelEvalModels; skipped?: undefined }
  | { models?: undefined; skipped: string };

function nonEmpty(value: string | undefined): string | undefined {
  const trimmed: string | undefined = value?.trim();
  return trimmed ? trimmed : undefined;
}

export function needsApiKey(llmType: LlmType): boolean {
  return llmType !== LlmType.Ollama && llmType !== LlmType.OpenAICompatible;
}

export function readFastModelEvalModels(
  argv: ReadonlyArray<string>,
  env: EvalEnvironment,
): FastModelEvalModelsRead {
  assertNoKeyArguments(argv);

  const fastModelArgument: string | undefined = nonEmpty(
    getArgValue(argv, "fast-model"),
  );

  if (nonEmpty(getArgValue(argv, "llm-type"))) {
    const model: PinnedModelOptions = readModelOptions(argv, env);

    if (!fastModelArgument) {
      throw new EvalUsageError(
        "Name the fast model to try with --fast-model=<name>.",
      );
    }

    if (needsApiKey(model.llmType) && !model.apiKey) {
      return {
        skipped: `${MODEL_API_KEY_ENV} is not set, so no model was called.`,
      };
    }

    return {
      models: { model, fastModel: { ...model, modelName: fastModelArgument } },
    };
  }

  const llmType: string | undefined = nonEmpty(env[GLOBAL_PROVIDER_TYPE_ENV]);

  if (!llmType) {
    return {
      skipped: `No provider is named: name one with --llm-type=<type> and --model=<name>, its key in ${MODEL_API_KEY_ENV}, or set the server's own in config.env (${GLOBAL_PROVIDER_TYPE_ENV} and ${GLOBAL_PROVIDER_API_KEY_ENV}). No model was called.`,
    };
  }

  const fastModelName: string | undefined =
    fastModelArgument || nonEmpty(env[GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV]);

  if (!fastModelName) {
    throw new EvalUsageError(
      `Name the fast model to try with --fast-model=<name>, or set ${GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV}.`,
    );
  }

  const model: PinnedModelOptions = {
    llmType: parseLlmType(llmType),
    modelName: nonEmpty(env[GLOBAL_PROVIDER_MODEL_NAME_ENV]),
    baseUrl: nonEmpty(env[GLOBAL_PROVIDER_BASE_URL_ENV]),
    apiKey: nonEmpty(env[GLOBAL_PROVIDER_API_KEY_ENV]),
  };

  if (needsApiKey(model.llmType) && !model.apiKey) {
    return {
      skipped: `${GLOBAL_PROVIDER_API_KEY_ENV} is not set, so no model was called.`,
    };
  }

  return {
    models: { model, fastModel: { ...model, modelName: fastModelName } },
  };
}
