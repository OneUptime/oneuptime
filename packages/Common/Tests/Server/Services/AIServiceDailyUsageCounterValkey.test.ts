import AIService, {
  AI_ALERT_INVESTIGATION_FEATURE,
  AI_CODE_FIX_FEATURE,
  AI_INCIDENT_INVESTIGATION_FEATURE,
  AI_INVESTIGATION_GRADING_FEATURE,
  AutonomousBudgetStatus,
  getDailyUsageLanes,
  ProjectAiDailyLimitStatus,
} from "../../../Server/Services/AIService";
import AIBillingService from "../../../Server/Services/AIBillingService";
import LlmLogService from "../../../Server/Services/LlmLogService";
import LlmProviderService from "../../../Server/Services/LlmProviderService";
import ProjectService from "../../../Server/Services/ProjectService";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import AiCreditsUsedUpOwnerNotice from "../../../Server/Utils/AI/AiCreditsUsedUpOwnerNotice";
import AiDailyUsageCounter, {
  AiDailyUsageLane,
} from "../../../Server/Utils/AI/AiDailyUsageCounter";
import ProjectAiDailyLimitOwnerNotice, {
  ProjectAiDailyLimitNoticeOutcome,
} from "../../../Server/Utils/AI/ProjectAiDailyLimitOwnerNotice";
import LLMService, {
  LLMCompletionResponse,
  LLMUsage,
} from "../../../Server/Utils/LLM/LLMService";
import LlmLog from "../../../Models/DatabaseModels/LlmLog";
import LlmProvider from "../../../Models/DatabaseModels/LlmProvider";
import Project from "../../../Models/DatabaseModels/Project";
import OneUptimeDate from "../../../Types/Date";
import LlmLogStatus from "../../../Types/LlmLogStatus";
import LlmType from "../../../Types/LLM/LlmType";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * THE DAILY AI LIMITS, CHECKED AGAINST A RUNNING COUNT (#12384), through
 * AIService.executeWithLogging - every AI call's way to a model - against a
 * REAL Valkey.
 *
 * A project's own daily AI limits, and the daily token limits of its
 * incident and alert lanes, are checked before every model call. Each check
 * summed the project's AI Logs since midnight UTC: one aggregate per call,
 * over more rows with every call of the day. The day's usage is now a
 * running count in Valkey (AiDailyUsageCounter): built from the AI Logs at
 * the day's first check, counted up by every call that completes, and
 * summed from the AI Logs again at most once a minute.
 *
 * The AI Logs here are rows behind a fake database that answers
 * LlmLogService's own aggregates (the real SQL is built and run against it)
 * and counts each one: the number of aggregates is what this change is
 * about. Writing an AI Log adds a row, as LlmLogService.create would.
 *
 * It needs Valkey or Redis: CI's test-setup.sh starts one on localhost:6310
 * and `npm test` exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16384:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16384 \
 *     npx jest Tests/Server/Services/AIServiceDailyUsageCounterValkey.test.ts
 *
 * Every key it writes belongs to a project id made for it, and is deleted
 * afterwards.
 */

type MockBillingGlobal = typeof globalThis & {
  __aiDailyUsageCounterTestBillingEnabled: boolean;
};

jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__aiDailyUsageCounterTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return mockGlobal.__aiDailyUsageCounterTestBillingEnabled;
    },
  });

  return mocked;
});

function setBillingEnabled(value: boolean): void {
  (globalThis as MockBillingGlobal).__aiDailyUsageCounterTestBillingEnabled =
    value;
}

jest.setTimeout(60_000);

// Ask AI's label in the AI Logs (ChatAgentRunner's OBSERVABILITY_CHAT_FEATURE).
const ASK_AI_FEATURE: string = "Observability Chat";
const SONNET: string = "claude-sonnet-4-5";
const GPT: string = "gpt-4o";
const ANSWERED: string = "answered";

// Mid-afternoon, UTC.
const AFTERNOON: Date = new Date("2026-12-03T15:30:00.000Z");

// An AI Logs row, as the aggregates read it.
interface AiLogRow {
  projectId: string;
  createdAt: Date;
  feature: string;
  incidentId: string | null;
  alertId: string | null;
  aiRunId: string | null;
  modelName: string | null;
  totalTokens: number;
  cachedInputTokens: number;
  cacheCreationTokens: number;
  costInUSDCents: number;
  wasBilled: boolean;
  status: LlmLogStatus | null;
}

type Aggregate = "project" | "incident lane" | "alert lane";

let clock: Date = AFTERNOON;
let aiLogs: Array<AiLogRow> = [];
// What started each AIRun the lane aggregates look a row's aiRunId up in.
let runTriggers: Map<string, "incident" | "alert"> = new Map();
// Every aggregate of the AI Logs that ran, in order.
let aggregates: Array<Aggregate> = [];
let projectValues: Record<string, unknown> = {};

let completion: jest.SpyInstance;
let tellOwners: jest.SpyInstance;

const projects: Array<ObjectID> = [];

function newProject(values: Record<string, unknown>): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  projectValues = values;
  return projectId;
}

/*
 * The lane each branch of LlmLogService's lane aggregate selects, by the
 * clause that opens it.
 */
const INCIDENT_LANE_CLAUSE: string =
  'AND (("log"."incidentId" IS NOT NULL AND "log"."alertId" IS NULL) OR';
const ALERT_LANE_CLAUSE: string =
  'AND (("log"."incidentId" IS NULL AND "log"."alertId" IS NOT NULL) OR';

/*
 * The AI Logs' answer to one of LlmLogService's usage aggregates: each
 * model's sums, as strings, as PostgreSQL answers a SUM of integers.
 */
function answerAggregate(
  sql: string,
  params: Array<unknown>,
): Array<Record<string, unknown>> {
  if (!sql.includes('FROM "LlmLog" AS "log"')) {
    throw new Error(`Not an aggregate of the AI Logs: ${sql}`);
  }

  const projectId: string = String(params[0]);
  const since: number = (params[1] as Date).getTime();

  const today: Array<AiLogRow> = aiLogs.filter((row: AiLogRow): boolean => {
    return row.projectId === projectId && row.createdAt.getTime() >= since;
  });

  if (sql.includes('AS "billedCostInUSDCents"')) {
    aggregates.push("project");
    return sumByModel(today, "totalTokens", true);
  }

  let lane: "incident" | "alert";

  if (sql.includes(INCIDENT_LANE_CLAUSE)) {
    lane = "incident";
  } else if (sql.includes(ALERT_LANE_CLAUSE)) {
    lane = "alert";
  } else {
    throw new Error(`An aggregate of no lane this test knows: ${sql}`);
  }

  aggregates.push(`${lane} lane`);

  const features: Array<string> = params[2] as Array<string>;
  const legacyFeatures: Array<string> = params[3] as Array<string>;

  return sumByModel(
    today.filter((row: AiLogRow): boolean => {
      if (!features.includes(row.feature)) {
        return false;
      }

      const subject: string | null =
        lane === "incident" ? row.incidentId : row.alertId;
      const other: string | null =
        lane === "incident" ? row.alertId : row.incidentId;

      if (subject) {
        return !other;
      }

      if (other) {
        return false;
      }

      return (
        legacyFeatures.includes(row.feature) ||
        (row.aiRunId !== null && runTriggers.get(row.aiRunId) === lane)
      );
    }),
    "total",
    false,
  );
}

function sumByModel(
  rows: Array<AiLogRow>,
  tokensColumn: "totalTokens" | "total",
  withBilledCents: boolean,
): Array<Record<string, unknown>> {
  const sums: Map<
    string,
    {
      modelName: string | null;
      tokens: number;
      cacheRead: number;
      cacheWrite: number;
      billedCents: number;
    }
  > = new Map();

  for (const row of rows) {
    const key: string = JSON.stringify(row.modelName);
    const sum: {
      modelName: string | null;
      tokens: number;
      cacheRead: number;
      cacheWrite: number;
      billedCents: number;
    } = sums.get(key) || {
      modelName: row.modelName,
      tokens: 0,
      cacheRead: 0,
      cacheWrite: 0,
      billedCents: 0,
    };

    sum.tokens += row.totalTokens;
    sum.cacheRead += row.cachedInputTokens;
    sum.cacheWrite += row.cacheCreationTokens;
    sum.billedCents += row.wasBilled ? row.costInUSDCents : 0;
    sums.set(key, sum);
  }

  return Array.from(sums.values()).map(
    (sum: {
      modelName: string | null;
      tokens: number;
      cacheRead: number;
      cacheWrite: number;
      billedCents: number;
    }): Record<string, unknown> => {
      return {
        modelName: sum.modelName,
        [tokensColumn]: String(sum.tokens),
        cacheRead: String(sum.cacheRead),
        cacheWrite: String(sum.cacheWrite),
        ...(withBilledCents
          ? { billedCostInUSDCents: String(sum.billedCents) }
          : {}),
      };
    },
  );
}

function ownProvider(): LlmProvider {
  return {
    id: ObjectID.generate(),
    name: "Our OpenAI",
    llmType: LlmType.OpenAI,
    isGlobalLlm: false,
    costPerMillionTokensInUSDCents: 0,
  } as unknown as LlmProvider;
}

// OneUptime's own provider on Cloud: billed to the project's AI credits.
function billedGlobalProvider(
  costPerMillionTokensInUSDCents: number,
): LlmProvider {
  return {
    id: ObjectID.generate(),
    name: "OneUptime AI",
    llmType: LlmType.OpenAI,
    isGlobalLlm: true,
    costPerMillionTokensInUSDCents,
  } as unknown as LlmProvider;
}

interface AiCall {
  projectId: ObjectID;
  feature?: string | undefined;
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  aiRunId?: ObjectID | undefined;
  modelName?: string | undefined;
  usage?: Partial<LLMUsage> | undefined;
}

// One AI call through executeWithLogging: "answered", or why it was refused.
async function tryCall(call: AiCall): Promise<string> {
  completion.mockResolvedValue({
    content: "the model answered",
    modelName: call.modelName || SONNET,
    usage: {
      promptTokens: 0,
      completionTokens: 0,
      totalTokens: 1_000,
      ...call.usage,
    },
  } as LLMCompletionResponse);

  try {
    await AIService.executeWithLogging({
      projectId: call.projectId,
      feature: call.feature || ASK_AI_FEATURE,
      incidentId: call.incidentId,
      alertId: call.alertId,
      aiRunId: call.aiRunId,
      messages: [{ role: "user", content: "what broke?" }],
    });

    return ANSWERED;
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

async function answered(call: AiCall): Promise<void> {
  expect(await tryCall(call)).toBe(ANSWERED);
}

function tokens(totalTokens: number): Partial<LLMUsage> {
  return { totalTokens };
}

// Read without Valkey: what every check read before, from the AI Logs.
async function withoutValkey<T>(read: () => Promise<T>): Promise<T> {
  const before: number = aggregates.length;
  const notConnected: jest.SpyInstance = jest
    .spyOn(Redis, "isConnected")
    .mockReturnValue(false);

  try {
    return await read();
  } finally {
    notConnected.mockRestore();
    aggregates.splice(before);
  }
}

function projectDayStatus(
  projectId: ObjectID,
): Promise<ProjectAiDailyLimitStatus> {
  return AIService.getProjectDailyLimitStatus({ projectId });
}

function incidentLaneStatus(
  projectId: ObjectID,
): Promise<AutonomousBudgetStatus> {
  return AIService.getAutonomousDailyBudgetStatus(projectId, {
    incidentId: ObjectID.generate(),
  });
}

function projectKey(projectId: ObjectID): string {
  return AiDailyUsageCounter.getProjectKey(
    projectId,
    AiDailyUsageCounter.getDayId(clock),
  );
}

function laneKey(projectId: ObjectID, lane: AiDailyUsageLane): string {
  return AiDailyUsageCounter.getLaneKey(
    projectId,
    lane,
    AiDailyUsageCounter.getDayId(clock),
  );
}

// A minute later, as far as the counts can tell: the key's marker is gone.
async function aMinuteLater(key: string): Promise<void> {
  await Redis.getClient()!.del(AiDailyUsageCounter.getMarkerKey(key));
}

beforeAll(async () => {
  await Redis.connect();
});

beforeEach(() => {
  setBillingEnabled(false);
  clock = AFTERNOON;
  aiLogs = [];
  runTriggers = new Map();
  aggregates = [];
  projectValues = {};

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock.getTime());
  });

  jest.spyOn(LlmLogService, "getRepository").mockReturnValue({
    manager: {
      query: async (
        sql: string,
        params: Array<unknown>,
      ): Promise<Array<Record<string, unknown>>> => {
        return answerAggregate(sql, params);
      },
    },
  } as unknown as ReturnType<typeof LlmLogService.getRepository>);

  jest
    .spyOn(LlmLogService, "create")
    .mockImplementation(async (createBy: CreateBy<LlmLog>): Promise<LlmLog> => {
      const log: LlmLog = createBy.data;

      aiLogs.push({
        projectId: log.projectId!.toString(),
        createdAt: OneUptimeDate.getCurrentDate(),
        feature: log.feature || "",
        incidentId: log.incidentId?.toString() || null,
        alertId: log.alertId?.toString() || null,
        aiRunId: log.aiRunId?.toString() || null,
        modelName: log.modelName ?? null,
        totalTokens: log.totalTokens || 0,
        cachedInputTokens: log.cachedInputTokens || 0,
        cacheCreationTokens: log.cacheCreationTokens || 0,
        costInUSDCents: log.costInUSDCents || 0,
        wasBilled: log.wasBilled === true,
        status: log.status ?? null,
      });

      return log;
    });

  jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation(async (): Promise<Project | null> => {
      return {
        id: projects[projects.length - 1],
        enableAi: true,
        aiCurrentBalanceInUSDCents: 1_000_000,
        ...projectValues,
      } as unknown as Project;
    });

  jest
    .spyOn(LlmProviderService, "getProviderForChat")
    .mockResolvedValue(ownProvider());
  jest
    .spyOn(LlmProviderService, "getLLMProviderForProject")
    .mockResolvedValue(ownProvider());

  completion = jest.spyOn(LLMService, "getCompletion");

  jest
    .spyOn(ProjectService, "deductAiBalanceInUSDCents")
    .mockResolvedValue(undefined);
  jest
    .spyOn(AIBillingService, "rechargeIfBalanceIsLow")
    .mockResolvedValue(1_000_000 as never);
  jest
    .spyOn(AiCreditsUsedUpOwnerNotice, "notifyIfUsedUp")
    .mockResolvedValue(undefined as never);
  tellOwners = jest
    .spyOn(ProjectAiDailyLimitOwnerNotice, "notifyIfFirstToday")
    .mockResolvedValue(ProjectAiDailyLimitNoticeOutcome.Told);
});

afterEach(() => {
  jest.restoreAllMocks();
  setBillingEnabled(false);
});

afterAll(async () => {
  const client: ClientType | null = Redis.getClient();

  if (client) {
    for (const projectId of projects) {
      const keys: Array<string> = await client.keys(
        `ai:daily-usage:*${projectId.toString()}*`,
      );

      if (keys.length > 0) {
        await client.del(...keys);
      }
    }
  }

  await Redis.disconnect();
});

describe("a project's daily AI limits, checked against the running count", () => {
  test("20 AI calls sum the AI Logs once, where each of them summed them before", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 1_000_000 });

    for (let index: number = 0; index < 20; index++) {
      await answered({ projectId, usage: tokens(1_200) });
    }

    expect(completion).toHaveBeenCalledTimes(20);
    // The day's first check built the count; the other 19 read it.
    expect(aggregates).toEqual(["project"]);

    const status: ProjectAiDailyLimitStatus = await projectDayStatus(projectId);

    expect(status.usage).toEqual({
      usedTokensToday: 24_000,
      spentTodayInUSDCents: 0,
    });
    expect(aggregates).toEqual(["project"]);

    // What the AI Logs' own aggregate says.
    expect(
      (
        await withoutValkey(() => {
          return projectDayStatus(projectId);
        })
      ).usage,
    ).toEqual(status.usage);
  });

  test("without Valkey, every check sums the AI Logs, as before, and the limit still stops AI", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 5_000 });
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const outcomes: Array<string> = [];

    for (let index: number = 0; index < 4; index++) {
      outcomes.push(await tryCall({ projectId, usage: tokens(2_000) }));
    }

    expect(outcomes).toEqual([
      ANSWERED,
      ANSWERED,
      ANSWERED,
      expect.stringContaining("6,000 of 5,000 tokens used today"),
    ]);
    expect(aggregates).toEqual(["project", "project", "project", "project"]);
    expect(
      await Redis.getClient()!.keys(`ai:daily-usage:*${projectId.toString()}*`),
    ).toEqual([]);
  });

  test("the call that crosses the token limit finishes; the next is refused, from the count, and the owners are told", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 5_000 });
    const outcomes: Array<string> = [];

    for (let index: number = 0; index < 4; index++) {
      outcomes.push(await tryCall({ projectId, usage: tokens(2_000) }));
    }

    expect(outcomes).toEqual([
      ANSWERED,
      ANSWERED,
      ANSWERED,
      expect.stringContaining(
        "This project has reached its daily AI token limit: 6,000 of 5,000 tokens used today.",
      ),
    ]);
    expect(completion).toHaveBeenCalledTimes(3);
    expect(aggregates).toEqual(["project"]);
    expect(tellOwners).toHaveBeenCalledTimes(1);

    // The refusal is in the AI Logs, with no tokens: it counts for nothing.
    expect(aiLogs[aiLogs.length - 1]).toMatchObject({
      status: LlmLogStatus.BudgetExceeded,
      totalTokens: 0,
    });
    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      6_000,
    );
    expect(aggregates).toEqual(["project"]);
  });

  test("a call the model failed counts for nothing", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 5_000 });

    await answered({ projectId, usage: tokens(1_000) });

    completion.mockRejectedValue(new Error("socket hang up"));

    await expect(
      AIService.executeWithLogging({
        projectId,
        feature: ASK_AI_FEATURE,
        messages: [{ role: "user", content: "what broke?" }],
      }),
    ).rejects.toThrow();

    expect(aiLogs[aiLogs.length - 1]).toMatchObject({
      status: LlmLogStatus.Error,
      totalTokens: 0,
    });
    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      1_000,
    );
    expect(aggregates).toEqual(["project"]);
  });

  test("counts as the AI Logs aggregate does: each model's cached tokens at its own weights, weighed once for the day", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 100_000_000 });

    for (let index: number = 0; index < 7; index++) {
      await answered({
        projectId,
        modelName: SONNET,
        usage: {
          totalTokens: 1_003 + index,
          cachedInputTokens: 333 + index,
          cacheCreationTokens: 77,
        },
      });
      await answered({
        projectId,
        modelName: GPT,
        usage: { totalTokens: 905, cachedInputTokens: 451 + index },
      });
    }

    const counted: ProjectAiDailyLimitStatus =
      await projectDayStatus(projectId);
    const fromAiLogs: ProjectAiDailyLimitStatus = await withoutValkey(() => {
      return projectDayStatus(projectId);
    });

    expect(counted.usage).toEqual(fromAiLogs.usage);
    expect(aggregates).toEqual(["project"]);
  });

  test("AI calls that complete at once are each counted", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 100_000_000 });

    // The day's first check builds the count.
    await answered({ projectId, usage: tokens(1_000) });

    completion.mockResolvedValue({
      content: "the model answered",
      modelName: SONNET,
      usage: { promptTokens: 0, completionTokens: 0, totalTokens: 1_500 },
    } as LLMCompletionResponse);

    await Promise.all(
      Array.from({ length: 24 }, () => {
        return AIService.executeWithLogging({
          projectId,
          feature: ASK_AI_FEATURE,
          messages: [{ role: "user", content: "what broke?" }],
        });
      }),
    );

    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      1_000 + 24 * 1_500,
    );
    expect(aggregates).toEqual(["project"]);
  });

  test("billed calls count their cents in the spend limit", async () => {
    setBillingEnabled(true);
    const projectId: ObjectID = newProject({ aiDailySpendLimitInUSD: 1 });

    // 40 cents a call: a million tokens at 40 cents a million.
    jest
      .spyOn(LlmProviderService, "getProviderForChat")
      .mockResolvedValue(billedGlobalProvider(40));

    const outcomes: Array<string> = [];

    for (let index: number = 0; index < 4; index++) {
      outcomes.push(await tryCall({ projectId, usage: tokens(1_000_000) }));
    }

    expect(outcomes).toEqual([
      ANSWERED,
      ANSWERED,
      ANSWERED,
      expect.stringContaining("daily AI spend limit"),
    ]);
    expect(aggregates).toEqual(["project"]);

    const counted: ProjectAiDailyLimitStatus =
      await AIService.getProjectDailyLimitStatus({ projectId, isBilled: true });

    expect(counted.usage.spentTodayInUSDCents).toBe(120);
    expect(counted.usage).toEqual(
      (
        await withoutValkey(() => {
          return AIService.getProjectDailyLimitStatus({
            projectId,
            isBilled: true,
          });
        })
      ).usage,
    );
  });
});

describe("summing the AI Logs again", () => {
  test("after Valkey loses the count, the next check builds it again from the AI Logs", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 1_000_000 });

    for (let index: number = 0; index < 3; index++) {
      await answered({ projectId, usage: tokens(1_000) });
    }

    // A restart, an eviction, a flush.
    await Redis.getClient()!.del(
      projectKey(projectId),
      AiDailyUsageCounter.getMarkerKey(projectKey(projectId)),
    );

    await answered({ projectId, usage: tokens(1_000) });

    expect(aggregates).toEqual(["project", "project"]);
    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      4_000,
    );
    expect(aggregates).toEqual(["project", "project"]);
  });

  test("a call its server could not count in Valkey is counted a minute later, from its AI Log", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 1_000_000 });

    await answered({ projectId, usage: tokens(1_000) });

    jest
      .spyOn(AiDailyUsageCounter, "recordCall")
      .mockResolvedValueOnce(undefined);

    await answered({ projectId, usage: tokens(2_000) });

    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      1_000,
    );

    await aMinuteLater(projectKey(projectId));

    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      3_000,
    );
    expect(aggregates).toEqual(["project", "project"]);
  });
});

describe("days", () => {
  test("a limit reached today stops AI until midnight UTC; the next day starts from that day's AI Logs", async () => {
    const projectId: ObjectID = newProject({ aiDailyTokenLimit: 2_000 });
    clock = new Date("2026-12-03T23:59:00.000Z");

    expect(await tryCall({ projectId, usage: tokens(2_000) })).toBe(ANSWERED);
    expect(await tryCall({ projectId, usage: tokens(2_000) })).toContain(
      "2,000 of 2,000 tokens used today",
    );

    clock = new Date("2026-12-04T00:00:30.000Z");

    expect(await tryCall({ projectId, usage: tokens(1_500) })).toBe(ANSWERED);
    expect(aggregates).toEqual(["project", "project"]);
    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      1_500,
    );
    expect(projectKey(projectId)).toContain("2026-12-04");
  });
});

describe("the incident and alert lanes", () => {
  test("an incident's AI work counts in the incident lane's daily limit; Ask AI and alert work do not", async () => {
    const projectId: ObjectID = newProject({
      incidentAiDailyAutonomousTokenLimit: 3_000,
    });
    const incident: AiCall = {
      projectId,
      feature: AI_INCIDENT_INVESTIGATION_FEATURE,
      incidentId: ObjectID.generate(),
      usage: tokens(1_000),
    };

    const outcomes: Array<string> = [
      await tryCall(incident),
      await tryCall({ projectId, usage: tokens(5_000) }),
      await tryCall({
        projectId,
        feature: AI_ALERT_INVESTIGATION_FEATURE,
        alertId: ObjectID.generate(),
        usage: tokens(5_000),
      }),
      // Another incident: the same lane.
      await tryCall({ ...incident, incidentId: ObjectID.generate() }),
      await tryCall(incident),
      await tryCall(incident),
    ];

    expect(outcomes).toEqual([
      ANSWERED,
      ANSWERED,
      ANSWERED,
      ANSWERED,
      ANSWERED,
      expect.stringContaining(
        "Automatic AI work for incidents used 3,000 of its Daily Incident AI Token Limit of 3,000 tokens today.",
      ),
    ]);
    // The lane's first check built its count; the project has no limit.
    expect(aggregates).toEqual(["incident lane"]);

    expect(
      (
        await withoutValkey(() => {
          return incidentLaneStatus(projectId);
        })
      ).usedTokensToday,
    ).toBe(3_000);
  });

  test("a call about no record counts where the lane's aggregate counts it: by its old label at once, by its run's trigger at the next sum", async () => {
    const projectId: ObjectID = newProject({
      incidentAiDailyAutonomousTokenLimit: 1_000_000,
    });

    await answered({
      projectId,
      feature: AI_INCIDENT_INVESTIGATION_FEATURE,
      incidentId: ObjectID.generate(),
      usage: tokens(1_000),
    });

    // Grading's label puts a call about no record in the incident lane.
    await answered({
      projectId,
      feature: AI_INVESTIGATION_GRADING_FEATURE,
      usage: tokens(2_000),
    });

    // A code fix about no record, in a run an incident started.
    const runId: ObjectID = ObjectID.generate();
    runTriggers.set(runId.toString(), "incident");

    await answered({
      projectId,
      feature: AI_CODE_FIX_FEATURE,
      aiRunId: runId,
      usage: tokens(4_000),
    });

    expect((await incidentLaneStatus(projectId)).usedTokensToday).toBe(3_000);
    expect(aggregates).toEqual(["incident lane"]);

    await aMinuteLater(laneKey(projectId, AiDailyUsageLane.Incident));

    const summedAgain: AutonomousBudgetStatus =
      await incidentLaneStatus(projectId);

    expect(summedAgain.usedTokensToday).toBe(7_000);
    expect(aggregates).toEqual(["incident lane", "incident lane"]);
    expect(summedAgain.usedTokensToday).toBe(
      (
        await withoutValkey(() => {
          return incidentLaneStatus(projectId);
        })
      ).usedTokensToday,
    );
  });

  test("with the project's limits and a lane's set, one call counts in both", async () => {
    const projectId: ObjectID = newProject({
      aiDailyTokenLimit: 1_000_000,
      alertAiDailyAutonomousTokenLimit: 1_000_000,
    });
    const alert: AiCall = {
      projectId,
      feature: AI_ALERT_INVESTIGATION_FEATURE,
      alertId: ObjectID.generate(),
      usage: tokens(2_500),
    };

    await answered(alert);
    await answered(alert);
    await answered({ projectId, usage: tokens(700) });

    expect(aggregates).toEqual(["project", "alert lane"]);
    expect((await projectDayStatus(projectId)).usage.usedTokensToday).toBe(
      5_700,
    );
    expect(
      (
        await AIService.getAutonomousDailyBudgetStatus(projectId, {
          alertId: ObjectID.generate(),
        })
      ).usedTokensToday,
    ).toBe(5_000);
    expect(aggregates).toEqual(["project", "alert lane"]);
  });
});

describe("getDailyUsageLanes: the lanes a call's tokens count in", () => {
  test("as the lane aggregates select its AI Log", () => {
    const incidentId: ObjectID = ObjectID.generate();
    const alertId: ObjectID = ObjectID.generate();

    // Not autonomous work: no lane.
    expect(getDailyUsageLanes({ feature: ASK_AI_FEATURE, incidentId })).toEqual(
      [],
    );

    expect(
      getDailyUsageLanes({ feature: AI_CODE_FIX_FEATURE, incidentId }),
    ).toEqual([AiDailyUsageLane.Incident]);
    expect(
      getDailyUsageLanes({ feature: AI_CODE_FIX_FEATURE, alertId }),
    ).toEqual([AiDailyUsageLane.Alert]);

    // Both records: neither lane's aggregate selects it.
    expect(
      getDailyUsageLanes({ feature: AI_CODE_FIX_FEATURE, incidentId, alertId }),
    ).toEqual([]);

    // About no record: the lane its old label names, if any.
    expect(
      getDailyUsageLanes({ feature: AI_INCIDENT_INVESTIGATION_FEATURE }),
    ).toEqual([AiDailyUsageLane.Incident]);
    expect(
      getDailyUsageLanes({ feature: AI_INVESTIGATION_GRADING_FEATURE }),
    ).toEqual([AiDailyUsageLane.Incident]);
    expect(
      getDailyUsageLanes({ feature: AI_ALERT_INVESTIGATION_FEATURE }),
    ).toEqual([AiDailyUsageLane.Alert]);
    expect(getDailyUsageLanes({ feature: AI_CODE_FIX_FEATURE })).toEqual([]);
  });
});
