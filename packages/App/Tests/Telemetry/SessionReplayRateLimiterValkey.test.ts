/*
 * SESSION REPLAY'S COUNTERS, CHARGED IN ONE CALL, ON A REAL VALKEY (#12294).
 *
 * Every chunk a recorder uploads is charged on the request path to the
 * project's chunks this minute, its bytes today and, while the application
 * has a budget of its own, the application's bytes this month. That was
 * three calls, each an INCRBY and, on a new window, an EXPIRE: up to six
 * round trips. It is one now (SessionReplayRateLimiter.consumeChunk), a Lua
 * script that runs the same commands in the same order and stops and
 * refunds where the calls did. Here the real script runs on a real Valkey:
 * one command per chunk, the TTLs set only on a window's first write, a
 * rate-limited chunk charging no budget, a budget's crossing request kept
 * and every refusal after it given back, a month's refusal giving the day
 * its bytes back, and a counter that cannot be charged stopping the chunk
 * where an awaited call that threw stopped it. A command is made to fail
 * as Valkey fails it: its key holds a value of another type.
 *
 * It needs Valkey, as the other *Valkey suites do: CI's test-setup.sh
 * starts one and `npm test` exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16294:6379 valkey/valkey:9.1-alpine \
 *     valkey-server --requirepass please-change-this-to-random-value
 *   VALKEY_HOST=localhost VALKEY_PORT=16294 \
 *     VALKEY_PASSWORD=please-change-this-to-random-value \
 *     npx jest Tests/Telemetry/SessionReplayRateLimiterValkey.test.ts
 *
 * Every key it writes is of projects and applications made up for it, and
 * is deleted afterwards. It replaces SessionReplayRateLimiterMonthly.test,
 * whose fake client answered INCRBY with what each case needed: every case
 * of it is here, on the real counters.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import SessionReplayUsage from "Common/Server/Utils/SessionReplay/SessionReplayUsage";
import ObjectID from "Common/Types/ObjectID";
import {
  SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
  SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE,
} from "../../FeatureSet/Telemetry/Config";
import SessionReplayRateLimiter, {
  SessionReplayLimit,
  SessionReplayLimitDecision,
  SessionReplayLimitOutcome,
  SessionReplayMonthlyBudget,
} from "../../FeatureSet/Telemetry/Utils/SessionReplayRateLimiter";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(60_000);

const LIMIT: number = SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY;
const ONE_GB: number = 1024 * 1024 * 1024;
const CHUNK: number = 7000;

const DAY_SECONDS: number = 24 * 60 * 60;

// 2026-12-03T12:00:20Z: 20 seconds into a minute.
const NOW: number = Date.UTC(2026, 11, 3, 12, 0, 20);

const projects: Array<ObjectID> = [];

let client: ClientType;

function newProject(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

function chunkKeyOf(projectId: ObjectID): string {
  return `replay:rate:chunks:${projectId.toString()}:${Math.floor(NOW / 60000)}`;
}

function dayKeyOf(projectId: ObjectID): string {
  return SessionReplayUsage.getDailyProjectByteKey(projectId);
}

function monthKeyOf(budget: {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
}): string {
  return SessionReplayUsage.getMonthlyApplicationByteKey(budget);
}

async function counterOf(key: string): Promise<number | null> {
  const value: string | null = await client.get(key);
  return value === null ? null : Number(value);
}

function warnings(): Array<string> {
  return jest
    .mocked(logger.warn)
    .mock.calls.map((call: Array<unknown>): unknown => {
      return call[0];
    })
    .filter((message: unknown): message is string => {
      return typeof message === "string";
    });
}

// What a chunk of `bytes` from one application is charged.
async function chunk(data: {
  projectId: ObjectID;
  bytes?: number | undefined;
  chunkCount?: number | undefined;
  monthly?: SessionReplayMonthlyBudget | null | undefined;
}): Promise<SessionReplayLimitDecision> {
  return await SessionReplayRateLimiter.consumeChunk({
    projectId: data.projectId,
    chunkCount: data.chunkCount ?? 1,
    bytes: data.bytes ?? CHUNK,
    monthly: data.monthly ?? null,
  });
}

beforeAll(async () => {
  await Redis.connect();
  client = Redis.getClient()!;
});

beforeEach(() => {
  jest.clearAllMocks();
  jest.spyOn(Date, "now").mockReturnValue(NOW);
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(async () => {
  for (const projectId of projects) {
    const keys: Array<string> = [];
    let cursor: string = "0";

    do {
      const [next, found]: [string, Array<string>] = await client.scan(
        cursor,
        "MATCH",
        `replay:rate:*${projectId.toString()}*`,
        "COUNT",
        1000,
      );
      cursor = next;
      keys.push(...found);
    } while (cursor !== "0");

    if (keys.length > 0) {
      await client.del(...keys);
    }
  }

  await Redis.disconnect();
});

describe("a chunk's counters, in one call", () => {
  test("are charged with one command: the minute, the day and the month, each window's key created with its TTL", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };
    const sent: SpyInstance<ClientType["sendCommand"]> = jest.spyOn(
      client,
      "sendCommand",
    );

    const decision: SessionReplayLimitDecision = await chunk({
      projectId,
      chunkCount: 3,
      monthly,
    });

    expect(decision).toEqual({ outcome: SessionReplayLimitOutcome.Allowed });

    // One EVALSHA, or an EVAL the first time this server sees the script.
    const names: Array<string> = sent.mock.calls.map(
      (call: Parameters<ClientType["sendCommand"]>): string => {
        return String(call[0].name).toLowerCase();
      },
    );

    expect(names.length === 1 || names.join() === "evalsha,eval").toBe(true);

    sent.mockClear();
    await chunk({ projectId, monthly });

    expect(
      sent.mock.calls.map(
        (call: Parameters<ClientType["sendCommand"]>): string => {
          return String(call[0].name).toLowerCase();
        },
      ),
    ).toEqual(["evalsha"]);

    expect(await counterOf(chunkKeyOf(projectId))).toBe(4);
    expect(await counterOf(dayKeyOf(projectId))).toBe(2 * CHUNK);
    expect(await counterOf(monthKeyOf({ projectId, ...monthly }))).toBe(
      2 * CHUNK,
    );

    const chunkTtl: number = await client.ttl(chunkKeyOf(projectId));
    const dayTtl: number = await client.ttl(dayKeyOf(projectId));
    const monthTtl: number = await client.ttl(
      monthKeyOf({ projectId, ...monthly }),
    );

    expect(chunkTtl).toBeGreaterThan(110);
    expect(chunkTtl).toBeLessThanOrEqual(120);
    expect(dayTtl).toBeGreaterThan(2 * DAY_SECONDS - 10);
    expect(dayTtl).toBeLessThanOrEqual(2 * DAY_SECONDS);
    // A key created on day 1 must survive a 31-day month plus margin.
    expect(monthTtl).toBeGreaterThan(40 * DAY_SECONDS - 10);
    expect(monthTtl).toBeLessThanOrEqual(40 * DAY_SECONDS);
  });

  test("a later chunk does not re-arm a window's TTL", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };

    await chunk({ projectId, monthly });

    // As if the windows were well under way.
    await client.expire(chunkKeyOf(projectId), 30);
    await client.expire(dayKeyOf(projectId), 1000);
    await client.expire(monthKeyOf({ projectId, ...monthly }), 5000);

    await chunk({ projectId, monthly });

    expect(await client.ttl(chunkKeyOf(projectId))).toBeLessThanOrEqual(30);
    expect(await client.ttl(dayKeyOf(projectId))).toBeLessThanOrEqual(1000);
    expect(
      await client.ttl(monthKeyOf({ projectId, ...monthly })),
    ).toBeLessThanOrEqual(5000);
  });

  test("a chunk the minute refuses is answered with Retry-After, and charges no budget", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };

    jest.spyOn(Math, "random").mockReturnValue(0);

    const decision: SessionReplayLimitDecision = await chunk({
      projectId,
      chunkCount: SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE + 1,
      monthly,
    });

    // 40 seconds left in the minute, and no spread.
    expect(decision).toEqual({
      outcome: SessionReplayLimitOutcome.RateLimited,
      retryAfterSeconds: 40,
      limit: SessionReplayLimit.ChunkRate,
    });

    expect(await counterOf(chunkKeyOf(projectId))).toBe(
      SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE + 1,
    );
    expect(await counterOf(dayKeyOf(projectId))).toBeNull();
    expect(await counterOf(monthKeyOf({ projectId, ...monthly }))).toBeNull();

    // A refused chunk keeps the window pinned: it is not given back.
    await chunk({ projectId, monthly });

    expect(await counterOf(chunkKeyOf(projectId))).toBe(
      SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE + 2,
    );
  });

  test("Retry-After adds 0 to 14 seconds to the rest of the minute, so refused recorders do not all come back at :00", async () => {
    const projectId: ObjectID = newProject();

    await client.set(
      chunkKeyOf(projectId),
      SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE,
      "EX",
      120,
    );

    const random: SpyInstance<() => number> = jest
      .spyOn(Math, "random")
      .mockReturnValue(0);

    const low: SessionReplayLimitDecision = await chunk({ projectId });

    random.mockReturnValue(0.99);

    const high: SessionReplayLimitDecision = await chunk({ projectId });

    expect(low.outcome).toBe(SessionReplayLimitOutcome.RateLimited);
    expect(low.retryAfterSeconds).toBe(40);
    expect(high.outcome).toBe(SessionReplayLimitOutcome.RateLimited);
    expect(high.retryAfterSeconds).toBe(54);
  });
});

describe("the project's day", () => {
  test("the chunk that crosses it is refused and stays charged; every one after it is given back, and none reaches the month", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: 100 * ONE_GB,
    };

    await client.set(dayKeyOf(projectId), LIMIT - 1000, "EX", 1000);

    const crossing: SessionReplayLimitDecision = await chunk({
      projectId,
      monthly,
    });

    expect(crossing).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.DailyBytes,
    });

    // At or over the limit: what /config's pause and the health card read.
    expect(await counterOf(dayKeyOf(projectId))).toBe(LIMIT - 1000 + CHUNK);

    for (let refused: number = 0; refused < 3; refused++) {
      expect((await chunk({ projectId, monthly })).outcome).toBe(
        SessionReplayLimitOutcome.BudgetExhausted,
      );
    }

    expect(await counterOf(dayKeyOf(projectId))).toBe(LIMIT - 1000 + CHUNK);
    expect(await counterOf(monthKeyOf({ projectId, ...monthly }))).toBeNull();
    // The minute counts every one of them.
    expect(await counterOf(chunkKeyOf(projectId))).toBe(4);
  });

  test("stays at or over its limit, within one chunk of it, through a storm of refused chunks", async () => {
    const projectId: ObjectID = newProject();
    const bytes: number = Math.ceil(LIMIT / 10) + 1;

    let firstRefusal: number = -1;

    for (let attempt: number = 0; attempt < 40; attempt++) {
      const decision: SessionReplayLimitDecision = await chunk({
        projectId,
        bytes,
      });

      if (
        decision.outcome === SessionReplayLimitOutcome.BudgetExhausted &&
        firstRefusal < 0
      ) {
        firstRefusal = attempt;
      }
    }

    expect(firstRefusal).toBe(9);

    // What resolveBudgetPause reads. It must hold, and keep holding.
    const usedToday: number | null =
      await SessionReplayUsage.getProjectBytesUsedToday(projectId);

    expect(usedToday).toBe(10 * bytes);
    expect(usedToday as number).toBeGreaterThanOrEqual(LIMIT);
    expect(usedToday as number).toBeLessThan(LIMIT + bytes);
  });
});

describe("the application's month", () => {
  test("a chunk that lands exactly on it is still allowed; the next is refused", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };
    const monthKey: string = monthKeyOf({ projectId, ...monthly });

    await client.set(monthKey, ONE_GB - CHUNK, "EX", 1000);

    expect(await chunk({ projectId, monthly })).toEqual({
      outcome: SessionReplayLimitOutcome.Allowed,
    });
    expect(await counterOf(monthKey)).toBe(ONE_GB);

    // One byte over, and already at the budget before it: given back.
    expect(await chunk({ projectId, bytes: 1, monthly })).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.MonthlyBytes,
    });
    expect(await counterOf(monthKey)).toBe(ONE_GB);
  });

  test("the chunk that crosses it is refused and stays charged to the month; the day gets its bytes back", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };
    const monthKey: string = monthKeyOf({ projectId, ...monthly });

    await client.set(monthKey, ONE_GB - 1000, "EX", 1000);
    await client.set(dayKeyOf(projectId), 50_000, "EX", 1000);

    const crossing: SessionReplayLimitDecision = await chunk({
      projectId,
      monthly,
    });

    expect(crossing).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.MonthlyBytes,
    });
    expect(await counterOf(monthKey)).toBe(ONE_GB - 1000 + CHUNK);
    expect(await counterOf(dayKeyOf(projectId))).toBe(50_000);

    // Every refusal after it is given back to both.
    await chunk({ projectId, monthly });
    await chunk({ projectId, monthly });

    expect(await counterOf(monthKey)).toBe(ONE_GB - 1000 + CHUNK);
    expect(await counterOf(dayKeyOf(projectId))).toBe(50_000);
  });

  test("is charged only while the application has a budget", async () => {
    const projectId: ObjectID = newProject();
    const rumApplicationId: ObjectID = ObjectID.generate();

    await chunk({ projectId, monthly: null });

    expect(await counterOf(monthKeyOf({ projectId, rumApplicationId }))).toBe(
      null,
    );
    expect(await counterOf(dayKeyOf(projectId))).toBe(CHUNK);
  });
});

describe("a counter that cannot be charged stops the chunk there", () => {
  test("the minute's: no budget is charged, and the chunk is refused as retryable", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };

    // INCRBY of a hash: WRONGTYPE.
    await client.hset(chunkKeyOf(projectId), "not", "a counter");
    await client.expire(chunkKeyOf(projectId), 120);

    const decision: SessionReplayLimitDecision = await chunk({
      projectId,
      monthly,
    });

    expect(decision).toEqual({
      outcome: SessionReplayLimitOutcome.CounterUnavailable,
      limit: SessionReplayLimit.ChunkRate,
    });
    expect(await counterOf(dayKeyOf(projectId))).toBeNull();
    expect(await counterOf(monthKeyOf({ projectId, ...monthly }))).toBeNull();
    expect(warnings()).toEqual([
      `SessionReplayRateLimiter: chunk counter failed for project ${projectId.toString()}`,
    ]);
  });

  test("the day's: the month is not charged, and the minute keeps the chunk", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };

    // INCRBY of text: not an integer.
    await client.set(dayKeyOf(projectId), "not a counter", "EX", 1000);

    const decision: SessionReplayLimitDecision = await chunk({
      projectId,
      monthly,
    });

    expect(decision).toEqual({
      outcome: SessionReplayLimitOutcome.CounterUnavailable,
      limit: SessionReplayLimit.DailyBytes,
    });
    expect(await counterOf(chunkKeyOf(projectId))).toBe(1);
    expect(await counterOf(monthKeyOf({ projectId, ...monthly }))).toBeNull();
    expect(warnings()).toEqual([
      `SessionReplayRateLimiter: byte budget counter failed for project ${projectId.toString()}`,
    ]);
  });

  test("the month's: the day gets its bytes back", async () => {
    const projectId: ObjectID = newProject();
    const monthly: SessionReplayMonthlyBudget = {
      rumApplicationId: ObjectID.generate(),
      budgetBytes: ONE_GB,
    };

    await client.hset(
      monthKeyOf({ projectId, ...monthly }),
      "not",
      "a counter",
    );
    await client.expire(monthKeyOf({ projectId, ...monthly }), 1000);
    await client.set(dayKeyOf(projectId), 50_000, "EX", 1000);

    const decision: SessionReplayLimitDecision = await chunk({
      projectId,
      monthly,
    });

    expect(decision).toEqual({
      outcome: SessionReplayLimitOutcome.CounterUnavailable,
      limit: SessionReplayLimit.MonthlyBytes,
    });
    expect(await counterOf(dayKeyOf(projectId))).toBe(50_000);
    expect(await counterOf(chunkKeyOf(projectId))).toBe(1);
    expect(warnings()).toEqual([
      `SessionReplayRateLimiter: monthly budget counter failed for application ${monthly.rumApplicationId.toString()}`,
    ]);
  });
});

describe("one budget charged alone", () => {
  test("the day, with its TTL, its crossing request and its refunds", async () => {
    const projectId: ObjectID = newProject();

    expect(
      (
        await SessionReplayRateLimiter.consumeByteBudget({
          projectId,
          bytes: CHUNK,
        })
      ).outcome,
    ).toBe(SessionReplayLimitOutcome.Allowed);
    expect(await client.ttl(dayKeyOf(projectId))).toBeGreaterThan(
      2 * DAY_SECONDS - 10,
    );

    await client.set(dayKeyOf(projectId), LIMIT - 1000, "KEEPTTL");

    expect(
      await SessionReplayRateLimiter.consumeByteBudget({
        projectId,
        bytes: CHUNK,
      }),
    ).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.DailyBytes,
    });
    await SessionReplayRateLimiter.consumeByteBudget({
      projectId,
      bytes: CHUNK,
    });

    expect(await counterOf(dayKeyOf(projectId))).toBe(LIMIT - 1000 + CHUNK);
    // No chunk is counted.
    expect(await counterOf(chunkKeyOf(projectId))).toBeNull();
  });

  test("the month, with its TTL, its crossing request and its refunds, and no day charged", async () => {
    const projectId: ObjectID = newProject();
    const rumApplicationId: ObjectID = ObjectID.generate();
    const monthKey: string = monthKeyOf({ projectId, rumApplicationId });

    const charge: () => Promise<SessionReplayLimitDecision> = async () => {
      return await SessionReplayRateLimiter.consumeApplicationMonthlyBudget({
        projectId,
        rumApplicationId,
        bytes: CHUNK,
        budgetBytes: ONE_GB,
      });
    };

    expect((await charge()).outcome).toBe(SessionReplayLimitOutcome.Allowed);
    expect(await client.ttl(monthKey)).toBeGreaterThan(40 * DAY_SECONDS - 10);

    await client.set(monthKey, ONE_GB - 1000, "KEEPTTL");

    expect(await charge()).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.MonthlyBytes,
    });
    await charge();

    expect(await counterOf(monthKey)).toBe(ONE_GB - 1000 + CHUNK);
    expect(await counterOf(dayKeyOf(projectId))).toBeNull();
  });
});

describe("the script's text crosses the wire once per server", () => {
  test("after a SCRIPT FLUSH it is sent once more, then run by its SHA", async () => {
    const projectId: ObjectID = newProject();

    await chunk({ projectId });
    await client.script("FLUSH");

    const sent: SpyInstance<ClientType["sendCommand"]> = jest.spyOn(
      client,
      "sendCommand",
    );

    expect((await chunk({ projectId })).outcome).toBe(
      SessionReplayLimitOutcome.Allowed,
    );
    expect((await chunk({ projectId })).outcome).toBe(
      SessionReplayLimitOutcome.Allowed,
    );

    expect(
      sent.mock.calls.map(
        (call: Parameters<ClientType["sendCommand"]>): string => {
          return String(call[0].name).toLowerCase();
        },
      ),
    ).toEqual(["evalsha", "eval", "evalsha"]);
    expect(await counterOf(dayKeyOf(projectId))).toBe(3 * CHUNK);
  });
});

/*
 * What Valkey cannot be made to do on cue - a refund that fails after its
 * counter was charged, a call that fails as a whole - answered by a client
 * that stands in for it, to show what the limiter makes of each answer.
 */
describe("the limiter's reading of what the script answered", () => {
  function answering(answer: () => Promise<unknown>): void {
    jest.spyOn(Redis, "getClient").mockReturnValue({
      evalsha: answer,
      eval: answer,
    } as unknown as ClientType);
  }

  test("a call that fails as a whole is the first counter failing: refused as retryable, and logged", async () => {
    const projectId: ObjectID = newProject();

    answering(async (): Promise<unknown> => {
      throw new Error("Connection is closed.");
    });

    expect(await chunk({ projectId })).toEqual({
      outcome: SessionReplayLimitOutcome.CounterUnavailable,
      limit: SessionReplayLimit.ChunkRate,
    });
    expect(warnings()).toEqual([
      `SessionReplayRateLimiter: chunk counter failed for project ${projectId.toString()}`,
    ]);
  });

  test("refunds that fail are logged, and the chunk is refused all the same", async () => {
    const projectId: ObjectID = newProject();
    const rumApplicationId: ObjectID = ObjectID.generate();

    answering(async (): Promise<unknown> => {
      return [3, 1, "", "ERR the month's refund", "ERR the day's refund"];
    });

    expect(
      await chunk({
        projectId,
        monthly: { rumApplicationId, budgetBytes: ONE_GB },
      }),
    ).toEqual({
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: SessionReplayLimit.MonthlyBytes,
    });
    expect(warnings()).toEqual([
      `SessionReplayRateLimiter: could not refund refused bytes for application ${rumApplicationId.toString()}`,
      `SessionReplayRateLimiter: could not refund ${CHUNK} refused bytes for project ${projectId.toString()}`,
    ]);
  });

  test("with Valkey not connected, nothing is sent and the chunk is refused as retryable", async () => {
    const projectId: ObjectID = newProject();
    const evalsha: ReturnType<typeof jest.fn> = jest.fn();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue({ evalsha, eval: evalsha } as unknown as ClientType);

    expect(await chunk({ projectId })).toEqual({
      outcome: SessionReplayLimitOutcome.CounterUnavailable,
      limit: SessionReplayLimit.ChunkRate,
    });
    expect(evalsha).not.toHaveBeenCalled();
  });
});
