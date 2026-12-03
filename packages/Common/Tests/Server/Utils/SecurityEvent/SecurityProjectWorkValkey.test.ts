import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Redis as RedisClient } from "ioredis";
import timers from "timers";

jest.mock("../../../../Server/Utils/Logger");
jest.mock("../../../../Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJobs: jest.fn() },
    QueueName: { Worker: "Worker" },
  };
});

import Queue from "../../../../Server/Infrastructure/Queue";
import Redis from "../../../../Server/Infrastructure/Redis";
import SecurityProjectWork, {
  SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS,
  SecurityProjectWorkDefinition,
  SecurityProjectWorkTurnsResult,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import ObjectID from "../../../../Types/ObjectID";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";

/*
 * THE SECURITY PIPELINE'S LINE AND TURN-TAKERS ON A REAL VALKEY (#12148).
 *
 * The unit suite (SecurityProjectWork.test.ts) holds the commands; only
 * Valkey answers whether the sorted set keeps each project's place, hands
 * each project to one turn-taker however many take at once, and whether a
 * turn-taker no permit is left for really ends at once - rather than wait
 * in its Worker slot, as each project's job waited up to 45 seconds before.
 * The permits and the leases are redis-semaphore's, for real; the queue is
 * stubbed.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16412:6379 valkey/valkey:9.1-alpine
 *   SECURITY_PROJECT_WORK_TEST_REDIS_URL=redis://localhost:16412 \
 *     npx jest Tests/Server/Utils/SecurityEvent/SecurityProjectWorkValkey.test.ts
 *
 * Only this suite's own keys (a work key of its own) are touched, and they
 * are removed afterwards.
 *
 * A permit refreshes itself on a timer redis-semaphore unref()s; jsdom's
 * setInterval returns a bare number with no unref(), so the suite swaps in
 * the real Node timers for its run, as GracefulShutdown.test.ts does (a
 * `@jest-environment node` docblock is not an option: Common's shared
 * jest.setup.ts touches `window`).
 */

let jsdomSetInterval: typeof globalThis.setInterval;
let jsdomClearInterval: typeof globalThis.clearInterval;

const WORK: SecurityProjectWorkDefinition = {
  jobName: "SecurityProjectWorkValkeyTest:RunProject",
  key: `security-project-work-valkey-test-${process.pid}-${Date.now()}`,
  maxConcurrentProjects: 4,
};

const redisUrl: string | undefined =
  process.env["SECURITY_PROJECT_WORK_TEST_REDIS_URL"];

let client: RedisClient;

function connection(): RedisClient {
  return redisUrl
    ? new RedisClient(redisUrl, { lazyConnect: true })
    : new RedisClient(getTestRedisConnectionOptions());
}

function projects(count: number, prefix: string): Array<ObjectID> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    return new ObjectID(
      `${prefix}-aaaa-4aaa-8aaa-${(index + 1).toString(16).padStart(12, "0")}`,
    );
  });
}

async function removeThisSuitesKeys(): Promise<void> {
  const keys: Array<string> = await client.keys(`*${WORK.key}*`);

  if (keys.length > 0) {
    await client.del(...keys);
  }
}

beforeAll(async () => {
  jsdomSetInterval = globalThis.setInterval;
  jsdomClearInterval = globalThis.clearInterval;
  globalThis.setInterval = timers.setInterval as typeof globalThis.setInterval;
  globalThis.clearInterval =
    timers.clearInterval as typeof globalThis.clearInterval;

  client = connection();
  await client.connect();
});

beforeEach(async () => {
  jest.spyOn(Redis, "getClient").mockReturnValue(client as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  (Queue.addJobs as unknown as jest.Mock).mockClear();
  (Queue.addJobs as unknown as jest.Mock).mockResolvedValue([] as never);
  await removeThisSuitesKeys();
});

afterAll(async () => {
  await removeThisSuitesKeys();
  client.disconnect();
  jest.restoreAllMocks();
  globalThis.setInterval = jsdomSetInterval;
  globalThis.clearInterval = jsdomClearInterval;
});

describe("the line on a real Valkey", () => {
  test("keeps each project's place, gives the one that waited longest first, and goes away an hour after the last cron", async () => {
    const [first, second, third] = projects(3, "bbbbbbbb") as [
      ObjectID,
      ObjectID,
      ObjectID,
    ];
    const now: Date = new Date();

    await SecurityProjectWork.enqueueProjects(WORK, [third], now);
    await SecurityProjectWork.enqueueProjects(
      WORK,
      [second, third, first],
      new Date(now.getTime() + 60 * 1000),
    );

    expect(
      await client.zrange(SecurityProjectWork.lineKeyOf(WORK), 0, -1),
    ).toEqual([third.toString(), first.toString(), second.toString()]);
    expect(
      await client.zscore(
        SecurityProjectWork.lineKeyOf(WORK),
        third.toString(),
      ),
    ).toBe(String(now.getTime()));

    const ttl: number = await client.ttl(SecurityProjectWork.lineKeyOf(WORK));
    expect(ttl).toBeGreaterThan(SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS - 60);
    expect(ttl).toBeLessThanOrEqual(SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS);
  });

  test("puts 2,500 projects in line in one transaction, and queues the pool's turn-takers", async () => {
    const lined: Array<ObjectID> = projects(2500, "cccccccc");

    expect(await SecurityProjectWork.enqueueProjects(WORK, lined)).toBe(2500);

    expect(await client.zcard(SecurityProjectWork.lineKeyOf(WORK))).toBe(2500);
    expect(
      (
        (Queue.addJobs as unknown as jest.Mock).mock
          .calls[0]?.[1] as Array<unknown>
      ).length,
    ).toBe(WORK.maxConcurrentProjects);
  });
});

describe("turn-takers on a real Valkey", () => {
  test("taking at once, they run each project in line once", async () => {
    const lined: Array<ObjectID> = projects(60, "dddddddd");
    await SecurityProjectWork.enqueueProjects(WORK, lined);
    const ran: Array<string> = [];

    const results: Array<SecurityProjectWorkTurnsResult> = await Promise.all(
      Array.from({ length: WORK.maxConcurrentProjects }, () => {
        return SecurityProjectWork.runTurns(
          WORK,
          async (projectId: ObjectID): Promise<void> => {
            ran.push(projectId.toString());
            // Let the other turn-takers take theirs meanwhile.
            await new Promise<void>((resolve: () => void) => {
              timers.setImmediate(resolve);
            });
          },
        );
      }),
    );

    expect(
      results.every((result: SecurityProjectWorkTurnsResult) => {
        return result.hasPermit;
      }),
    ).toBe(true);
    expect(ran).toHaveLength(60);
    expect(new Set(ran).size).toBe(60);
    expect(await client.zcard(SecurityProjectWork.lineKeyOf(WORK))).toBe(0);
  }, 30000);

  test("one no permit is left for ends at once, while the pool's turn-takers work: it does not wait for a permit in its Worker slot", async () => {
    await SecurityProjectWork.enqueueProjects(
      WORK,
      projects(WORK.maxConcurrentProjects + 2, "eeeeeeee"),
    );

    let finish: () => void = (): void => {
      // Set below.
    };
    const finished: Promise<void> = new Promise<void>((resolve: () => void) => {
      finish = resolve;
    });
    let started: number = 0;

    const working: Array<Promise<SecurityProjectWorkTurnsResult>> = Array.from(
      { length: WORK.maxConcurrentProjects },
      () => {
        return SecurityProjectWork.runTurns(WORK, async (): Promise<void> => {
          started++;
          await finished;
        });
      },
    );

    // Every permit is held once each turn-taker is in its first turn.
    for (let wait: number = 0; started < WORK.maxConcurrentProjects; wait++) {
      expect(wait).toBeLessThan(500);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 10);
      });
    }

    const startedAt: number = Date.now();
    const turned: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, async (): Promise<void> => {
        throw new Error("No turn may run without a permit.");
      });

    expect(turned).toEqual({ hasPermit: false, turns: 0, busy: 0 });
    // Before #12148 a turn waited up to 45 seconds here for a permit.
    expect(Date.now() - startedAt).toBeLessThan(2000);
    expect(await client.zcard(SecurityProjectWork.lineKeyOf(WORK))).toBe(2);

    finish();
    const results: Array<SecurityProjectWorkTurnsResult> =
      await Promise.all(working);

    // The two left in line are taken once the turns end.
    expect(
      results.reduce((sum: number, result: SecurityProjectWorkTurnsResult) => {
        return sum + result.turns;
      }, 0),
    ).toBe(WORK.maxConcurrentProjects + 2);
  }, 30000);

  test("a project whose lease another job holds is left to it", async () => {
    const [held, free] = projects(2, "ffffffff") as [ObjectID, ObjectID];
    await SecurityProjectWork.enqueueProjects(WORK, [held, free]);
    let release: () => void = (): void => {
      // Set below.
    };
    const released: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    let isHeld: boolean = false;

    // Another job's turn of the same project, under the same lease.
    const other: Promise<unknown> = SecurityProjectWork.runForProject(
      WORK,
      held,
      async (): Promise<void> => {
        isHeld = true;
        await released;
      },
    );

    for (let wait: number = 0; !isHeld; wait++) {
      expect(wait).toBeLessThan(500);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 10);
      });
    }

    const ran: Array<string> = [];
    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(
        WORK,
        async (projectId: ObjectID): Promise<void> => {
          ran.push(projectId.toString());
        },
      );

    release();
    await other;

    expect(result).toEqual({ hasPermit: true, turns: 1, busy: 1 });
    expect(ran).toEqual([free.toString()]);
  }, 30000);
});
