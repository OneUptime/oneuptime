import AIService, {
  AILogRequest,
  getCostPerMillionTokensForCall,
} from "../../../Server/Services/AIService";
import AIBillingService from "../../../Server/Services/AIBillingService";
import LlmLogService from "../../../Server/Services/LlmLogService";
import LlmProviderService from "../../../Server/Services/LlmProviderService";
import ProjectService from "../../../Server/Services/ProjectService";
import AiCreditsUsedUpOwnerNotice from "../../../Server/Utils/AI/AiCreditsUsedUpOwnerNotice";
import ProjectAiDailyLimitOwnerNotice from "../../../Server/Utils/AI/ProjectAiDailyLimitOwnerNotice";
import LLMService, { LLMUsage } from "../../../Server/Utils/LLM/LLMService";
import logger from "../../../Server/Utils/Logger";
import LlmLog from "../../../Models/DatabaseModels/LlmLog";
import LlmProvider from "../../../Models/DatabaseModels/LlmProvider";
import Project from "../../../Models/DatabaseModels/Project";
import LlmType from "../../../Types/LLM/LlmType";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A CALL ON THE FAST MODEL IS CHARGED THE FAST MODEL'S PRICE (#12611).
 *
 * A provider's short calls run on its Fast Model Name (#12383), and a
 * vendor's small model usually costs a fraction of its large one, but a
 * global provider had one price, Cost Per Million Tokens, and every call
 * was charged it. A provider may now set a Fast Model Cost Per Million
 * Tokens: a call that runs on the fast model is charged that, and every
 * other call, and a fast one while it is empty, the provider's price. The
 * AI Logs row keeps the price the call was charged at.
 *
 * Every AI call goes through AIService.executeWithLogging, and these hold
 * it to that: the AI Logs row's cost and price, and the project's AI
 * credits charged.
 */

type MockBillingGlobal = typeof globalThis & {
  __fastModelCostTestBillingEnabled: boolean;
};

jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__fastModelCostTestBillingEnabled = true;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return mockGlobal.__fastModelCostTestBillingEnabled;
    },
  });

  return mocked;
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

// $5 per million tokens, and a tenth of it for the small model.
const PRICE_IN_CENTS: number = 500;
const FAST_MODEL_PRICE_IN_CENTS: number = 50;

// A million fresh tokens: a call's cost is its price.
const A_MILLION_TOKENS: LLMUsage = {
  promptTokens: 990_000,
  completionTokens: 10_000,
  totalTokens: 1_000_000,
};

let project: Project;
let provider: LlmProvider;
let createLog: jest.SpyInstance;
let deduct: jest.SpyInstance;

function globalProvider(values: Record<string, unknown> = {}): LlmProvider {
  return {
    id: ObjectID.generate(),
    name: "OneUptime AI",
    llmType: LlmType.Anthropic,
    modelName: "claude-sonnet-5-5",
    fastModelName: "claude-haiku-5-5",
    isGlobalLlm: true,
    costPerMillionTokensInUSDCents: PRICE_IN_CENTS,
    ...values,
  } as unknown as LlmProvider;
}

// The AI Logs row the call wrote.
function writtenLog(): LlmLog {
  return (createLog.mock.calls[0]![0] as { data: LlmLog }).data;
}

async function ask(data: Partial<AILogRequest> = {}): Promise<void> {
  await AIService.executeWithLogging({
    projectId: PROJECT_ID,
    // A label no budget counts.
    feature: "Chat Title",
    messages: [{ role: "user", content: "title this conversation" }],
    ...data,
  });
}

beforeEach(() => {
  project = {
    id: PROJECT_ID,
    enableAi: true,
    aiCurrentBalanceInUSDCents: 100_000,
  } as unknown as Project;
  provider = globalProvider();

  jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(ProjectService, "findOneById").mockImplementation(async () => {
    return project;
  });
  jest
    .spyOn(LlmProviderService, "getProviderForChat")
    .mockImplementation(async () => {
      return provider;
    });
  jest.spyOn(LLMService, "getCompletion").mockImplementation(async () => {
    return { content: "Checkout errors", usage: A_MILLION_TOKENS };
  });
  createLog = jest
    .spyOn(LlmLogService, "create")
    .mockImplementation(async (data: { data: LlmLog }) => {
      return data.data;
    });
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
  deduct = jest
    .spyOn(ProjectService, "deductAiBalanceInUSDCents")
    .mockResolvedValue(undefined);
  jest
    .spyOn(AIBillingService, "rechargeIfBalanceIsLow")
    .mockResolvedValue(50_000 as never);
  jest
    .spyOn(AiCreditsUsedUpOwnerNotice, "notifyIfUsedUp")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectAiDailyLimitOwnerNotice, "notifyIfFirstToday")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a provider without a fast model price bills as before", () => {
  test("a call on the fast model is charged the provider's price", async () => {
    await ask({ useFastModel: true });

    expect(writtenLog().modelName).toBe("claude-haiku-5-5");
    expect(writtenLog().costInUSDCents).toBe(PRICE_IN_CENTS);
    expect(writtenLog().costPerMillionTokensInUSDCents).toBe(PRICE_IN_CENTS);
    expect(writtenLog().wasBilled).toBe(true);
    expect(deduct).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      amountInUSDCents: PRICE_IN_CENTS,
    });
  });

  test("an empty price is none", async () => {
    provider = globalProvider({
      fastModelCostPerMillionTokensInUSDCents: null,
    });

    await ask({ useFastModel: true });

    expect(writtenLog().costInUSDCents).toBe(PRICE_IN_CENTS);
  });
});

describe("a provider with a fast model price", () => {
  beforeEach(() => {
    provider = globalProvider({
      fastModelCostPerMillionTokensInUSDCents: FAST_MODEL_PRICE_IN_CENTS,
    });
  });

  test("charges a call on the fast model that price, in its AI Log and from the project's AI credits", async () => {
    await ask({ useFastModel: true });

    const log: LlmLog = writtenLog();

    expect(log.modelName).toBe("claude-haiku-5-5");
    expect(log.costInUSDCents).toBe(FAST_MODEL_PRICE_IN_CENTS);
    expect(log.costPerMillionTokensInUSDCents).toBe(FAST_MODEL_PRICE_IN_CENTS);
    expect(log.wasBilled).toBe(true);
    expect(deduct).toHaveBeenCalledTimes(1);
    expect(deduct).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      amountInUSDCents: FAST_MODEL_PRICE_IN_CENTS,
    });
  });

  test.each([
    ["one that does not ask for the fast model", {}],
    ["one that asks not to", { useFastModel: false }],
  ])(
    "charges every other call, %s, the provider's price",
    async (_name: string, data: Partial<AILogRequest>) => {
      await ask({ feature: "Observability Chat", ...data });

      expect(writtenLog().modelName).toBe("claude-sonnet-5-5");
      expect(writtenLog().costInUSDCents).toBe(PRICE_IN_CENTS);
      expect(writtenLog().costPerMillionTokensInUSDCents).toBe(PRICE_IN_CENTS);
      expect(deduct).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        amountInUSDCents: PRICE_IN_CENTS,
      });
    },
  );

  test("a call that asks for the fast model of a provider with no Fast Model Name runs on its Model Name, at its price", async () => {
    provider = globalProvider({
      fastModelName: undefined,
      fastModelCostPerMillionTokensInUSDCents: FAST_MODEL_PRICE_IN_CENTS,
    });

    await ask({ useFastModel: true });

    expect(writtenLog().modelName).toBe("claude-sonnet-5-5");
    expect(writtenLog().costInUSDCents).toBe(PRICE_IN_CENTS);
  });

  test("a free fast model charges nothing, and needs no AI credits", async () => {
    provider = globalProvider({ fastModelCostPerMillionTokensInUSDCents: 0 });
    project = {
      id: PROJECT_ID,
      enableAi: true,
      aiCurrentBalanceInUSDCents: 0,
    } as unknown as Project;

    await ask({ useFastModel: true });

    expect(writtenLog().wasBilled).toBeFalsy();
    expect(writtenLog().costPerMillionTokensInUSDCents).toBeUndefined();
    expect(deduct).not.toHaveBeenCalled();
  });
});

describe("a call nobody is billed for", () => {
  test("on a project's own provider, keeps no price, whatever the provider says", async () => {
    provider = globalProvider({
      isGlobalLlm: false,
      fastModelCostPerMillionTokensInUSDCents: FAST_MODEL_PRICE_IN_CENTS,
    });

    await ask({ useFastModel: true });

    expect(writtenLog().wasBilled).toBeFalsy();
    expect(writtenLog().costPerMillionTokensInUSDCents).toBeUndefined();
    expect(deduct).not.toHaveBeenCalled();
  });
});

describe("getCostPerMillionTokensForCall", () => {
  test.each([
    [{ fastModelName: "f", fast: 50 }, true, 50],
    [{ fastModelName: "f", fast: 50 }, false, 500],
    [{ fastModelName: "f", fast: 50 }, undefined, 500],
    [{ fastModelName: "f", fast: 0 }, true, 0],
    [{ fastModelName: "f", fast: null }, true, 500],
    [{ fastModelName: "f", fast: undefined }, true, 500],
    [{ fastModelName: "f", fast: -1 }, true, 500],
    [{ fastModelName: "  ", fast: 50 }, true, 500],
    [{ fastModelName: undefined, fast: 50 }, true, 500],
  ])(
    "%p, asking for the fast model: %p, costs %p",
    (
      models: {
        fastModelName: string | undefined;
        fast: number | null | undefined;
      },
      useFastModel: boolean | undefined,
      expected: number,
    ) => {
      expect(
        getCostPerMillionTokensForCall({
          provider: {
            fastModelName: models.fastModelName,
            costPerMillionTokensInUSDCents: PRICE_IN_CENTS,
            fastModelCostPerMillionTokensInUSDCents: models.fast,
          } as unknown as LlmProvider,
          useFastModel: useFastModel,
        }),
      ).toBe(expected);
    },
  );

  test("a provider with no price is free, its fast model too unless it has one", () => {
    expect(
      getCostPerMillionTokensForCall({
        provider: { fastModelName: "f" } as LlmProvider,
        useFastModel: true,
      }),
    ).toBe(0);
  });
});

/*
 * The provider an AI call is made with is read by LlmProviderService, and
 * each of its reads that selects the Fast Model Name selects the fast
 * model's price too: a read that left it out would charge the provider's
 * price again, silently.
 */
describe("the provider reads AI calls are made with", () => {
  test("select the fast model's price wherever they select its name", () => {
    const source: string = fs.readFileSync(
      path.resolve(__dirname, "../../../Server/Services/LlmProviderService.ts"),
      "utf8",
    );
    const names: number = (source.match(/fastModelName: true,/g) || []).length;
    const prices: number = (
      source.match(/fastModelCostPerMillionTokensInUSDCents: true,/g) || []
    ).length;

    expect(names).toBeGreaterThan(0);
    expect(prices).toBe(names);
  });
});
