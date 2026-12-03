import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Redis as RedisClient } from "ioredis";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AiDailyUsageCounter, {
  AI_DAILY_USAGE_RECONCILE_EVERY_MS,
  AI_DAILY_USAGE_TTL_SECONDS,
  AiDailyUsageCall,
  AiDailyUsageLane,
  AiDayUsage,
} from "../../../../Server/Utils/AI/AiDailyUsageCounter";
import LlmLogService from "../../../../Server/Services/LlmLogService";
import AiTokenCount, {
  AiTokenUsageSum,
} from "../../../../Types/AI/AiTokenCount";
import ProjectAiDailyLimits from "../../../../Types/AI/ProjectAiDailyLimits";
import ObjectID from "../../../../Types/ObjectID";

/*
 * TODAY'S AI USAGE AS RUNNING COUNTERS (#12384), against a REAL Valkey.
 *
 * Every check of a project's daily AI limits summed its AI Logs since
 * midnight UTC, on every model call. The day's usage is now kept in Valkey
 * (AiDailyUsageCounter): built from the AI Logs once, counted up by every
 * call that completes, and summed from the AI Logs again at most once a
 * minute. What matters is Valkey's: the scripts are atomic, so calls on any
 * number of servers are all counted, and a check on one server sees a call
 * that completed on another. "Servers" are separate copies of the modules,
 * each with its own connection, as separate app servers are to Valkey.
 *
 * The AI Logs are a list here (FakeAiLogs), summed the way LlmLogService's
 * aggregates sum them (per model), and every sum is counted: a check that
 * reads the counter must not sum them.
 *
 * It needs Valkey or Redis: CI's test-setup.sh starts one on localhost:6310
 * and `npm test` exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16384:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16384 \
 *     npx jest Tests/Server/Utils/AI/AiDailyUsageCounterValkey.test.ts
 *
 * Every key it writes belongs to a project id made for it, and is deleted
 * afterwards.
 */

jest.setTimeout(60_000);

const NOW: Date = new Date("2026-12-03T15:30:00.000Z");
const SONNET: string = "claude-sonnet-4-5";
const GPT: string = "gpt-4o";

interface FakeAiLog {
  projectId: string;
  at: Date;
  modelName: string | null;
  totalTokens: number;
  cachedInputTokens: number;
  cacheCreationTokens: number;
  billedCostInUSDCents: number;
  lanes: Array<AiDailyUsageLane>;
}

/*
 * A project's AI Logs, summed per model since a day's midnight UTC as
 * LlmLogService's aggregates sum them, counting every sum.
 */
class FakeAiLogs {
  public rows: Array<FakeAiLog> = [];
  public sums: number = 0;

  public sumProjectDay(projectId: ObjectID, now: Date): AiDayUsage {
    this.sums++;
    const rows: Array<FakeAiLog> = this.today(projectId, now);

    return {
      byModel: this.byModel(rows),
      billedCostInUSDCents: rows.reduce((total: number, row: FakeAiLog) => {
        return total + row.billedCostInUSDCents;
      }, 0),
    };
  }

  public sumLaneDay(
    projectId: ObjectID,
    lane: AiDailyUsageLane,
    now: Date,
  ): Array<AiTokenUsageSum> {
    this.sums++;

    return this.byModel(
      this.today(projectId, now).filter((row: FakeAiLog): boolean => {
        return row.lanes.includes(lane);
      }),
    );
  }

  private today(projectId: ObjectID, now: Date): Array<FakeAiLog> {
    const since: number = ProjectAiDailyLimits.getDayStart(now).getTime();
    const until: number = ProjectAiDailyLimits.getNextReset(now).getTime();

    return this.rows.filter((row: FakeAiLog): boolean => {
      return (
        row.projectId === projectId.toString() &&
        row.at.getTime() >= since &&
        row.at.getTime() < until
      );
    });
  }

  private byModel(rows: Array<FakeAiLog>): Array<AiTokenUsageSum> {
    const sums: Map<string, AiTokenUsageSum> = new Map();

    for (const row of rows) {
      const key: string = JSON.stringify(row.modelName);
      const sum: AiTokenUsageSum = sums.get(key) || {
        modelName: row.modelName,
        totalTokens: 0,
        cachedInputTokens: 0,
        cacheCreationTokens: 0,
      };

      sum.totalTokens += row.totalTokens;
      sum.cachedInputTokens += row.cachedInputTokens;
      sum.cacheCreationTokens += row.cacheCreationTokens;
      sums.set(key, sum);
    }

    return Array.from(sums.values());
  }
}

interface Server {
  counter: typeof AiDailyUsageCounter;
  client: RedisClient;
}

const projects: Array<ObjectID> = [];
const servers: Array<Server> = [];

function newProject(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

// Another app server: its own copy of the modules and its own connection.
async function startServer(): Promise<Server> {
  let server: Server | null = null;

  jest.isolateModules((): void => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const redis: typeof Redis =
      require("../../../../Server/Infrastructure/Redis").default;
    const counter: typeof AiDailyUsageCounter =
      require("../../../../Server/Utils/AI/AiDailyUsageCounter").default;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

    const client: RedisClient = new RedisClient(Redis.getRedisOptions());

    jest
      .spyOn(redis, "getClient")
      .mockReturnValue(client as unknown as ClientType);
    jest.spyOn(redis, "isConnected").mockReturnValue(true);

    server = { counter, client };
  });

  await server!.client.ping();
  servers.push(server!);

  return server!;
}

function usageCall(
  projectId: ObjectID,
  values: Partial<AiDailyUsageCall> = {},
): AiDailyUsageCall {
  return {
    projectId,
    now: NOW,
    modelName: SONNET,
    totalTokens: 1_000,
    cachedInputTokens: 0,
    cacheCreationTokens: 0,
    billedCostInUSDCents: 0,
    lanes: [],
    ...values,
  };
}

/*
 * A model call that completed, as AIService.executeWithLogging records it:
 * counted in Valkey, then its AI Log written.
 */
async function completeCall(
  aiLogs: FakeAiLogs,
  call: AiDailyUsageCall,
  counter: typeof AiDailyUsageCounter = AiDailyUsageCounter,
): Promise<void> {
  await counter.recordCall(call);
  aiLogs.rows.push({
    projectId: call.projectId.toString(),
    at: call.now,
    modelName: call.modelName ?? null,
    totalTokens: call.totalTokens,
    cachedInputTokens: call.cachedInputTokens,
    cacheCreationTokens: call.cacheCreationTokens,
    billedCostInUSDCents: call.billedCostInUSDCents,
    lanes: call.lanes,
  });
}

async function readProject(
  aiLogs: FakeAiLogs,
  projectId: ObjectID,
  now: Date = NOW,
  counter: typeof AiDailyUsageCounter = AiDailyUsageCounter,
): Promise<{ totalTokens: number; billedCostInUSDCents: number } | null> {
  return counter.readProjectDay({
    projectId,
    now,
    sumAiLogs: async (): Promise<AiDayUsage> => {
      return aiLogs.sumProjectDay(projectId, now);
    },
  });
}

async function readLane(
  aiLogs: FakeAiLogs,
  projectId: ObjectID,
  lane: AiDailyUsageLane,
  now: Date = NOW,
): Promise<number | null> {
  return AiDailyUsageCounter.readLaneDay({
    projectId,
    lane,
    now,
    sumAiLogs: async (): Promise<Array<AiTokenUsageSum>> => {
      return aiLogs.sumLaneDay(projectId, lane, now);
    },
  });
}

// What the AI Logs say, counted as LlmLogService counts them.
function aiLogsSay(
  aiLogs: FakeAiLogs,
  projectId: ObjectID,
  now: Date = NOW,
): { totalTokens: number; billedCostInUSDCents: number } {
  const usage: AiDayUsage = aiLogs.sumProjectDay(projectId, now);
  aiLogs.sums--;

  return {
    totalTokens: AiDailyUsageCounter.countTokens(usage.byModel),
    billedCostInUSDCents: usage.billedCostInUSDCents,
  };
}

function projectKey(projectId: ObjectID, now: Date = NOW): string {
  return AiDailyUsageCounter.getProjectKey(
    projectId,
    AiDailyUsageCounter.getDayId(now),
  );
}

// A minute later, as far as the counter can tell: its marker is gone.
async function aMinuteLater(key: string): Promise<void> {
  await Redis.getClient()!.del(AiDailyUsageCounter.getMarkerKey(key));
}

beforeAll(async () => {
  await Redis.connect();
});

afterEach(() => {
  jest.restoreAllMocks();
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

  for (const server of servers) {
    server.client.disconnect();
  }

  await Redis.disconnect();
});

describe("the day's usage, read from Valkey", () => {
  test("the day's first check sums the AI Logs once; every check after it reads Valkey only, and counts every call", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    // Calls before the first check: the AI Logs have them.
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 400 }));
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 600 }));

    expect(await readProject(aiLogs, projectId)).toEqual({
      totalTokens: 1_000,
      billedCostInUSDCents: 0,
    });
    expect(aiLogs.sums).toBe(1);

    for (let index: number = 0; index < 30; index++) {
      await completeCall(
        aiLogs,
        usageCall(projectId, {
          totalTokens: 100 + index,
          billedCostInUSDCents: index % 3,
        }),
      );

      expect(await readProject(aiLogs, projectId)).toEqual(
        aiLogsSay(aiLogs, projectId),
      );
    }

    // 31 checks, one sum of the AI Logs.
    expect(aiLogs.sums).toBe(1);
  });

  test("a day with no AI usage yet is built once, not on every check", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    for (let index: number = 0; index < 5; index++) {
      expect(await readProject(aiLogs, projectId)).toEqual({
        totalTokens: 0,
        billedCostInUSDCents: 0,
      });
    }

    expect(aiLogs.sums).toBe(1);
  });

  test("the day's hash lives 48 hours past its last sum, and is summed again a minute after it", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const key: string = projectKey(projectId);

    await readProject(aiLogs, projectId);

    const client: ClientType = Redis.getClient()!;
    const ttl: number = await client.ttl(key);
    const markerTtl: number = await client.pttl(
      AiDailyUsageCounter.getMarkerKey(key),
    );

    expect(AI_DAILY_USAGE_TTL_SECONDS).toBe(48 * 60 * 60);
    expect(ttl).toBeGreaterThan(AI_DAILY_USAGE_TTL_SECONDS - 60);
    expect(ttl).toBeLessThanOrEqual(AI_DAILY_USAGE_TTL_SECONDS);
    expect(AI_DAILY_USAGE_RECONCILE_EVERY_MS).toBe(60_000);
    expect(markerTtl).toBeGreaterThan(
      AI_DAILY_USAGE_RECONCILE_EVERY_MS - 5_000,
    );
    expect(markerTtl).toBeLessThanOrEqual(AI_DAILY_USAGE_RECONCILE_EVERY_MS);
  });

  test("counts as the AI Logs aggregate counts: each model's cached tokens at its own weights, weighed once for the day", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    await readProject(aiLogs, projectId);

    // Calls whose cached tokens each weigh a fraction of a token.
    for (let index: number = 0; index < 7; index++) {
      await completeCall(
        aiLogs,
        usageCall(projectId, {
          modelName: index % 2 === 0 ? SONNET : GPT,
          totalTokens: 1_003,
          cachedInputTokens: 7,
          cacheCreationTokens: 3,
        }),
      );
    }

    await completeCall(
      aiLogs,
      usageCall(projectId, { modelName: null, totalTokens: 11 }),
    );

    const usage: AiDayUsage = aiLogs.sumProjectDay(projectId, NOW);
    const perCall: number = aiLogs.rows.reduce(
      (total: number, row: FakeAiLog): number => {
        return total + AiTokenCount.count(row);
      },
      0,
    );

    const counted: { totalTokens: number } | null = await readProject(
      aiLogs,
      projectId,
    );

    // What the aggregate counts, which is less than each call rounded up.
    expect(counted!.totalTokens).toBe(
      AiDailyUsageCounter.countTokens(usage.byModel),
    );
    expect(counted!.totalTokens).toBeLessThan(perCall);
  });

  test("counts the same as LlmLogService's own aggregate, from the same rows", async () => {
    const projectId: ObjectID = newProject();

    // The rows the aggregate's SQL answers: one per model, sums as strings.
    const rows: Array<Record<string, string | null>> = [
      {
        modelName: SONNET,
        totalTokens: "120045",
        cacheRead: "90000",
        cacheWrite: "1203",
        billedCostInUSDCents: "37",
      },
      {
        modelName: null,
        totalTokens: "5000",
        cacheRead: "0",
        cacheWrite: "0",
        billedCostInUSDCents: "0",
      },
    ];

    jest.spyOn(LlmLogService, "getRepository").mockReturnValue({
      manager: {
        query: async (): Promise<Array<Record<string, string | null>>> => {
          return rows;
        },
      },
    } as unknown as ReturnType<typeof LlmLogService.getRepository>);

    const since: Date = ProjectAiDailyLimits.getDayStart(NOW);
    const aggregate: { totalTokens: number; billedCostInUSDCents: number } =
      await LlmLogService.getProjectUsageSince({ projectId, since });

    const counted: {
      totalTokens: number;
      billedCostInUSDCents: number;
    } | null = await AiDailyUsageCounter.readProjectDay({
      projectId,
      now: NOW,
      sumAiLogs: (): Promise<AiDayUsage> => {
        return LlmLogService.getProjectUsageByModelSince({ projectId, since });
      },
    });

    expect(counted).toEqual(aggregate);
    expect(aggregate.billedCostInUSDCents).toBe(37);
  });
});

describe("calls on any number of servers", () => {
  test("every call is counted, though many complete at once on two servers", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const first: Server = await startServer();
    const second: Server = await startServer();

    await readProject(aiLogs, projectId);

    await Promise.all(
      Array.from({ length: 200 }, (_value: unknown, index: number) => {
        return completeCall(
          aiLogs,
          usageCall(projectId, {
            totalTokens: 10 + index,
            billedCostInUSDCents: 1,
          }),
          index % 2 === 0 ? first.counter : second.counter,
        );
      }),
    );

    expect(await readProject(aiLogs, projectId)).toEqual(
      aiLogsSay(aiLogs, projectId),
    );
    expect(aiLogsSay(aiLogs, projectId)).toEqual({
      // 10 + 11 + ... + 209 tokens, and a cent each.
      totalTokens: 21_900,
      billedCostInUSDCents: 200,
    });
    expect(aiLogs.sums).toBe(1);
  });

  test("a call that crosses the limit on one server is counted by the next check on the other, with no sum of the AI Logs", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const tokenLimit: number = 10_000;
    const first: Server = await startServer();
    const second: Server = await startServer();

    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 9_500 }));

    // Both servers check: below the limit.
    expect(
      (await readProject(aiLogs, projectId, NOW, first.counter))!.totalTokens,
    ).toBeLessThan(tokenLimit);
    expect(
      (await readProject(aiLogs, projectId, NOW, second.counter))!.totalTokens,
    ).toBeLessThan(tokenLimit);

    // The first server's call crosses it.
    await completeCall(
      aiLogs,
      usageCall(projectId, { totalTokens: 800 }),
      first.counter,
    );

    const sumsBefore: number = aiLogs.sums;

    expect(
      (await readProject(aiLogs, projectId, NOW, second.counter))!.totalTokens,
    ).toBe(10_300);
    expect(aiLogs.sums).toBe(sumsBefore);
  });

  test("once a minute is over, only one of the checks that come at once sums the AI Logs", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const first: Server = await startServer();
    const second: Server = await startServer();

    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 2_000 }));
    await readProject(aiLogs, projectId);
    await aMinuteLater(projectKey(projectId));

    const answers: Array<{ totalTokens: number } | null> = await Promise.all(
      Array.from({ length: 12 }, (_value: unknown, index: number) => {
        return readProject(
          aiLogs,
          projectId,
          NOW,
          index % 2 === 0 ? first.counter : second.counter,
        );
      }),
    );

    for (const answer of answers) {
      expect(answer!.totalTokens).toBe(2_000);
    }

    // The build, then one sum for the minute that was over.
    expect(aiLogs.sums).toBe(2);
  });
});

describe("summing the AI Logs again", () => {
  test("raises what the counter missed, a minute later", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    await readProject(aiLogs, projectId);

    // A call the counter never heard of (Valkey failed it): only its AI Log.
    aiLogs.rows.push({
      projectId: projectId.toString(),
      at: NOW,
      modelName: SONNET,
      totalTokens: 7_000,
      cachedInputTokens: 0,
      cacheCreationTokens: 0,
      billedCostInUSDCents: 12,
      lanes: [],
    });

    // Within the minute the counter is read as it is.
    expect((await readProject(aiLogs, projectId))!.totalTokens).toBe(0);

    await aMinuteLater(projectKey(projectId));

    expect(await readProject(aiLogs, projectId)).toEqual({
      totalTokens: 7_000,
      billedCostInUSDCents: 12,
    });
    expect(aiLogs.sums).toBe(2);
  });

  test("never takes back a call counted before its AI Log was written", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    await readProject(aiLogs, projectId);
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 1_000 }));

    // Counted, its AI Log not written yet when the AI Logs are summed.
    await AiDailyUsageCounter.recordCall(
      usageCall(projectId, { totalTokens: 4_000, billedCostInUSDCents: 9 }),
    );
    await aMinuteLater(projectKey(projectId));

    expect(await readProject(aiLogs, projectId)).toEqual({
      totalTokens: 5_000,
      billedCostInUSDCents: 9,
    });
  });

  test("after Valkey loses the counters, the next check builds them again from the AI Logs", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const key: string = projectKey(projectId);

    await readProject(aiLogs, projectId);
    await completeCall(
      aiLogs,
      usageCall(projectId, { totalTokens: 3_000, billedCostInUSDCents: 5 }),
    );

    // A flush, a restart without persistence, an eviction.
    await Redis.getClient()!.del(key, AiDailyUsageCounter.getMarkerKey(key));

    // A call completed while the counters were gone: its AI Log has it.
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 500 }));
    expect(await Redis.getClient()!.exists(key)).toBe(0);

    expect(await readProject(aiLogs, projectId)).toEqual({
      totalTokens: 3_500,
      billedCostInUSDCents: 5,
    });
    expect(aiLogs.sums).toBe(2);

    // And it counts on from there.
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 250 }));
    expect((await readProject(aiLogs, projectId))!.totalTokens).toBe(3_750);
    expect(aiLogs.sums).toBe(2);
  });

  test("when the AI Logs cannot be summed again, the running count is used", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    await readProject(aiLogs, projectId);
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 2_500 }));
    await aMinuteLater(projectKey(projectId));

    expect(
      await AiDailyUsageCounter.readProjectDay({
        projectId,
        now: NOW,
        sumAiLogs: async (): Promise<AiDayUsage> => {
          throw new Error("the database is restarting");
        },
      }),
    ).toEqual({ totalTokens: 2_500, billedCostInUSDCents: 0 });
  });

  test("when there is no counter and the AI Logs cannot be summed, the check fails as it did before", async () => {
    const projectId: ObjectID = newProject();

    await expect(
      AiDailyUsageCounter.readProjectDay({
        projectId,
        now: NOW,
        sumAiLogs: async (): Promise<AiDayUsage> => {
          throw new Error("the database is restarting");
        },
      }),
    ).rejects.toThrow("the database is restarting");
  });
});

describe("days", () => {
  test("a call counts in the UTC day it completes in; the next day starts from the AI Logs since its midnight", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();
    const lastMoment: Date = new Date("2026-12-03T23:59:59.999Z");
    const nextDay: Date = new Date("2026-12-04T00:00:00.000Z");

    await readProject(aiLogs, projectId, lastMoment);
    await completeCall(
      aiLogs,
      usageCall(projectId, { now: lastMoment, totalTokens: 9_000 }),
    );

    expect(
      (await readProject(aiLogs, projectId, lastMoment))!.totalTokens,
    ).toBe(9_000);
    expect(await readProject(aiLogs, projectId, nextDay)).toEqual({
      totalTokens: 0,
      billedCostInUSDCents: 0,
    });

    await completeCall(
      aiLogs,
      usageCall(projectId, { now: nextDay, totalTokens: 300 }),
    );

    expect((await readProject(aiLogs, projectId, nextDay))!.totalTokens).toBe(
      300,
    );
    expect(
      (await readProject(aiLogs, projectId, lastMoment))!.totalTokens,
    ).toBe(9_000);
    expect(projectKey(projectId, lastMoment)).not.toBe(
      projectKey(projectId, nextDay),
    );
    expect(AiDailyUsageCounter.getDayId(nextDay)).toBe("2026-12-04");
  });
});

describe("the incident and alert lanes", () => {
  test("a call counts in the project's hash and its lane's; the billed cents only in the project's", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    expect(await readLane(aiLogs, projectId, AiDailyUsageLane.Incident)).toBe(
      0,
    );
    expect(await readLane(aiLogs, projectId, AiDailyUsageLane.Alert)).toBe(0);
    await readProject(aiLogs, projectId);

    await completeCall(
      aiLogs,
      usageCall(projectId, {
        totalTokens: 1_200,
        billedCostInUSDCents: 4,
        lanes: [AiDailyUsageLane.Incident],
      }),
    );
    await completeCall(
      aiLogs,
      usageCall(projectId, {
        totalTokens: 700,
        lanes: [AiDailyUsageLane.Alert],
      }),
    );
    await completeCall(aiLogs, usageCall(projectId, { totalTokens: 50 }));

    const sumsBefore: number = aiLogs.sums;

    expect(await readLane(aiLogs, projectId, AiDailyUsageLane.Incident)).toBe(
      1_200,
    );
    expect(await readLane(aiLogs, projectId, AiDailyUsageLane.Alert)).toBe(700);
    expect(await readProject(aiLogs, projectId)).toEqual({
      totalTokens: 1_950,
      billedCostInUSDCents: 4,
    });
    expect(aiLogs.sums).toBe(sumsBefore);

    const incidentKey: string = AiDailyUsageCounter.getLaneKey(
      projectId,
      AiDailyUsageLane.Incident,
      AiDailyUsageCounter.getDayId(NOW),
    );

    expect(await Redis.getClient()!.hget(incidentKey, "c")).toBeNull();
  });

  test("a lane with no check yet is not counted into: its first check builds it from the AI Logs", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    await completeCall(
      aiLogs,
      usageCall(projectId, {
        totalTokens: 2_000,
        lanes: [AiDailyUsageLane.Alert],
      }),
    );

    expect(
      await Redis.getClient()!.exists(
        AiDailyUsageCounter.getLaneKey(
          projectId,
          AiDailyUsageLane.Alert,
          AiDailyUsageCounter.getDayId(NOW),
        ),
      ),
    ).toBe(0);
    expect(await readLane(aiLogs, projectId, AiDailyUsageLane.Alert)).toBe(
      2_000,
    );
    expect(aiLogs.sums).toBe(1);
  });
});

describe("without Valkey", () => {
  test("a check answers null, so the caller sums the AI Logs; a call is counted nowhere", async () => {
    const aiLogs: FakeAiLogs = new FakeAiLogs();
    const projectId: ObjectID = newProject();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await completeCall(aiLogs, usageCall(projectId));

    expect(await readProject(aiLogs, projectId)).toBeNull();
    expect(
      await readLane(aiLogs, projectId, AiDailyUsageLane.Incident),
    ).toBeNull();
    expect(aiLogs.sums).toBe(0);
  });
});
