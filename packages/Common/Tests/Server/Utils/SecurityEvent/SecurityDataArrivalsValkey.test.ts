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
import Redis from "../../../../Server/Infrastructure/Redis";
import GracefulShutdown from "../../../../Server/Utils/GracefulShutdown";
import SecurityDataArrivals, {
  SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
  SecurityDataArrivalsRead,
} from "../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";

jest.mock("../../../../Server/Utils/Logger");

/*
 * THE ARRIVAL STAMPS ON A REAL VALKEY (#12148).
 *
 * The unit suite (SecurityDataArrivals.test.ts) holds the commands; only
 * Valkey answers whether ZADD GT keeps a project's latest stamp when an
 * older one is written after it, whether a table's SINCE is written once,
 * and what ZMSCORE reads back for a project never stamped.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16413:6379 valkey/valkey:9.1-alpine
 *   SECURITY_DATA_ARRIVALS_TEST_REDIS_URL=redis://localhost:16413 \
 *     npx jest Tests/Server/Utils/SecurityEvent/SecurityDataArrivalsValkey.test.ts
 *
 * Only this suite's own keys (a key prefix of its own) are touched, and
 * they are removed afterwards.
 */

const PREFIX: string = `security-data-arrivals-valkey-test-${process.pid}-${Date.now()}:`;
const PROJECT_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const PROJECT_C: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

const redisUrl: string | undefined =
  process.env["SECURITY_DATA_ARRIVALS_TEST_REDIS_URL"];

let client: RedisClient;
let defaultPrefix: string;

async function removeThisSuitesKeys(): Promise<void> {
  const keys: Array<string> = await client.keys(`${PREFIX}*`);

  if (keys.length > 0) {
    await client.del(...keys);
  }
}

beforeAll(async () => {
  client = redisUrl
    ? new RedisClient(redisUrl, { lazyConnect: true })
    : new RedisClient(getTestRedisConnectionOptions());
  await client.connect();
  defaultPrefix = SecurityDataArrivals.keyPrefix;
  SecurityDataArrivals.keyPrefix = PREFIX;
});

beforeEach(async () => {
  jest.spyOn(Redis, "getClient").mockReturnValue(client as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation((): void => {
      return undefined;
    });
  await SecurityDataArrivals.flush();
  await removeThisSuitesKeys();
});

afterAll(async () => {
  await SecurityDataArrivals.flush();
  await removeThisSuitesKeys();
  SecurityDataArrivals.keyPrefix = defaultPrefix;
  client.disconnect();
  jest.restoreAllMocks();
});

describe("the arrival stamps on a real Valkey", () => {
  test("keeps each project's latest insert, whatever order the stamps are written in, and the table's start once", async () => {
    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, [
      { projectId: PROJECT_A },
      { projectId: PROJECT_B },
    ]);
    await SecurityDataArrivals.flush(2_000);

    // A process that gathered its stamp earlier writes it later.
    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, [
      { projectId: PROJECT_A },
    ]);
    await SecurityDataArrivals.flush(1_000);

    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, [
      { projectId: PROJECT_B },
    ]);
    await SecurityDataArrivals.flush(3_000);

    const read: SecurityDataArrivalsRead | null =
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [
        PROJECT_A,
        PROJECT_B,
        PROJECT_C,
      ]);

    expect(read).not.toBeNull();
    expect(read!.since).toBe(2_000);
    expect(read!.arrivedAt(PROJECT_A)).toBe(2_000);
    expect(read!.arrivedAt(PROJECT_B)).toBe(3_000);
    // Never stamped: nothing arrived since the stamps began.
    expect(read!.arrivedAt(PROJECT_C)).toBe(2_000);

    for (const key of [
      SecurityDataArrivals.keyOf(AnalyticsTableName.Log),
      SecurityDataArrivals.sinceKeyOf(AnalyticsTableName.Log),
    ]) {
      const ttl: number = await client.ttl(key);
      expect(ttl).toBeGreaterThan(SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS - 60);
      expect(ttl).toBeLessThanOrEqual(SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS);
    }
  });

  test("a table's stamps are its own, and a table not begun reads as unknown", async () => {
    SecurityDataArrivals.recordRows(AnalyticsTableName.SecurityEvent, [
      { projectId: PROJECT_A },
    ]);
    await SecurityDataArrivals.flush(9_000);

    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Span, [PROJECT_A]),
    ).toBeNull();

    const read: SecurityDataArrivalsRead | null =
      await SecurityDataArrivals.read(AnalyticsTableName.SecurityEvent, [
        PROJECT_A,
      ]);

    expect(read!.arrivedAt(PROJECT_A)).toBe(9_000);
  });

  test("stamps lost while their start is kept - the key evicted - read as unknown", async () => {
    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, [
      { projectId: PROJECT_A },
    ]);
    await SecurityDataArrivals.flush(5_000);

    await client.del(SecurityDataArrivals.keyOf(AnalyticsTableName.Log));

    expect(
      await client.get(SecurityDataArrivals.sinceKeyOf(AnalyticsTableName.Log)),
    ).toBe("5000");
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();
  });

  test("reads 2,500 projects in one round trip of four commands", async () => {
    const projectIds: Array<string> = Array.from(
      { length: 2500 },
      (_value: unknown, index: number): string => {
        return `project-${index}`;
      },
    );

    SecurityDataArrivals.recordProjects(AnalyticsTableName.Span, projectIds);
    await SecurityDataArrivals.flush(4_000);

    const read: SecurityDataArrivalsRead | null =
      await SecurityDataArrivals.read(AnalyticsTableName.Span, [
        ...projectIds,
        PROJECT_C,
      ]);

    expect(
      await client.zcard(SecurityDataArrivals.keyOf(AnalyticsTableName.Span)),
    ).toBe(2500);
    expect(read!.arrivedAt("project-2499")).toBe(4_000);
    expect(read!.arrivedAt(PROJECT_C)).toBe(4_000);
  });
});
