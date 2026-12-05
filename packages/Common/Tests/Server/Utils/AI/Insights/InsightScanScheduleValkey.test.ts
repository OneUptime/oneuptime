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

jest.mock("../../../../../Server/Utils/Logger");

import Redis from "../../../../../Server/Infrastructure/Redis";
import InsightScanSchedule, {
  INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS,
  INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS,
  INSIGHT_SCAN_SCHEDULE_NAMESPACE,
  InsightProjectScanLease,
  getLookKey,
  getLookPeriod,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanSchedule";
import { DATA_DRIFT_LOOK } from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/DataDriftDetector";
import { InsightLookSchedule } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import ObjectID from "../../../../../Types/ObjectID";
import getTestRedisConnectionOptions from "../../../TestingUtils/Redis/TestRedisOptions";

/*
 * THE INSIGHT SCAN'S CLAIMS, LEASES AND CURSOR ON A REAL VALKEY
 * (InsightScanSchedule).
 *
 * The unit suites (InsightScanSchedule.test.ts, InsightScannerRounds.test.ts)
 * run against an in-memory GlobalCache; only Valkey answers whether SET NX
 * with an expiry and the compare-and-delete do what the scan counts on when
 * several workers claim at the same moment: one scan of a project at a time,
 * one look per project per period, a cursor the next run reads.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16393:6379 valkey/valkey:9.1-alpine
 *   GLOBAL_CACHE_TEST_REDIS_URL=redis://localhost:16393 \
 *     npx jest Tests/Server/Utils/AI/Insights/InsightScanScheduleValkey.test.ts
 *
 * Its claims and leases are on project ids of its own; the cursor is the
 * scan's one key, kept and put back as it was.
 */

const redisUrl: string | undefined = process.env["GLOBAL_CACHE_TEST_REDIS_URL"];

const CURSOR_KEY: string = `${INSIGHT_SCAN_SCHEDULE_NAMESPACE}-cursor`;

const HOURLY: InsightLookSchedule = { everyMinutes: 60, offsetMinutes: 0 };

let client: RedisClient;
let cursorBefore: string | null = null;
const projectIds: Array<ObjectID> = [];

function connection(): RedisClient {
  return redisUrl
    ? new RedisClient(redisUrl, { lazyConnect: true })
    : new RedisClient(getTestRedisConnectionOptions());
}

// A project id of this suite's own, its keys removed afterwards.
function newProjectId(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projectIds.push(projectId);
  return projectId;
}

function lookKey(
  projectId: ObjectID,
  look: InsightLookSchedule,
  at: Date,
): string {
  return `${INSIGHT_SCAN_SCHEDULE_NAMESPACE}-look-${projectId.toString()}-${getLookKey(
    look,
  )}-${getLookPeriod(look, at)}`;
}

function leaseKey(projectId: ObjectID): string {
  return `${INSIGHT_SCAN_SCHEDULE_NAMESPACE}-lease-${projectId.toString()}`;
}

beforeAll(async () => {
  client = connection();
  await client.connect();

  jest.spyOn(Redis, "getClient").mockReturnValue(client as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  cursorBefore = await client.get(CURSOR_KEY);
});

beforeEach(() => {
  jest.spyOn(Redis, "getClient").mockReturnValue(client as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterAll(async () => {
  for (const projectId of projectIds) {
    const keys: Array<string> = await client.keys(
      `${INSIGHT_SCAN_SCHEDULE_NAMESPACE}-*-${projectId.toString()}*`,
    );

    if (keys.length > 0) {
      await client.del(...keys);
    }
  }

  if (cursorBefore === null) {
    await client.del(CURSOR_KEY);
  } else {
    await client.set(CURSOR_KEY, cursorBefore);
  }

  client.disconnect();
  jest.restoreAllMocks();
});

describe("a look claimed on a real Valkey", () => {
  test("of many workers claiming a project's hour at once, exactly one has it", async () => {
    const projectId: ObjectID = newProjectId();
    const at: Date = new Date("2026-10-24T09:47:00.000Z");

    const claims: Array<boolean> = await Promise.all(
      Array.from({ length: 20 }, (): Promise<boolean> => {
        return InsightScanSchedule.claimLook({
          projectId: projectId,
          look: HOURLY,
          at: at,
          fallbackAt: at,
        });
      }),
    );

    expect(
      claims.filter((claimed: boolean): boolean => {
        return claimed;
      }),
    ).toHaveLength(1);

    // Kept two periods, so every later scan of the hour finds it.
    const ttl: number = await client.ttl(lookKey(projectId, HOURLY, at));
    expect(ttl).toBeGreaterThan(60 * 60);
    expect(ttl).toBeLessThanOrEqual(2 * 60 * 60);
  });

  test("the next hour, and the next day's Data Drift, are claims of their own", async () => {
    const projectId: ObjectID = newProjectId();

    const claim: (
      look: InsightLookSchedule,
      iso: string,
    ) => Promise<boolean> = (
      look: InsightLookSchedule,
      iso: string,
    ): Promise<boolean> => {
      return InsightScanSchedule.claimLook({
        projectId: projectId,
        look: look,
        at: new Date(iso),
        fallbackAt: new Date(iso),
      });
    };

    expect(await claim(HOURLY, "2026-10-24T09:05:00.000Z")).toBe(true);
    expect(await claim(HOURLY, "2026-10-24T09:50:00.000Z")).toBe(false);
    expect(await claim(HOURLY, "2026-10-24T10:05:00.000Z")).toBe(true);

    expect(await claim(DATA_DRIFT_LOOK, "2026-10-24T06:40:00.000Z")).toBe(true);
    expect(await claim(DATA_DRIFT_LOOK, "2026-10-25T05:50:00.000Z")).toBe(
      false,
    );
    expect(await claim(DATA_DRIFT_LOOK, "2026-10-25T06:05:00.000Z")).toBe(true);
  });
});

describe("a project's scan lease on a real Valkey", () => {
  test("of many scans taking a project at once, one has it until it gives it back", async () => {
    const projectId: ObjectID = newProjectId();

    const leases: Array<InsightProjectScanLease> = await Promise.all(
      Array.from({ length: 20 }, (): Promise<InsightProjectScanLease> => {
        return InsightScanSchedule.takeProjectScan(projectId);
      }),
    );

    const taken: Array<InsightProjectScanLease> = leases.filter(
      (lease: InsightProjectScanLease): boolean => {
        return lease.isTaken;
      },
    );

    expect(taken).toHaveLength(1);

    const ttl: number = await client.ttl(leaseKey(projectId));
    expect(ttl).toBeGreaterThan(0);
    expect(ttl).toBeLessThanOrEqual(INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS);

    // Those that did not take it give nothing back.
    for (const lease of leases) {
      if (!lease.isTaken) {
        await lease.release();
      }
    }

    expect(await client.exists(leaseKey(projectId))).toBe(1);

    await taken[0]!.release();

    expect(await client.exists(leaseKey(projectId))).toBe(0);
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      true,
    );
  });

  test("a scan whose lease lapsed and was taken by another does not give back the other's", async () => {
    const projectId: ObjectID = newProjectId();

    const late: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);
    expect(late.isTaken).toBe(true);

    // Its lease lapsed; another scan took the project.
    await client.del(leaseKey(projectId));
    const next: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);
    expect(next.isTaken).toBe(true);

    await late.release();

    expect(await client.exists(leaseKey(projectId))).toBe(1);

    await next.release();

    expect(await client.exists(leaseKey(projectId))).toBe(0);
  });
});

describe("the cursor on a real Valkey", () => {
  test("saved with its expiry, read back, and cleared once a run went round", async () => {
    const projectId: ObjectID = newProjectId();

    await InsightScanSchedule.saveCursor(projectId);

    expect((await InsightScanSchedule.readCursor())?.toString()).toBe(
      projectId.toString(),
    );

    const ttl: number = await client.ttl(CURSOR_KEY);
    expect(ttl).toBeGreaterThan(0);
    expect(ttl).toBeLessThanOrEqual(INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS);

    await InsightScanSchedule.saveCursor(null);

    expect(await client.exists(CURSOR_KEY)).toBe(0);
    expect(await InsightScanSchedule.readCursor()).toBeNull();
  });
});
