import AIService, {
  AILogRequest,
  getModelNameForCall,
} from "../../../Server/Services/AIService";
import LlmLogService from "../../../Server/Services/LlmLogService";
import LlmProviderService from "../../../Server/Services/LlmProviderService";
import ProjectService from "../../../Server/Services/ProjectService";
import { DATA_SECURITY_FAST_MODEL_FEATURES } from "../../../Server/Utils/AI/DataSecurity/DataSecurityAiCall";
import LLMService, {
  LLMProviderConfig,
} from "../../../Server/Utils/LLM/LLMService";
import logger from "../../../Server/Utils/Logger";
import LlmLog from "../../../Models/DatabaseModels/LlmLog";
import LlmProvider from "../../../Models/DatabaseModels/LlmProvider";
import Project from "../../../Models/DatabaseModels/Project";
import { DataSecurityAiFeature } from "../../../Types/DataSecurity/DataSecurityAiFeatures";
import LlmType from "../../../Types/LLM/LlmType";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import fs from "fs";
import path from "path";

/*
 * A SMALLER MODEL FOR THE SHORT CALLS (#12383).
 *
 * Every call of every feature ran on the provider's one Model Name, a
 * classification of 20 tokens out as much as an investigation. A provider
 * may now name a Fast Model Name, and the short, bounded calls ask for it
 * (AILogRequest.useFastModel): the confidence classification and the grade
 * after an investigation, a postmortem's template pick, an Ask AI title,
 * and Data Security's group names, owner proposals and field suggestions.
 *
 * Here: which model a call is sent to, and which its AI Log names, with and
 * without one; that nothing else changes for a provider without one; and
 * which calls ask - an allowlist kept where the calls are made, read here
 * from their source, so a new one is a decision this test sees.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

let provider: LlmProvider;
let completion: SpyInstance<typeof LLMService.getCompletion>;
let logged: Array<LlmLog>;
let metrics: Array<{ model?: string | undefined; outcome: string }>;

function providerWith(values: Record<string, unknown> = {}): LlmProvider {
  return {
    id: ObjectID.generate(),
    name: "Production Anthropic",
    llmType: LlmType.Anthropic,
    apiKey: "sk-ant-test",
    modelName: "claude-sonnet-5-5",
    isGlobalLlm: false,
    costPerMillionTokensInUSDCents: 0,
    ...values,
  } as unknown as LlmProvider;
}

function sentConfig(): LLMProviderConfig {
  return completion.mock.calls[0]![0].llmProviderConfig;
}

async function ask(data: Partial<AILogRequest> = {}): Promise<void> {
  await AIService.executeWithLogging({
    projectId: PROJECT_ID,
    // A label no budget counts: the model a call runs on is not the label's.
    feature: "Chat Title",
    messages: [{ role: "user", content: "title this conversation" }],
    maxTokens: 20,
    ...data,
  });
}

beforeEach(() => {
  provider = providerWith();
  logged = [];
  metrics = [];

  jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
    id: PROJECT_ID,
    enableAi: true,
  } as unknown as Project);
  jest
    .spyOn(LlmProviderService, "getProviderForChat")
    .mockImplementation(async () => {
      return provider;
    });
  completion = jest.spyOn(LLMService, "getCompletion").mockResolvedValue({
    content: "confident",
    usage: { promptTokens: 10, completionTokens: 1, totalTokens: 11 },
  } as never);
  jest
    .spyOn(LlmLogService, "create")
    .mockImplementation(async (data: { data: LlmLog }) => {
      logged.push(data.data);
      return data.data;
    });
  jest
    .spyOn(
      AIService as unknown as {
        recordGenAiMetrics: (data: {
          model?: string | undefined;
          outcome: string;
        }) => void;
      },
      "recordGenAiMetrics",
    )
    .mockImplementation(
      (data: { model?: string | undefined; outcome: string }): void => {
        metrics.push({ model: data.model, outcome: data.outcome });
      },
    );
  // The day's usage, read before each call: nothing used yet.
  jest.spyOn(LlmLogService, "getRepository").mockReturnValue({
    manager: {
      query: async (): Promise<Array<Record<string, unknown>>> => {
        return [
          {
            total: "0",
            totalTokens: "0",
            cacheRead: "0",
            cacheWrite: "0",
            billedCostInUSDCents: "0",
          },
        ];
      },
    },
  } as unknown as ReturnType<typeof LlmLogService.getRepository>);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a call that asks for the fast model", () => {
  test("runs on the provider's Fast Model Name, and its AI Log and metrics name it", async () => {
    provider = providerWith({ fastModelName: "claude-haiku-5-5" });

    await ask({ useFastModel: true });

    expect(sentConfig().modelName).toBe("claude-haiku-5-5");
    expect(
      logged.map((log: LlmLog) => {
        return log.modelName;
      }),
    ).toEqual(["claude-haiku-5-5"]);
    expect(metrics).toEqual([
      { model: "claude-haiku-5-5", outcome: "success" },
    ]);
  });

  test("the model the provider says answered is the one its AI Log keeps, as for every call", async () => {
    provider = providerWith({ fastModelName: "claude-haiku-5-5" });
    completion.mockResolvedValue({
      content: "confident",
      modelName: "claude-haiku-5-5-20261101",
      usage: { promptTokens: 10, completionTokens: 1, totalTokens: 11 },
    } as never);

    await ask({ useFastModel: true });

    expect(logged[0]!.modelName).toBe("claude-haiku-5-5-20261101");
  });

  test("on a provider with none, runs on its Model Name, as before", async () => {
    await ask({ useFastModel: true });

    expect(sentConfig().modelName).toBe("claude-sonnet-5-5");
    expect(logged[0]!.modelName).toBe("claude-sonnet-5-5");
  });

  test("a Fast Model Name of only spaces is none", async () => {
    provider = providerWith({ fastModelName: "   " });

    await ask({ useFastModel: true });

    expect(sentConfig().modelName).toBe("claude-sonnet-5-5");
  });

  test("on a provider with neither, leaves the model to the provider's type, as before", async () => {
    provider = providerWith({ modelName: undefined });

    await ask({ useFastModel: true });

    expect(sentConfig()).not.toHaveProperty("modelName");
  });

  test("a call that fails names the fast model in its metrics", async () => {
    provider = providerWith({ fastModelName: "claude-haiku-5-5" });
    completion.mockRejectedValue(new Error("model not found"));

    await expect(ask({ useFastModel: true })).rejects.toThrow();

    expect(metrics).toEqual([{ model: "claude-haiku-5-5", outcome: "error" }]);
    expect(logged[0]!.modelName).toBe("claude-haiku-5-5");
  });
});

describe("every other call", () => {
  test.each([
    ["one that does not say", {}],
    ["one that says no", { useFastModel: false }],
  ])(
    "%s keeps the Model Name, whatever the provider's Fast Model Name",
    async (_name: string, data: Partial<AILogRequest>) => {
      provider = providerWith({ fastModelName: "claude-haiku-5-5" });

      await ask({ feature: "Observability Chat", ...data });

      expect(sentConfig().modelName).toBe("claude-sonnet-5-5");
      expect(logged[0]!.modelName).toBe("claude-sonnet-5-5");
      expect(metrics).toEqual([
        { model: "claude-sonnet-5-5", outcome: "success" },
      ]);
    },
  );
});

describe("getModelNameForCall", () => {
  test.each([
    [{ modelName: "m", fastModelName: "f" }, true, "f"],
    [{ modelName: "m", fastModelName: "f" }, false, "m"],
    [{ modelName: "m", fastModelName: "f" }, undefined, "m"],
    [{ modelName: "m", fastModelName: "" }, true, "m"],
    [{ modelName: "m", fastModelName: " f " }, true, "f"],
    [{ modelName: "m" }, true, "m"],
    [{ fastModelName: "f" }, true, "f"],
    [{ fastModelName: "f" }, false, undefined],
    [{ modelName: "" }, true, undefined],
  ])(
    "%p, asking for the fast model: %p, runs on %p",
    (
      models: { modelName?: string; fastModelName?: string },
      useFastModel: boolean | undefined,
      expected: string | undefined,
    ) => {
      expect(
        getModelNameForCall({
          provider: models as LlmProvider,
          useFastModel: useFastModel,
        }),
      ).toBe(expected);
    },
  );
});

/*
 * The allowlist. Each short call is made in one place, and asks there;
 * nothing else in the server asks. A call added to the list is a decision:
 * it belongs in this test, in the docs' list (LLM Providers, "A smaller
 * model for short calls") and in AILogRequest.useFastModel's description.
 */
describe("the calls that ask for the fast model", () => {
  const SERVER_ROOT: string = path.resolve(__dirname, "../../../Server");

  const ASKING: Array<string> = [
    "Utils/AI/Chat/ChatAgentRunner.ts",
    "Utils/AI/DataSecurity/DataSecurityAiCall.ts",
    "Utils/AI/SRE/ConfidenceSignal.ts",
    "Utils/AI/SRE/InvestigationGrader.ts",
    "Utils/AI/SRE/PostmortemTemplatePick.ts",
  ];

  function serverFiles(directory: string): Array<string> {
    return fs
      .readdirSync(directory, { withFileTypes: true })
      .flatMap((entry: fs.Dirent): Array<string> => {
        const full: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          return entry.name === "node_modules" ? [] : serverFiles(full);
        }

        return entry.name.endsWith(".ts") ? [full] : [];
      });
  }

  test("are made in these files, and in no other", () => {
    const asksForTheFastModel: RegExp = /useFastModel:/;
    const asking: Array<string> = serverFiles(SERVER_ROOT)
      .map((file: string): string => {
        return path.relative(SERVER_ROOT, file).split(path.sep).join("/");
      })
      .filter((file: string): boolean => {
        // AIService reads the ask, and makes none.
        return (
          file !== "Services/AIService.ts" &&
          asksForTheFastModel.test(
            fs.readFileSync(path.join(SERVER_ROOT, file), "utf8"),
          )
        );
      })
      .sort();

    expect(asking).toEqual(ASKING);
  });

  test.each([
    [
      "Utils/AI/SRE/ConfidenceSignal.ts",
      "AI_CONFIDENCE_CLASSIFICATION_FEATURE",
    ],
    ["Utils/AI/SRE/InvestigationGrader.ts", "AI_INVESTIGATION_GRADING_FEATURE"],
    [
      "Utils/AI/SRE/PostmortemTemplatePick.ts",
      "POSTMORTEM_TEMPLATE_PICK_FEATURE",
    ],
    ["Utils/AI/Chat/ChatAgentRunner.ts", "CHAT_TITLE_FEATURE"],
  ])("%s asks once, in its %s call", (file: string, feature: string) => {
    const source: string = fs.readFileSync(
      path.join(SERVER_ROOT, file),
      "utf8",
    );
    const asks: Array<string> = source.match(/useFastModel: true,/g) || [];

    expect(asks).toHaveLength(1);

    // The call that asks is the one filed under the feature.
    const call: string = source.slice(
      source.lastIndexOf(
        "executeWithLogging(",
        source.indexOf("useFastModel: true,"),
      ),
      source.indexOf("useFastModel: true,"),
    );

    expect(call).toContain(`feature: ${feature},`);
  });

  test("Data Security asks for a group's name, a store's owners and a field's data types, and nothing else", () => {
    expect(Array.from(DATA_SECURITY_FAST_MODEL_FEATURES).sort()).toEqual(
      [
        DataSecurityAiFeature.NameIssueGroup,
        DataSecurityAiFeature.ProposeStoreOwners,
        DataSecurityAiFeature.SuggestFieldTypes,
      ].sort(),
    );
  });
});
